//! Rebase undo and redo onto a new prefab baseline without turning inherited values into overrides.

use std::collections::{HashMap, HashSet};

use engine::doc::{FileKind, FileNode, PrefabInstance, SceneFile, capture, instantiate};
use engine::{Command, ComponentState, History, MATERIAL_ASSETS, NodeDoc, NodeId, Object, World};
use spark_reflect::Value;
use spark_scene::PrefabUpdate;

pub(super) fn rebase(
    world: &mut World,
    history: &History,
    instances: &HashMap<NodeId, PrefabInstance>,
    update: &mut PrefabUpdate<'_>,
    name: &str,
) -> Result<(History, HashMap<NodeId, PrefabInstance>), String> {
    // Use the document's assets in a detached scene so typed commands keep referring to their original
    // asset handles. The surrounding reload rolls back newly loaded assets if any step fails.
    let mut scratch = World::new();
    std::mem::swap(&mut world.assets, &mut scratch.assets);
    let result = Rebase::new(&mut scratch, instances, update, name).and_then(|mut rebase| {
        let history = history.try_map_commands(|cmd, label| {
            rebase.command(cmd, &HashSet::new()).map_err(|e| format!("cannot preserve '{label}' in the undo/redo history: {e}"))
        })?;
        Ok((history, rebase.registrations))
    });
    std::mem::swap(&mut world.assets, &mut scratch.assets);
    result
}

struct Baseline {
    file: FileNode,
    object: Object,
    children: usize,
}

impl Baseline {
    fn property(&self, path: &str) -> Option<Value> {
        if let Some(field) = path.strip_prefix("material.").filter(|f| MATERIAL_ASSETS.contains(f)) {
            let asset = self.file.component("material").and_then(|m| field_value(m, field));
            Some(asset.cloned().unwrap_or(Value::None))
        } else {
            self.object.get_prop(path).ok()
        }
    }
}

struct Rebase<'a, 'files> {
    scratch: &'a mut World,
    previous: &'a HashMap<NodeId, PrefabInstance>,
    update: &'a mut PrefabUpdate<'files>,
    name: &'a str,
    old: HashMap<NodeId, Baseline>,
    new: HashMap<NodeId, Baseline>,
    replaced_components: HashMap<NodeId, Vec<String>>,
    registrations: HashMap<NodeId, PrefabInstance>,
}

impl<'a, 'files> Rebase<'a, 'files> {
    fn new(
        scratch: &'a mut World,
        previous: &'a HashMap<NodeId, PrefabInstance>,
        update: &'a mut PrefabUpdate<'files>,
        name: &'a str,
    ) -> Result<Self, String> {
        let mut roots: Vec<_> = previous.keys().filter(|root| update.affects(root)).collect();
        roots.sort();
        let mut rebase = Self {
            scratch,
            previous,
            update,
            name,
            old: HashMap::new(),
            new: HashMap::new(),
            replaced_components: HashMap::new(),
            registrations: HashMap::new(),
        };
        for root in roots {
            let instance = &previous[root];
            let (old, new) = rebase.update.baselines(root, &instance.path, name).map_err(|e| e.to_string())?;
            let mut registration = instance.clone();
            registration.members = new.nodes.iter().filter_map(|n| n.member.as_ref().map(|m| (m.node.clone(), n.id.clone()))).collect();
            registration.replaced_components.retain(|id, _| new.node(id).is_some());
            rebase.replaced_components.extend(registration.replaced_components.clone());
            rebase.registrations.insert(root.clone(), registration);
            rebase.old.extend(baselines(rebase.scratch, old)?);
            rebase.new.extend(baselines(rebase.scratch, new)?);
        }
        Ok(rebase)
    }

    fn replaces(&self, node: &NodeId, component: &str) -> bool {
        self.replaced_components.get(node).is_some_and(|names| names.iter().any(|name| name == component))
    }

    fn address(&self, id: &NodeId) -> Result<(), String> {
        if self.old.contains_key(id) && !self.new.contains_key(id) {
            return Err(format!("the prefab removed node '{id}'; its history still refers to it"));
        }
        Ok(())
    }

    fn position(&self, parent: Option<&NodeId>, index: &mut Option<usize>) -> Result<(), String> {
        let Some(parent) = parent else { return Ok(()) };
        self.address(parent)?;
        if let (Some(at), Some(old), Some(new)) = (index, self.old.get(parent), self.new.get(parent))
            && old.children != new.children
        {
            // Expansion lays out the inherited children first, followed by children added here.
            *at = new.children + at.saturating_sub(old.children);
        }
        Ok(())
    }

    fn command(&mut self, cmd: &mut Command, registered: &HashSet<NodeId>) -> Result<(), String> {
        match cmd {
            Command::Batch(steps) => {
                // Only an explicit registration in this edit makes a Spawn an instance. A later
                // plain node may use exactly the same id as an instance that now exists only in undo.
                let roots = steps
                    .iter()
                    .filter_map(|step| match step {
                        Command::Restore { node, state: ComponentState::Prefab(Some(_)) } => Some(node.clone()),
                        _ => None,
                    })
                    .collect();
                steps.iter_mut().try_for_each(|step| self.command(step, &roots))
            }
            Command::Spawn { subtree, parent, index } => {
                self.position(parent.as_ref(), index)?;
                let ids = subtree_ids(&subtree.root);
                if !ids.iter().any(|id| registered.contains(*id) && self.update.affects(id)) {
                    return Ok(());
                }
                let root = subtree.root.id.as_ref().ok_or("a recorded spawn has no node ID")?;
                self.scratch.scene.clear_objects();
                self.scratch.apply(&Command::Spawn { subtree: subtree.clone(), parent: None, index: None }).map_err(|e| e.to_string())?;
                for id in ids {
                    if registered.contains(id)
                        && let Some(instance) = self.previous.get(id)
                    {
                        self.scratch.register_prefab_instance(id.clone(), instance.clone());
                    }
                }
                let mut captured = capture(self.scratch);
                captured.kind = FileKind::Prefab;
                let rebuilt = self.update.reexpand(&captured, self.name).map_err(|e| e.to_string())?;
                if !rebuilt.warnings.is_empty() {
                    return Err(rebuilt.warnings.join("; "));
                }
                self.scratch.scene.clear_objects();
                instantiate(&rebuilt.file, self.scratch).map_err(|e| e.to_string())?;
                let object = self.scratch.find_node(root).ok_or_else(|| format!("prefab rebuild lost '{root}'"))?;
                subtree.root = self.scratch.capture(object);
                Ok(())
            }
            Command::Delete { node } | Command::AddComponent { node, .. } => self.address(node),
            Command::Reparent { node, parent, index } => {
                self.address(node)?;
                self.position(parent.as_ref(), index)
            }
            Command::SetProperty { node, path, value } => {
                self.address(node)?;
                if self.replaces(node, path.split_once('.').map_or(path.as_str(), |(component, _)| component)) {
                    return Ok(());
                }
                if let (Some(old), Some(new)) = (self.old.get(node), self.new.get(node))
                    && let Some(before) = old.property(path)
                {
                    let after = new.property(path).ok_or_else(|| format!("'{node}' no longer has '{path}'"))?;
                    let inherited = *value == before
                        || match (&*value, &before) {
                            (Value::Str(s), Value::Asset(p)) => s == p,
                            (Value::Str(s), Value::None) => s.is_empty(),
                            _ => false,
                        };
                    if inherited {
                        *value = after;
                    }
                }
                Ok(())
            }
            Command::RemoveComponent { node, component } => {
                self.address(node)?;
                if let (Some(old), Some(new)) = (self.old.get(node), self.new.get(node))
                    && old.file.component(component).is_none()
                    && new.file.component(component).is_some()
                {
                    // Removing an added component used to reveal absence. Now it reveals the inherited value.
                    let state = component_state(self.scratch, node, component, new.file.component(component).cloned())?;
                    *cmd = Command::Restore { node: node.clone(), state };
                }
                Ok(())
            }
            Command::Restore { node, state: ComponentState::Prefab(instance) } => {
                if instance.is_some()
                    && let Some(updated) = self.registrations.get(node)
                {
                    *instance = Some(updated.clone());
                }
                Ok(())
            }
            Command::Restore { node, state } => {
                self.address(node)?;
                if self.replaces(node, state.component()) {
                    return Ok(());
                }
                if let (Some(old), Some(new)) = (self.old.get(node), self.new.get(node)) {
                    let name = state.component();
                    let (old, new) = (old.file.component(name), new.file.component(name));
                    if old != new {
                        // Exact inverses (e.g. a transform) can include both inherited and edited fields.
                        let oid = single(self.scratch, node, name, None)?;
                        self.scratch.apply(&Command::Restore { node: node.clone(), state: state.clone() }).map_err(|e| e.to_string())?;
                        let current = engine::doc::capture_subtrees(self.scratch, &[oid]);
                        let value = current.nodes[0].component(name);
                        let merged = rebase_value(old, new, value);
                        if merged.as_ref() != value {
                            *state = component_state(self.scratch, node, name, merged)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

fn subtree_ids(root: &NodeDoc) -> Vec<&NodeId> {
    let mut ids = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        ids.extend(node.id.as_ref());
        stack.extend(&node.children);
    }
    ids
}

fn baselines(world: &mut World, file: SceneFile) -> Result<impl Iterator<Item = (NodeId, Baseline)>, String> {
    world.scene.clear_objects();
    instantiate(&file, world).map_err(|e| e.to_string())?;
    Ok(file
        .nodes
        .into_iter()
        .map(|file| {
            let object = world.scene[world.find_node(&file.id).expect("instantiated node")].clone();
            (file.id.clone(), Baseline { children: object.child_ids().len(), object, file })
        })
        .collect::<Vec<_>>()
        .into_iter())
}

fn single(world: &mut World, id: &NodeId, component: &str, value: Option<Value>) -> Result<engine::ObjectId, String> {
    world.scene.clear_objects();
    let mut node = FileNode::new(id.clone());
    if let Some(value) = value {
        node.set_component(component, value);
    }
    let mut file = SceneFile::new(FileKind::Prefab);
    file.nodes.push(node);
    instantiate(&file, world).map_err(|e| e.to_string())?;
    Ok(world.find_node(id).expect("instantiated node"))
}

fn component_state(world: &mut World, id: &NodeId, name: &str, value: Option<Value>) -> Result<ComponentState, String> {
    let oid = single(world, id, name, value)?;
    world.component_state(oid, name).ok_or_else(|| format!("unknown component '{name}'"))
}

fn field_value<'a>(value: &'a Value, field: &str) -> Option<&'a Value> {
    match value {
        Value::Map(fields) => lookup(fields, field),
        _ => None,
    }
}

fn lookup<'a>(fields: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn rebase_value(old: Option<&Value>, new: Option<&Value>, value: Option<&Value>) -> Option<Value> {
    if old == value {
        return new.cloned();
    }
    if let (Some(Value::Map(old)), Some(Value::Map(new)), Some(Value::Map(value))) = (old, new, value) {
        let mut fields = Vec::new();
        for (key, inherited) in new {
            if let Some(effective) = rebase_value(lookup(old, key), Some(inherited), lookup(value, key)) {
                fields.push((key.clone(), effective));
            }
        }
        for (key, effective) in value {
            if lookup(new, key).is_none()
                && let Some(effective) = rebase_value(lookup(old, key), None, Some(effective))
            {
                fields.push((key.clone(), effective));
            }
        }
        Some(Value::Map(fields))
    } else {
        value.cloned()
    }
}

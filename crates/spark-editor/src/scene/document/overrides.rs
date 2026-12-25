//! Inspect exactly the differences the scene writer persists for one prefab instance.
//! Always use the accepted baseline, including nested overrides from the source prefab.

use super::{Command, FileKind, FileNode, HashMap, HashSet, NodeId, PrefabInstance, SceneDocument, SceneFile, Value, collapse};

pub(super) struct Cache {
    root: NodeId,
    report: Result<Report, String>,
}

pub(crate) struct Report {
    pub rows: Vec<Change>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Change {
    pub key: String,
    pub node: NodeId,
    pub inherited: Value,
    pub local: Value,
}

impl Change {
    /// A replacement pins the whole component even when its values equal the prefab's.
    /// Setting a property must never masquerade as removing that pin.
    pub fn property(&self) -> Option<&str> {
        let (_, path) = self.key.rsplit_once('/')?;
        if self.shape().is_some() {
            return None;
        }
        path.contains('.').then_some(path.strip_prefix("node.").unwrap_or(path))
    }

    /// `(node of the prefab, what)`: the node was removed, moved or lost components (`removed`, `parent`, `without`).
    fn shape(&self) -> Option<(&str, &str)> {
        let (key, path) = self.key.rsplit_once('/')?;
        let what = path.strip_prefix("node.").filter(|f| matches!(*f, "removed" | "parent" | "without"))?;
        Some((key, what))
    }

    /// Whether [`SceneDocument::revert_override`] can take it back.
    pub fn can_revert(&self) -> bool {
        self.property().is_some() || self.shape().is_some()
    }
}

fn tags(node: &FileNode) -> Value {
    Value::List(node.tags.iter().cloned().map(Value::Str).collect())
}

fn inherited(node: &FileNode, path: &str) -> Value {
    match path {
        "node.name" => Value::Str(node.name.clone()),
        "node.visible" => Value::Bool(node.visible),
        "node.tags" => tags(node),
        _ => match path.split_once('.') {
            // An unassigned asset slot is absent from the source map; clearing it uses Value::None.
            Some((component, field)) => node.component(component).and_then(|v| v.field(field)),
            None => node.component(path),
        }
        .cloned()
        .unwrap_or(Value::None),
    }
}

impl SceneDocument {
    fn prefab_nodes(&self, root: &NodeId, instance: &PrefabInstance) -> Result<HashMap<String, FileNode>, String> {
        let mut file = SceneFile::new(FileKind::Scene);
        let mut bare = FileNode::new(root.clone());
        bare.components.clear(); // FileNode::new includes defaults; those would replace inherited root values.
        bare.prefab = Some(instance.path.clone());
        file.nodes.push(bare);
        let base = spark_scene::expand(&file, &mut self.prefab_loader.previous(), &|_| false).map_err(|e| e.to_string())?;
        let mut nodes = HashMap::new();
        for mut node in base.nodes {
            let member = node.member.take().ok_or("missing source membership")?;
            nodes.insert(member.node.to_string(), node);
        }
        Ok(nodes)
    }

    fn compare_instance(&mut self, root: &NodeId) -> Result<Report, String> {
        let oid = self.object(root).ok_or_else(|| format!("no node '{root}'"))?;
        let mut live = engine::doc::capture_subtrees(&mut self.world, &[oid]);
        let outside = spark_scene::strays(&self.world, &live);
        // An independently placed prefab parented below this instance has its own diff.
        live.nodes.retain(|n| n.member.as_ref().is_some_and(|m| &m.instance == root));
        let instance = self.world.prefab_instance(root).ok_or_else(|| format!("'{root}' is not a prefab instance"))?;
        let base = self.prefab_nodes(root, instance)?;
        let saved = collapse(&live, &mut self.prefab_loader.previous()).map_err(|e| e.to_string())?;
        let node = saved.file.node(root).ok_or("missing collapsed instance")?;
        let ids: HashMap<_, _> = instance.members.iter().map(|(key, id)| (key.as_str(), id)).collect();
        let mut rows = Vec::new();
        let mut add = |key: &str, path: &str, local: Value| -> Result<(), String> {
            let source = base.get(key).ok_or_else(|| format!("no source for '{key}'"))?;
            let value = match path {
                "node.removed" => Value::Bool(false),
                "node.without" => Value::List(Vec::new()),
                "node.parent" => {
                    let parent = base.iter().find(|(_, n)| Some(&n.id) == source.parent.as_ref());
                    Value::Str(parent.map(|(key, _)| key.clone()).unwrap_or_default())
                }
                _ => inherited(source, path),
            };
            // A removed node is gone: its row stands at the instance.
            let id = ids.get(key).copied().unwrap_or(root);
            rows.push(Change { key: format!("{key}/{path}"), node: id.clone(), inherited: value, local });
            Ok(())
        };
        // The root's metadata and whole components are written on the instance, not in [node.overrides].
        let (key, _) = instance.members.first().filter(|(_, id)| id == root).ok_or("invalid instance root")?;
        if !node.name.is_empty() {
            add(key.as_str(), "node.name", Value::Str(node.name.clone()))?;
        }
        if !node.visible {
            add(key.as_str(), "node.visible", Value::Bool(false))?;
        }
        if !node.tags.is_empty() {
            add(key.as_str(), "node.tags", tags(node))?;
        }
        for (component, value) in &node.components {
            add(key.as_str(), component, value.clone())?;
        }
        for (address, value) in &node.overrides {
            let (key, path) = address.rsplit_once('/').ok_or_else(|| format!("invalid prefab address: {address}"))?;
            if path == "node.removed" && ids.get(key).is_some_and(|id| self.world.find_node(id).is_some()) {
                continue; // moved out of the instance, see the warning
            }
            add(key, path, value.clone())?;
        }
        let mut warnings = saved.warnings;
        warnings.extend(outside);
        Ok(Report { rows, warnings })
    }

    /// Lazily built only for the expanded inspector. Document edits, undo/redo and accepted reloads
    /// invalidate it in after_change; an unaccepted edit on disk must not change this view.
    pub(crate) fn prefab_diff(&mut self, root: &NodeId) -> Result<&Report, &str> {
        if self.override_cache.as_ref().is_none_or(|c| &c.root != root) {
            self.override_cache = Some(Cache { root: root.clone(), report: self.compare_instance(root) });
        }
        self.override_cache.as_ref().expect("initialized above").report.as_ref().map_err(String::as_str)
    }

    pub(crate) fn revert_override(&mut self, root: &NodeId, expected: &Change) -> Result<(), String> {
        if !expected.can_revert() {
            return Err("whole component replacements cannot be reverted as a field".into());
        }
        // A click is rare. Re-read the live values rather than trusting a cached UI row.
        if !self.compare_instance(root)?.rows.contains(expected) {
            self.override_cache = None;
            return Err(format!("'{}' changed; review the prefab differences again", expected.key));
        }
        if let Some((key, what)) = expected.shape() {
            return self.revert_shape(root, key, what, &expected.local);
        }
        let path = expected.property().ok_or("no such property")?;
        self.apply(Command::SetProperty { node: expected.node.clone(), path: path.into(), value: expected.inherited.clone() })?;
        Ok(())
    }

    /// Brings a removed node back, a moved one home, or the missing components of a node back: one undo step.
    fn revert_shape(&mut self, root: &NodeId, key: &str, what: &str, local: &Value) -> Result<(), String> {
        let mut instance = self.world.prefab_instance(root).ok_or_else(|| format!("'{root}' is not a prefab instance"))?.clone();
        let live = |key: &str| instance.members.iter().find(|(k, _)| k.as_str() == key).map(|(_, id)| id.clone());
        let base = self.prefab_nodes(root, &instance)?;
        let source = base.get(key).ok_or_else(|| format!("no source for '{key}'"))?;
        let home = base.iter().find(|(_, n)| Some(&n.id) == source.parent.as_ref()).and_then(|(key, _)| live(key));
        if what == "parent" {
            let node = live(key).ok_or_else(|| format!("no instance member for '{key}'"))?;
            self.apply(Command::Reparent { node, parent: home, index: None })?;
            return Ok(());
        }
        if what == "without" {
            let node = live(key).ok_or_else(|| format!("no instance member for '{key}'"))?;
            let Value::List(names) = local else { return Ok(()) };
            let names = names.iter().filter_map(|n| if let Value::Str(n) = n { Some(n) } else { None });
            let add = names.map(|component| Command::AddComponent {
                node: node.clone(),
                component: component.clone(),
                value: source.component(component).cloned(),
            });
            self.apply(Command::Batch(add.collect()))?;
            return Ok(());
        }
        // The instance as it is saved, without this removal, built beside the scene: the node comes from there.
        let oid = self.object(root).ok_or_else(|| format!("no node '{root}'"))?;
        let mut file = engine::doc::capture_subtrees(&mut self.world, &[oid]);
        file.nodes.retain(|n| n.member.as_ref().is_some_and(|m| &m.instance == root));
        file.kind = FileKind::Prefab;
        let mut saved = collapse(&file, &mut self.prefab_loader.previous()).map_err(|e| e.to_string())?.file;
        saved.nodes.retain(|n| n.id == *root);
        let removal = format!("{key}/node.removed");
        for node in &mut saved.nodes {
            (node.parent, node.parent_in) = (None, None);
            node.overrides.retain(|(k, _)| *k != removal);
        }
        let expanded = spark_scene::expand(&saved, &mut self.prefab_loader.previous(), &|_| false).map_err(|e| e.to_string())?;
        let node = expanded.nodes.iter().find(|n| n.member.as_ref().is_some_and(|m| m.node.as_str() == key));
        let id = node.map(|n| n.id.clone()).ok_or_else(|| format!("the prefab has no node '{key}'"))?;
        let mut scratch = engine::World::new();
        std::mem::swap(&mut self.world.assets, &mut scratch.assets);
        let made = engine::doc::instantiate(&expanded, &mut scratch).map_err(|e| e.to_string());
        let subtree = scratch.find_node(&id).map(|oid| scratch.capture(oid));
        std::mem::swap(&mut self.world.assets, &mut scratch.assets);
        made?;
        let subtree = subtree.ok_or_else(|| format!("the prefab has no node '{key}'"))?;
        let mut ids = HashSet::from([id]);
        while let Some(n) = expanded.nodes.iter().find(|n| !ids.contains(&n.id) && n.parent.as_ref().is_some_and(|p| ids.contains(p))) {
            ids.insert(n.id.clone());
        }
        for n in &expanded.nodes {
            if let Some(m) = n.member.as_ref().filter(|_| ids.contains(&n.id)) {
                instance.members.push((m.node.clone(), n.id.clone()));
            }
        }
        let spawn = Command::Spawn { subtree: engine::SceneDoc::new(subtree), parent: home, index: None };
        let register = Command::Restore { node: root.clone(), state: engine::ComponentState::Prefab(Some(instance)) };
        self.apply(Command::Batch(vec![spawn, register]))?;
        self.remember_instances();
        Ok(())
    }
}

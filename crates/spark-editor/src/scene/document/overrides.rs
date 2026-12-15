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
        path.contains('.').then_some(path.strip_prefix("node.").unwrap_or(path))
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

    /// The remove-component guard must use the same source, not a possibly newer file on disk.
    pub(super) fn inherited_owner(&self, ids: &[NodeId], component: &str) -> Result<Option<NodeId>, String> {
        let selected: HashSet<_> = ids.iter().collect();
        for (root, instance) in self.world.prefab_instances() {
            let mut members = instance.members.iter().filter(|(_, id)| selected.contains(id)).peekable();
            if members.peek().is_none() {
                continue;
            }
            let source = self.prefab_nodes(root, instance)?;
            for (key, id) in members {
                let node = source.get(key.as_str()).ok_or_else(|| format!("no prefab node '{key}' for '{id}'"))?;
                if node.component(component).is_some() {
                    return Ok(Some(id.clone()));
                }
            }
        }
        Ok(None)
    }

    fn compare_instance(&mut self, root: &NodeId) -> Result<Report, String> {
        let oid = self.object(root).ok_or_else(|| format!("no node '{root}'"))?;
        let mut live = engine::doc::capture_subtrees(&mut self.world, &[oid]);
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
            let id = ids.get(key).copied().ok_or_else(|| format!("no instance member for '{key}'"))?;
            rows.push(Change { key: format!("{key}/{path}"), node: id.clone(), inherited: inherited(source, path), local });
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
            add(key, path, value.clone())?;
        }
        Ok(Report { rows, warnings: saved.warnings })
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
        let path = expected.property().ok_or("whole component replacements cannot be reverted as a field")?;
        // A click is rare. Re-read the live values rather than trusting a cached UI row.
        if !self.compare_instance(root)?.rows.contains(expected) {
            self.override_cache = None;
            return Err(format!("'{}' changed; review the prefab differences again", expected.key));
        }
        self.apply(Command::SetProperty { node: expected.node.clone(), path: path.into(), value: expected.inherited.clone() })?;
        Ok(())
    }
}

//! Three-way merge of scene and prefab files: two people changed the same level.
//!
//! Nodes are matched by id and compared field by field, so a moved lamp and a recolored door never collide, wherever they
//! are in the file. Only the same field changed to two values, or a node deleted on one side and changed on the other,
//! is a [`Conflict`].

use std::collections::{HashMap, HashSet};
use std::path::Path;

use spark_core::NodeId;
use spark_core::doc::{Environment, FileNode, SceneFile, component_rank};
use spark_reflect::{Reflect, Value};

/// One of the two versions that are merged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Side {
    #[default]
    Ours,
    Theirs,
}

/// Something both sides changed differently.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    /// Names the conflict in [`merge`]'s choices: `"<node id>:<what>"`, or `":<what>"` for the file itself.
    pub key: String,
    /// The node it is about; `None` = the file (its name, the environment).
    pub node: Option<NodeId>,
    /// The name of the node, for people.
    pub name: String,
    /// The field: `transform.position`, `name`, `parent`; `node` when one side deleted what the other changed.
    pub what: String,
    /// The values before and on both sides; `None` = there was none.
    pub base: Option<Value>,
    pub ours: Option<Value>,
    pub theirs: Option<Value>,
    /// Which side the merged file has.
    pub chosen: Side,
}

/// What [`merge`] made.
#[derive(Clone, Debug)]
pub struct Merged {
    /// Complete and valid, with one side taken for every conflict.
    pub file: SceneFile,
    pub conflicts: Vec<Conflict>,
}

/// Merges what `ours` and `theirs` changed since `base`. A conflict takes the side that `choices` has for its key, or
/// `default`.
pub fn merge(base: &SceneFile, ours: &SceneFile, theirs: &SceneFile, choices: &HashMap<String, Side>, default: Side) -> Merged {
    let mut m = Merger { choices, default, conflicts: Vec::new(), node: None, name: String::new() };
    let mut file = SceneFile::new(ours.kind);
    file.name = m.text("name", &base.name, &ours.name, &theirs.name);
    file.comment = if ours.comment == base.comment { theirs.comment.clone() } else { ours.comment.clone() };
    let environment = m.value(
        "environment",
        Some(&base.environment.to_value()),
        Some(&ours.environment.to_value()),
        Some(&theirs.environment.to_value()),
    );
    file.environment = environment.and_then(|v| Environment::from_value(&v).ok()).unwrap_or(ours.environment);
    let cube = |f: &SceneFile| f.sky_cubemap.clone().map(Value::Asset);
    file.sky_cubemap = match m.value("environment.sky.cubemap", cube(base).as_ref(), cube(ours).as_ref(), cube(theirs).as_ref()) {
        Some(Value::Asset(path)) => Some(path),
        _ => None,
    };
    let nodes = m.nodes(&Index::new(base), &Index::new(ours), &Index::new(theirs));
    file.nodes = ordered(nodes, base, ours, theirs);
    Merged { file, conflicts: m.conflicts }
}

/// The nodes of a file by id.
struct Index<'a> {
    file: &'a SceneFile,
    at: HashMap<&'a NodeId, usize>,
}

impl<'a> Index<'a> {
    fn new(file: &'a SceneFile) -> Self {
        Self { file, at: file.nodes.iter().enumerate().map(|(i, n)| (&n.id, i)).collect() }
    }

    fn get(&self, id: &NodeId) -> Option<&'a FileNode> {
        self.at.get(id).map(|i| &self.file.nodes[*i])
    }

    /// Whether anything below a node is new or different from the other version.
    fn differs_below(&self, id: &NodeId, other: &Index) -> bool {
        let mut inside = HashSet::from([id]);
        // Parents come before their children.
        self.file.nodes.iter().any(|n| {
            let below = n.parent.as_ref().is_some_and(|p| inside.contains(p));
            if below {
                inside.insert(&n.id);
            }
            below && other.get(&n.id) != Some(n)
        })
    }
}

struct Merger<'a> {
    choices: &'a HashMap<String, Side>,
    default: Side,
    conflicts: Vec<Conflict>,
    node: Option<NodeId>,
    name: String,
}

impl Merger<'_> {
    /// Notes a conflict and tells which side to take.
    fn conflict(&mut self, what: &str, base: Option<&Value>, ours: Option<&Value>, theirs: Option<&Value>) -> Side {
        let key = format!("{}:{what}", self.node.as_ref().map_or("", |n| n.as_str()));
        let chosen = self.choices.get(&key).copied().unwrap_or(self.default);
        self.conflicts.push(Conflict {
            key,
            node: self.node.clone(),
            name: self.name.clone(),
            what: what.to_string(),
            base: base.cloned(),
            ours: ours.cloned(),
            theirs: theirs.cloned(),
            chosen,
        });
        chosen
    }

    fn value(&mut self, what: &str, base: Option<&Value>, ours: Option<&Value>, theirs: Option<&Value>) -> Option<Value> {
        if ours == theirs || theirs == base {
            return ours.cloned();
        }
        if ours == base {
            return theirs.cloned();
        }
        if let (Some(o), Some(t)) = (ours, theirs)
            && let Some(both) = self.inside(what, base, o, t)
        {
            return Some(both);
        }
        match self.conflict(what, base, ours, theirs) {
            Side::Ours => ours.cloned(),
            Side::Theirs => theirs.cloned(),
        }
    }

    /// Merges the fields of two values of the same form; `None` when they have none to compare.
    fn inside(&mut self, what: &str, base: Option<&Value>, ours: &Value, theirs: &Value) -> Option<Value> {
        match (ours, theirs) {
            (Value::Map(o), Value::Map(t)) => {
                let base = if let Some(Value::Map(b)) = base { b.as_slice() } else { &[] };
                Some(Value::Map(self.fields(what, base, o, t)))
            }
            (Value::Enum { variant, fields: o }, Value::Enum { variant: other, fields: t }) if variant == other && !o.is_empty() => {
                let base = match base {
                    Some(Value::Enum { variant: before, fields }) if before == variant => fields.as_slice(),
                    _ => &[],
                };
                Some(Value::Enum { variant: variant.clone(), fields: self.fields(what, base, o, t) })
            }
            // Lists of records (colliders, keys, paints) of one length are compared entry by entry. Points of a shape
            // mean nothing one by one.
            (Value::List(o), Value::List(t)) => {
                let Some(Value::List(b)) = base else { return None };
                let records = |l: &[Value]| l.iter().all(|v| matches!(v, Value::Map(_)));
                if b.len() != o.len() || b.len() != t.len() || !records(b) || !records(o) || !records(t) {
                    return None;
                }
                let entry = |(i, ((b, o), t))| self.value(&format!("{what}[{i}]"), Some(b), Some(o), Some(t));
                Some(Value::List(b.iter().zip(o).zip(t).enumerate().filter_map(entry).collect()))
            }
            _ => None,
        }
    }

    fn fields(
        &mut self,
        what: &str,
        base: &[(String, Value)],
        ours: &[(String, Value)],
        theirs: &[(String, Value)],
    ) -> Vec<(String, Value)> {
        let find = |list: &[(String, Value)], key: &str| list.iter().position(|(k, _)| k == key);
        let mut out = Vec::new();
        let added = theirs.iter().filter(|(k, _)| find(ours, k).is_none());
        for (key, _) in ours.iter().chain(added) {
            let get = |list| find(list, key);
            let path = if what.is_empty() { key.clone() } else { format!("{what}.{key}") };
            let (b, o, t) = (get(base), get(ours), get(theirs));
            if let Some(value) = self.value(&path, b.map(|i| &base[i].1), o.map(|i| &ours[i].1), t.map(|i| &theirs[i].1)) {
                out.push((key.clone(), value));
            }
        }
        out
    }

    fn text(&mut self, what: &str, base: &str, ours: &str, theirs: &str) -> String {
        let value = |s: &str| Value::Str(s.to_string());
        match self.value(what, Some(&value(base)), Some(&value(ours)), Some(&value(theirs))) {
            Some(Value::Str(s)) => s,
            _ => ours.to_string(),
        }
    }

    fn nodes(&mut self, base: &Index, ours: &Index, theirs: &Index) -> HashMap<NodeId, FileNode> {
        let mut out = HashMap::new();
        let added = theirs.file.nodes.iter().filter(|n| ours.get(&n.id).is_none());
        for node in ours.file.nodes.iter().chain(added) {
            let (b, o, t) = (base.get(&node.id), ours.get(&node.id), theirs.get(&node.id));
            self.node = Some(node.id.clone());
            self.name = node.name.clone();
            let merged = match (b, o, t) {
                (b, Some(o), Some(t)) => Some(self.one(b, o, t)),
                (Some(b), Some(kept), None) => self.deleted(b, kept, (ours, base), Side::Theirs),
                (Some(b), None, Some(kept)) => self.deleted(b, kept, (theirs, base), Side::Ours),
                (_, o, t) => o.or(t).cloned(),
            };
            if let Some(node) = merged {
                out.insert(node.id.clone(), node);
            }
        }
        self.keep_parents(&mut out, base, ours, theirs);
        self.cut_loops(&mut out, ours);
        out
    }

    /// A node that `side` deleted and the other one kept.
    fn deleted(&mut self, base: &FileNode, kept: &FileNode, (file, before): (&Index, &Index), side: Side) -> Option<FileNode> {
        if kept == base && !file.differs_below(&kept.id, before) {
            return None;
        }
        let there = Value::Str(kept.name.clone());
        let (ours, theirs) = if side == Side::Ours { (None, Some(&there)) } else { (Some(&there), None) };
        let chosen = self.conflict("node", Some(&Value::Str(base.name.clone())), ours, theirs);
        (chosen != side).then(|| kept.clone())
    }

    fn one(&mut self, base: Option<&FileNode>, ours: &FileNode, theirs: &FileNode) -> FileNode {
        if ours == theirs || base == Some(theirs) {
            return ours.clone();
        }
        if base == Some(ours) {
            return theirs.clone();
        }
        let mut node = ours.clone();
        let before = |f: fn(&FileNode) -> Value| base.map(f);
        let mut field = |what: &str, f: fn(&FileNode) -> Value| self.value(what, before(f).as_ref(), Some(&f(ours)), Some(&f(theirs)));
        if let Some(Value::Str(name)) = field("name", |n| Value::Str(n.name.clone())) {
            node.name = name;
        }
        if let Some(Value::Bool(visible)) = field("visible", |n| Value::Bool(n.visible)) {
            node.visible = visible;
        }
        let place = |n: &FileNode| Value::Str(parent_text(n));
        if let Some(Value::Str(parent)) = field("parent", place)
            && parent != parent_text(ours)
        {
            (node.parent, node.parent_in) = (theirs.parent.clone(), theirs.parent_in.clone());
        }
        let prefab = |n: &FileNode| n.prefab.clone().map_or(Value::None, Value::Asset);
        if let Some(prefab) = field("prefab", prefab) {
            node.prefab = if let Value::Asset(path) = prefab { Some(path) } else { None };
        }
        // Tags are a set: both sides add and remove their own.
        let old = base.map(|b| b.tags.as_slice()).unwrap_or_default();
        node.tags.retain(|tag| theirs.tags.contains(tag) || !old.contains(tag));
        node.tags.extend(theirs.tags.iter().filter(|tag| !old.contains(tag) && !ours.tags.contains(tag)).cloned());
        let of = |f: fn(&FileNode) -> &[(String, Value)]| base.map(f).unwrap_or_default();
        node.components = self.fields("", of(|n| &n.components), &ours.components, &theirs.components);
        node.components.sort_by_key(|(name, _)| component_rank(name));
        node.overrides = self.fields("", of(|n| &n.overrides), &ours.overrides, &theirs.overrides);
        node
    }

    /// One side put a node into another that the other side deleted: what is above it stays.
    fn keep_parents(&mut self, out: &mut HashMap<NodeId, FileNode>, base: &Index, ours: &Index, theirs: &Index) {
        let mut work: Vec<NodeId> = out.keys().cloned().collect();
        work.sort();
        while let Some(id) = work.pop() {
            let Some(parent) = out.get(&id).and_then(|n| n.parent.clone()).filter(|p| !out.contains_key(p)) else { continue };
            let Some(kept) = ours.get(&parent).or(theirs.get(&parent)).or(base.get(&parent)).cloned() else {
                if let Some(node) = out.get_mut(&id) {
                    (node.parent, node.parent_in) = (None, None);
                }
                continue;
            };
            self.node = Some(parent.clone());
            self.name = kept.name.clone();
            // It may be named already: deleted here, changed there, and the deletion was chosen.
            let key = format!("{parent}:node");
            if !self.conflicts.iter().any(|c| c.key == key) {
                let there = |i: &Index| i.get(&parent).map(|n| Value::Str(n.name.clone()));
                self.conflict("node", there(base).as_ref(), there(ours).as_ref(), there(theirs).as_ref());
            }
            out.insert(parent.clone(), kept);
            work.push(parent);
        }
    }

    /// Two moves can put two nodes into each other: then ours counts for both.
    fn cut_loops(&mut self, out: &mut HashMap<NodeId, FileNode>, ours: &Index) {
        let mut ids: Vec<NodeId> = out.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let mut seen = HashSet::from([id.clone()]);
            let mut at = id.clone();
            while let Some(parent) = out.get(&at).and_then(|n| n.parent.clone()) {
                if parent == id {
                    let place = ours.get(&id).map(|n| (n.parent.clone(), n.parent_in.clone())).unwrap_or_default();
                    if let Some(node) = out.get_mut(&id) {
                        self.node = Some(id.clone());
                        self.name = node.name.clone();
                        let mine = if node.parent == place.0 { (None, None) } else { place };
                        let (now, then) = (Value::Str(parent_text(node)), mine.0.as_ref().map(|p| Value::Str(p.to_string())));
                        (node.parent, node.parent_in) = mine;
                        self.conflict("parent", None, then.as_ref(), Some(&now));
                    }
                    break;
                }
                if !seen.insert(parent.clone()) {
                    break;
                }
                at = parent;
            }
        }
    }
}

/// `parent` as it is in the file.
fn parent_text(n: &FileNode) -> String {
    match (&n.parent, &n.parent_in) {
        (Some(p), Some(inside)) => format!("{p}/{inside}"),
        (Some(p), None) => p.to_string(),
        _ => String::new(),
    }
}

/// Puts the nodes into the order of a file: parents first, brothers in the order of the side that moved them.
fn ordered(mut nodes: HashMap<NodeId, FileNode>, base: &SceneFile, ours: &SceneFile, theirs: &SceneFile) -> Vec<FileNode> {
    let order =
        |file: &SceneFile| -> Vec<NodeId> { file.nodes.iter().map(|n| &n.id).filter(|id| nodes.contains_key(id)).cloned().collect() };
    let (before, mine, other) = (order(base), order(ours), order(theirs));
    let common = |list: &[NodeId]| -> Vec<NodeId> {
        let all = |id: &&NodeId| before.contains(id) && mine.contains(id) && other.contains(id);
        list.iter().filter(all).cloned().collect()
    };
    let (mut line, rest) = if common(&mine) == common(&before) { (other, mine) } else { (mine, other) };
    // What only the other file has comes after the node that is before it there.
    let mut last = None;
    let mut place: HashSet<NodeId> = line.iter().cloned().collect();
    for id in rest {
        if place.insert(id.clone()) {
            let at = last.as_ref().and_then(|l| line.iter().position(|x| x == l)).map_or(0, |i| i + 1);
            line.insert(at, id.clone());
        }
        last = Some(id);
    }
    // A parent that was brought back is in neither.
    let mut missing: Vec<NodeId> = nodes.keys().filter(|id| !place.contains(*id)).cloned().collect();
    missing.sort();
    line.extend(missing);
    let mut children: HashMap<Option<NodeId>, Vec<NodeId>> = HashMap::new();
    for id in line {
        children.entry(nodes[&id].parent.clone()).or_default().push(id);
    }
    let mut out = Vec::with_capacity(nodes.len());
    let mut work: Vec<NodeId> = children.remove(&None).unwrap_or_default();
    work.reverse();
    while let Some(id) = work.pop() {
        if let Some(inside) = children.remove(&Some(id.clone())) {
            work.extend(inside.into_iter().rev());
        }
        out.extend(nodes.remove(&id));
    }
    out
}

/// What one version of a file changed: every line names a node and a field, for people.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Added {
        node: NodeId,
        name: String,
    },
    Removed {
        node: NodeId,
        name: String,
    },
    /// `what` as in [`Conflict::what`]; `node` is `None` for the file itself.
    Changed {
        node: Option<NodeId>,
        name: String,
        what: String,
        before: Option<Value>,
        after: Option<Value>,
    },
}

/// The differences between two versions of a file, in the order of the nodes.
pub fn diff(before: &SceneFile, after: &SceneFile) -> Vec<Change> {
    let mut out = Vec::new();
    let mut fields = Vec::new();
    if before.name != after.name {
        fields.push(("name".to_string(), Some(Value::Str(before.name.clone())), Some(Value::Str(after.name.clone()))));
    }
    differences("environment", Some(&before.environment.to_value()), Some(&after.environment.to_value()), &mut fields);
    let cube = |f: &SceneFile| f.sky_cubemap.clone().map(Value::Asset);
    differences("environment.sky.cubemap", cube(before).as_ref(), cube(after).as_ref(), &mut fields);
    let push = |node: Option<&FileNode>, fields: &mut Vec<Field>, out: &mut Vec<Change>| {
        out.extend(fields.drain(..).map(|(what, before, after)| Change::Changed {
            node: node.map(|n| n.id.clone()),
            name: node.map(|n| n.name.clone()).unwrap_or_default(),
            what,
            before,
            after,
        }));
    };
    push(None, &mut fields, &mut out);
    let (old, new) = (Index::new(before), Index::new(after));
    for node in &after.nodes {
        let Some(was) = old.get(&node.id) else {
            out.push(Change::Added { node: node.id.clone(), name: node.name.clone() });
            continue;
        };
        if was == node {
            continue;
        }
        let text = |s: &str| Some(Value::Str(s.to_string()));
        differences("name", text(&was.name).as_ref(), text(&node.name).as_ref(), &mut fields);
        differences("parent", text(&parent_text(was)).as_ref(), text(&parent_text(node)).as_ref(), &mut fields);
        differences("visible", Some(&Value::Bool(was.visible)), Some(&Value::Bool(node.visible)), &mut fields);
        let prefab = |n: &FileNode| n.prefab.clone().map(Value::Asset);
        differences("prefab", prefab(was).as_ref(), prefab(node).as_ref(), &mut fields);
        differences("tags", text(&was.tags.join(", ")).as_ref(), text(&node.tags.join(", ")).as_ref(), &mut fields);
        let map = |list: &[(String, Value)]| Value::Map(list.to_vec());
        differences("", Some(&map(&was.components)), Some(&map(&node.components)), &mut fields);
        differences("", Some(&map(&was.overrides)), Some(&map(&node.overrides)), &mut fields);
        push(Some(node), &mut fields, &mut out);
    }
    let gone = before.nodes.iter().filter(|n| new.get(&n.id).is_none());
    out.extend(gone.map(|n| Change::Removed { node: n.id.clone(), name: n.name.clone() }));
    out
}

type Field = (String, Option<Value>, Option<Value>);

fn differences(what: &str, before: Option<&Value>, after: Option<&Value>, out: &mut Vec<Field>) {
    if before == after {
        return;
    }
    let (Some(Value::Map(b)), Some(Value::Map(a))) = (before, after) else {
        out.push((what.to_string(), before.cloned(), after.cloned()));
        return;
    };
    let get = |list: &'_ [(String, Value)], key: &str| list.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let gone = b.iter().filter(|(k, _)| get(a, k).is_none());
    for (key, _) in a.iter().chain(gone) {
        let path = if what.is_empty() { key.clone() } else { format!("{what}.{key}") };
        differences(&path, get(b, key).as_ref(), get(a, key).as_ref(), out);
    }
}

/// A value in a few words, for a list of changes.
pub fn shown(value: &Value) -> String {
    let numbers = |a: &[f32]| a.iter().map(|x| format!("{}", (x * 1000.0).round() / 1000.0)).collect::<Vec<_>>().join(", ");
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => format!("{}", (f * 1000.0).round() / 1000.0),
        Value::Str(s) | Value::NodeRef(s) | Value::Asset(s) if s.is_empty() => "\"\"".into(),
        Value::Str(s) | Value::NodeRef(s) | Value::Asset(s) => s.clone(),
        Value::Vec2(a) => numbers(a),
        Value::Vec3(a) => numbers(a),
        Value::Vec4(a) => numbers(a),
        Value::Color(c) => {
            let byte = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
            let rgb = format!("#{:02x}{:02x}{:02x}", byte(c[0]), byte(c[1]), byte(c[2]));
            if c[3] < 1.0 { format!("{rgb}{:02x}", byte(c[3])) } else { rgb }
        }
        Value::Enum { variant, fields } if fields.is_empty() => variant.clone(),
        Value::Enum { variant, fields } => format!("{variant} ({})", pairs(fields)),
        Value::Map(fields) => pairs(fields),
        Value::List(items) => match items.as_slice() {
            [] => "[]".into(),
            [first, ..] if items.len() <= 3 && !matches!(first, Value::Map(_)) => items.iter().map(shown).collect::<Vec<_>>().join("; "),
            _ => format!("[{}]", items.len()),
        },
        Value::None => "none".into(),
    }
}

fn pairs(fields: &[(String, Value)]) -> String {
    let some = fields.iter().take(3).map(|(k, v)| format!("{k} = {}", shown(v))).collect::<Vec<_>>().join(", ");
    if fields.len() > 3 { format!("{some}, ...") } else { some }
}

/// Merges three files; the result goes to `out`. The text says which file cannot be read or written.
pub fn merge_files(base: &Path, ours: &Path, theirs: &Path, out: &Path, side: Side) -> Result<Merged, String> {
    // Git gives an empty file as the base when both sides added the file.
    let empty = std::fs::metadata(base).is_ok_and(|m| m.len() == 0);
    let (ours, theirs) = (read(ours)?, read(theirs)?);
    let base = if empty { SceneFile::new(ours.kind) } else { read(base)? };
    if ours.kind != theirs.kind {
        return Err("one side is a scene and the other a prefab".into());
    }
    let merged = merge(&base, &ours, &theirs, &HashMap::new(), side);
    let text = crate::to_string(&merged.file).map_err(|e| e.to_string())?;
    std::fs::write(out, text).map_err(|e| format!("cannot write '{}': {e}", out.display()))?;
    Ok(merged)
}

/// Reads a scene or prefab file.
pub fn read(path: &Path) -> Result<SceneFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    Ok(crate::parse(&text).map_err(|e| format!("'{}': {e}", path.display()))?.file)
}

/// The value of Git's `merge.spark.driver` that makes it call `program` with these arguments.
pub fn git_driver(program: &Path, arguments: &str) -> String {
    let path = program.to_string_lossy();
    // Git runs it with its own shell, on Windows too.
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path).replace('\\', "/").replace('\'', r"'\''");
    format!("'{path}' {arguments}")
}

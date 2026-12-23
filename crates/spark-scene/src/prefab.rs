//! Prefab instances (ADR 0003, rule 7 and the section on format v2): [`expand`] a scene so that every instance becomes
//! the nodes of its prefab with the overrides applied, and [`collapse`] a captured world back, writing only what differs
//! from a fresh instance.
//!
//! In a file an instance is one node, `prefab = "prefabs/door.prefab"`:
//!
//! - the components written on the instance node replace the ones of the prefab's root (a whole component each);
//! - `[node.overrides]` changes the nodes of the prefab, keys `"<node id in the prefab>/<component>.<field>"`
//!   (`"leaf/material.color" = "#8a3b2f"`); `"<node>/<component>"` replaces or adds a whole component, `<component>` may be
//!   `node` for the `name`, `visible` and `tags` of a prefab node;
//! - the same table changes the shape of the instance: `"leaf/node.removed" = true` leaves the node (and all below it)
//!   out, `"leaf/node.parent" = "frame"` puts it under another node of the prefab, `"leaf/node.without" = ["body"]`
//!   takes components away;
//! - children added in the scene use `parent = "<instance id>"`, or `"<instance id>/<node id>"` to attach inside it.
//!
//! Since format v2 a prefab may contain instances of other prefabs (nested prefabs), to any depth. A node inside a
//! nested instance is addressed by the **path of node ids through the instances**: when the prefab `door.prefab` has an
//! instance node `handle` of `handle.prefab`, which has a node `knob`, a scene overrides it with
//! `"handle/knob/material.color"` and attaches a child to it with `parent = "door1/handle/knob"`. The instance node
//! `handle` itself is the root of the nested prefab (`"handle/transform.position"`). Inside the prefab `door.prefab`
//! the instance node `handle` has its own components and `[node.overrides]` for `handle.prefab`, exactly like an
//! instance in a scene (`"knob/material.color"`).
//!
//! A prefab that contains itself, directly or through other prefabs, is an error that shows the chain; so is a chain of
//! instances nested more than [`MAX_DEPTH`] levels or an expansion of more than [`MAX_EXPANDED_NODES`] nodes.
//!
//! [`collapse`] diffs the live nodes against the (fully expanded) prefab. A field set back to the prefab's value
//! disappears from the file unless it belongs to an explicit whole-component replacement. Changes that a file cannot
//! hold (a prefab node moved out of its instance, a mesh made by code) are reported as warnings.

use spark_core::clock::SystemTime;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use spark_core::doc::{
    FileKind, FileNode, MAX_DEPTH, PrefabMember, RESERVED_COMPONENTS, SceneFile, asset_path, mesh_from_value, normalize_component,
};
use spark_core::registry::registry;
use spark_core::{MATERIAL_ASSETS, MeshSource, NodeId};
use spark_reflect::{FieldFlags, Value};

use crate::read::parse;

/// Most nodes one [`expand`] may produce (a prefab that instances prefabs that instance prefabs multiplies quickly:
/// ten levels of ten instances is ten billion nodes).
pub const MAX_EXPANDED_NODES: usize = 200_000;

// ---------------------------------------------------------------------------------------------------------
// Override keys

/// `"leaf/material.color"` or `"handle/knob/material.color"` taken apart.
pub(crate) struct OverrideKey<'a> {
    /// The node: an id of the prefab, or a path of ids through nested instances (`handle/knob`).
    pub node: &'a str,
    pub component: &'a str,
    pub field: Option<&'a str>,
}

/// What an override's component name is.
pub(crate) enum Target {
    /// `node`: the `name`, `visible` and `tags` of a prefab node.
    Node,
    /// A registry component.
    Registry,
    /// `camera`, `script`: kept as plain maps, overridden whole.
    Reserved,
    Unknown,
}

/// Fields of `node` that change the shape of an instance: [`Shape`].
pub(crate) const SHAPE_FIELDS: [&str; 3] = ["removed", "parent", "without"];

/// `"leaf/node.removed"`, `"leaf/node.parent"`: applied to the whole instance after every other override.
enum Shape {
    Removed(bool),
    Parent(NodeId),
}

/// The value of a shape field, checked. `without` is a list of component names.
pub(crate) fn check_shape(field: &str, v: &Value) -> Result<(), String> {
    match (field, v) {
        ("removed", Value::Bool(_)) => Ok(()),
        ("removed", other) => Err(format!("`removed` must be true or false, found {}", other.type_name())),
        ("parent", Value::Str(s)) => NodeId::path(s).map(|_| ()).map_err(|e| format!("`parent`: {e}")),
        ("parent", other) => Err(format!("`parent` must be the id of a node of the prefab, found {}", other.type_name())),
        (_, Value::List(items)) => items.iter().try_for_each(|c| match c {
            Value::Str(c) if registry().component(c).is_some() || RESERVED_COMPONENTS.contains(&c.as_str()) => Ok(()),
            Value::Str(c) => Err(format!("`without`: '{c}' is not a component")),
            other => Err(format!("`without` is a list of component names, found {}", other.type_name())),
        }),
        (_, other) => Err(format!("`without` must be a list of component names, found {}", other.type_name())),
    }
}

pub(crate) fn split_override_key(k: &str) -> Result<OverrideKey<'_>, String> {
    let shape = "\"<node id in the prefab>/<component>.<field>\", e.g. \"leaf/material.color\" (a node of a nested prefab: \"<instance id>/<node id>/<component>.<field>\")";
    let (node, rest) = k.rsplit_once('/').ok_or_else(|| format!("the override key `{k}` must look like {shape}"))?;
    NodeId::path(node).map_err(|e| format!("the override key `{k}`: {e}"))?;
    let (component, field) = match rest.split_once('.') {
        Some((c, f)) => (c, Some(f)),
        None => (rest, None),
    };
    if component.is_empty() || field == Some("") {
        return Err(format!("the override key `{k}` must look like {shape}"));
    }
    if let Some(f) = field
        && let Some((first, _)) = f.split_once('.')
    {
        return Err(format!("the override key `{k}`: override the whole field, write \"{node}/{component}.{first}\" = {{ ... }}"));
    }
    Ok(OverrideKey { node, component, field })
}

pub(crate) fn override_target(k: &OverrideKey<'_>) -> Target {
    if k.component == "node" {
        Target::Node
    } else if RESERVED_COMPONENTS.contains(&k.component) {
        Target::Reserved
    } else if registry().component(k.component).is_some() {
        Target::Registry
    } else {
        Target::Unknown
    }
}

// ---------------------------------------------------------------------------------------------------------
// Errors and prefab files

/// One step of the chain of instances that leads to a problem: the instance node `node`, written in `file`, stands for
/// the prefab `prefab`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainLink {
    /// The file the instance node is written in (`""` = the file that was expanded, whose name was not given).
    pub file: String,
    pub node: NodeId,
    /// The prefab the node instances (`""` when the step is not an instance).
    pub prefab: String,
}

/// A prefab could not be used. The message names the prefab file and, where there is one, the instance.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefabError {
    /// The instance node (written in `file`) the problem is about.
    pub node: Option<NodeId>,
    /// The prefab file as written in the scene.
    pub prefab: Option<String>,
    pub message: String,
    /// The file to open to fix it: the file that holds the instance node, or the prefab itself when its own text is
    /// wrong (then `line` says where). `None` = the file that was expanded, whose name was not given.
    pub file: Option<String>,
    /// The line in `file`, when the problem is a syntax or value error of a prefab file that was read.
    pub line: Option<usize>,
    /// The override key the problem is about (`"handle/knob/material.color"`), when it is one.
    pub key: Option<String>,
    /// The instances that lead to it, outermost first: scene -> prefab -> nested prefab.
    pub chain: Vec<ChainLink>,
}

impl PrefabError {
    fn new(node: Option<&NodeId>, prefab: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            node: node.cloned(),
            prefab: prefab.map(str::to_string),
            message: message.into(),
            file: None,
            line: None,
            key: None,
            chain: Vec::new(),
        }
    }

    /// `levels/a.scene node 'door1' -> prefabs/door.prefab node 'handle' -> prefabs/handle.prefab`.
    pub fn chain_text(&self) -> String {
        let mut parts: Vec<String> = self
            .chain
            .iter()
            .map(|l| if l.file.is_empty() { format!("node '{}'", l.node) } else { format!("{} node '{}'", l.file, l.node) })
            .collect();
        if let Some(last) = self.chain.last().filter(|l| !l.prefab.is_empty()) {
            parts.push(last.prefab.clone());
        }
        parts.join(" -> ")
    }
}

impl fmt::Display for PrefabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(n) = &self.node {
            write!(f, "node '{n}': ")?;
        }
        if let Some(p) = &self.prefab {
            write!(f, "prefab '{p}': ")?;
        }
        f.write_str(&self.message)?;
        if self.chain.len() > 1 || self.chain.first().is_some_and(|l| !l.file.is_empty()) {
            write!(f, " (instance chain: {})", self.chain_text())?;
        }
        Ok(())
    }
}

impl std::error::Error for PrefabError {}

/// Where prefab files come from. A closure `FnMut(&str) -> Result<SceneFile, String>` works; [`FsLoader`] reads the
/// game folder. Errors are plain text: [`expand`] adds the prefab's path and the instance to them.
pub trait PrefabSource {
    fn prefab(&mut self, path: &str) -> Result<SceneFile, String>;
}

impl<F: FnMut(&str) -> Result<SceneFile, String>> PrefabSource for F {
    fn prefab(&mut self, path: &str) -> Result<SceneFile, String> {
        self(path)
    }
}

#[derive(Clone, Debug)]
struct Cached {
    stamp: Option<(SystemTime, u64)>,
    file: std::sync::Arc<SceneFile>,
}

/// What [`FsLoader::refresh`] found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Refreshed {
    /// Files (as they were asked for) that changed on disk and were read again.
    pub changed: Vec<String>,
    /// Files that changed but cannot be read now: `(path, message)`. The previous version stays in use. Each broken
    /// version is reported once.
    pub errors: Vec<(String, String)>,
}

/// Reads prefab files from a game folder (the pack of a shipped game or the disk) and keeps them parsed. A file is read
/// again when its modification time changes, so a prefab edited on disk (and every prefab or scene that uses it,
/// directly or through other prefabs) is seen by the next [`expand`]; [`crate::reload_prefabs`] updates the live
/// instances.
#[derive(Clone, Debug)]
pub struct FsLoader {
    root: PathBuf,
    confine: bool,
    cache: HashMap<String, Cached>,
    /// The version a file had before it was read again, until [`FsLoader::forget_previous`].
    retired: HashMap<String, std::sync::Arc<SceneFile>>,
    /// A broken version of a file, by its modification time: not read or reported again until it changes.
    broken: HashMap<String, (Option<(SystemTime, u64)>, String)>,
    invalidated: HashSet<String>,
    pub(crate) reload_error: Option<String>,
}

impl FsLoader {
    /// `root` is the game folder; with `confine` a path must stay inside it (what game scripts get).
    pub fn new(root: impl Into<PathBuf>, confine: bool) -> Self {
        Self {
            root: root.into(),
            confine,
            cache: HashMap::new(),
            retired: HashMap::new(),
            broken: HashMap::new(),
            invalidated: HashSet::new(),
            reload_error: None,
        }
    }

    /// The game folder.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Moves to another game folder (the files read so far are forgotten).
    pub fn set_root(&mut self, root: &std::path::Path) {
        if self.root != root {
            self.root = root.to_path_buf();
            self.cache.clear();
            self.retired.clear();
            self.broken.clear();
            self.invalidated.clear();
            self.reload_error = None;
        }
    }

    /// The file a game path names.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        if self.confine {
            return spark_core::vfs::jail(&self.root, path);
        }
        let p = std::path::Path::new(path);
        Ok(if p.is_absolute() { p.to_path_buf() } else { self.root.join(p) })
    }

    /// Reads and parses a `.scene` or `.prefab` (not cached).
    pub fn read(&self, path: &str) -> Result<SceneFile, String> {
        let full = self.resolve(path)?;
        let text = spark_core::vfs::read_string(&full)?;
        parse(&text).map(|l| l.file).map_err(|e| format!("'{path}': {e}"))
    }

    fn stamp(&self, path: &str) -> Option<(SystemTime, u64)> {
        if spark_core::vfs::is_packed() {
            return None;
        }
        let full = self.resolve(path).ok()?;
        Some((spark_core::vfs::modified(&full)?, spark_core::vfs::size(&full)?))
    }

    /// A watcher saw a write: reread this cached file even if the timestamp and size did not change.
    pub fn invalidate(&mut self, path: &str) -> bool {
        let key = normalize_path(path);
        let mut found = false;
        for cached in self.cache.keys().filter(|p| p.as_str() == key || cfg!(windows) && p.eq_ignore_ascii_case(&key)) {
            self.invalidated.insert(cached.clone());
            found = true;
        }
        found
    }

    /// Looks at every file read so far and reads again the ones that changed on disk. A file that cannot be read now
    /// keeps its previous version and is reported once in [`Refreshed::errors`].
    pub fn refresh(&mut self) -> Refreshed {
        let mut out = Refreshed::default();
        let mut paths: Vec<String> = self.cache.keys().cloned().collect();
        paths.sort();
        for path in paths {
            let stamp = self.stamp(&path);
            let unchanged = self.broken.get(&path).map_or_else(|| self.cache[&path].stamp == stamp, |(old, _)| *old == stamp);
            if !self.invalidated.remove(&path) && unchanged {
                continue;
            }
            match self.read(&path) {
                Ok(file) => {
                    if self.cache_file(&path, stamp, file) {
                        out.changed.push(path);
                    }
                }
                Err(e) => {
                    if self.broken.get(&path).is_none_or(|(old, error)| *old != stamp || *error != e) {
                        out.errors.push((path.clone(), e.clone()));
                    }
                    self.broken.insert(path, (stamp, e));
                }
            }
        }
        out
    }

    /// The files as they were before the last [`FsLoader::refresh`] (and the files that did not change): what live
    /// instances were made from.
    pub fn previous(&self) -> PreviousFiles<'_> {
        PreviousFiles { loader: self }
    }

    /// Like `previous()`, but load uncached files when placing a new instance. Existing versions stay pinned.
    pub fn pinned(&mut self) -> impl PrefabSource + '_ {
        |path: &str| self.previous().prefab(path).or_else(|_| self.prefab(path))
    }

    /// A single view of the candidate versions read by `refresh`, including new dependencies. Do not pick up
    /// a second disk edit halfway through staging a reload; it belongs to the next transaction.
    pub(crate) fn latest(&mut self) -> impl PrefabSource + '_ {
        |path: &str| {
            let key = normalize_path(path);
            if let Some((_, error)) = self.broken.get(&key) {
                Err(error.clone())
            } else if let Some(c) = self.cache.get(&key) {
                Ok((*c.file).clone())
            } else {
                self.prefab(path)
            }
        }
    }

    fn cache_file(&mut self, key: &str, stamp: Option<(SystemTime, u64)>, file: SceneFile) -> bool {
        self.broken.remove(key);
        if let Some(current) = self.cache.get_mut(key) {
            current.stamp = stamp;
            if *current.file == file {
                return false;
            }
            let old = std::mem::replace(&mut current.file, std::sync::Arc::new(file));
            let baseline = self.retired.entry(key.to_string()).or_insert(old);
            if *baseline == current.file {
                self.retired.remove(key); // edited back to the accepted version
            }
        } else {
            self.cache.insert(key.to_string(), Cached { stamp, file: std::sync::Arc::new(file) });
        }
        true
    }

    /// Files whose old versions are still needed by live instances.
    pub(crate) fn pending_changes(&self) -> Vec<String> {
        self.retired.keys().cloned().collect()
    }

    pub(crate) fn broken_files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.broken.iter().map(|(path, (_, error))| (path.as_str(), error.as_str()))
    }

    /// Drops the previous versions kept for [`FsLoader::previous`].
    pub fn forget_previous(&mut self) {
        self.retired.clear();
    }
}

/// The prefab files as they were before the last [`FsLoader::refresh`] (see [`FsLoader::previous`]). It reads nothing
/// from disk.
pub struct PreviousFiles<'a> {
    loader: &'a FsLoader,
}

impl PrefabSource for PreviousFiles<'_> {
    fn prefab(&mut self, path: &str) -> Result<SceneFile, String> {
        let l = self.loader;
        let key = normalize_path(path);
        match l.retired.get(&key).or_else(|| l.cache.get(&key).map(|c| &c.file)) {
            Some(f) => Ok((**f).clone()),
            None => Err(format!("'{path}' was not loaded")),
        }
    }
}

impl PrefabSource for FsLoader {
    fn prefab(&mut self, path: &str) -> Result<SceneFile, String> {
        let key = normalize_path(path);
        let stamp = self.stamp(path);
        if let Some((bad, error)) = self.broken.get(&key)
            && *bad == stamp
        {
            return Err(error.clone());
        }
        if let Some(c) = self.cache.get(&key)
            && c.stamp == stamp
        {
            return Ok((*c.file).clone());
        }
        let file = self.read(path)?;
        self.cache_file(&key, stamp, file.clone());
        Ok(file)
    }
}

/// A prefab file that has been checked: it is a prefab with exactly one root node.
struct Checked {
    file: SceneFile,
}

fn node_list(nodes: &[FileNode]) -> String {
    nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(", ")
}

/// The path of a prefab as the cycle check compares it (`./a\b.prefab` is `a/b.prefab`).
pub(crate) fn normalize_path(p: &str) -> String {
    if let Ok(path) = spark_core::vfs::game_relative(p) {
        return path;
    }
    let p = p.replace('\\', "/");
    let mut p = p.as_str();
    while let Some(rest) = p.strip_prefix("./") {
        p = rest;
    }
    p.to_string()
}

/// The line number a prefab source error carries (`'prefabs/a.prefab': line 7, column 1: ...`).
fn line_of(message: &str) -> Option<usize> {
    let rest = message.split_once("': ").map(|(_, r)| r).unwrap_or(message);
    let digits: String = rest.strip_prefix("line ")?.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

// ---------------------------------------------------------------------------------------------------------
// The expansion of one prefab

/// What the expansion works with: the source, the chain of instances being expanded and what was read.
struct Ctx<'a> {
    source: &'a mut dyn PrefabSource,
    /// The instance nodes (outermost first) whose prefab is being expanded.
    frames: Vec<ChainLink>,
    /// The prefabs being expanded now, outermost first (normalized paths): meeting one again is a cycle.
    visiting: Vec<String>,
    cache: HashMap<String, Rc<Checked>>,
    /// Nodes produced by every instance so far (see [`MAX_EXPANDED_NODES`]).
    produced: usize,
}

/// The nodes of one expanded instance: the prefab's nodes (keyed by their ids in the prefab, or by the path of ids
/// through nested instances) with the instance's components and overrides applied. The root is first.
struct Group {
    prefab: String,
    /// Key of the root: the id of the prefab's root node.
    root: NodeId,
    nodes: Vec<FileNode>,
}

impl Group {
    fn has(&self, key: &str) -> bool {
        self.nodes.iter().any(|n| n.id.as_str() == key)
    }
}

/// The key of a node of `group` seen from the file that holds the instance node `instance`: the root is the instance
/// node itself, the others are paths below it.
fn key_in(instance: &NodeId, root: &NodeId, key: &NodeId) -> NodeId {
    if key == root { instance.clone() } else { instance.join(key) }
}

impl<'a> Ctx<'a> {
    fn new(source: &'a mut dyn PrefabSource) -> Self {
        Self { source, frames: Vec::new(), visiting: Vec::new(), cache: HashMap::new(), produced: 0 }
    }

    /// An error about the instance being expanded now.
    fn error(&self, message: impl Into<String>) -> PrefabError {
        let last = self.frames.last();
        let mut e = PrefabError::new(last.map(|l| &l.node), last.map(|l| l.prefab.as_str()), message);
        e.file = last.map(|l| l.file.clone()).filter(|f| !f.is_empty());
        e.chain = self.frames.clone();
        e
    }

    /// An error about the node `node` written in `file` (not an instance being expanded).
    fn error_at(&self, file: &str, node: &NodeId, message: impl Into<String>) -> PrefabError {
        let mut e = PrefabError::new(Some(node), None, message);
        e.file = Some(file.to_string()).filter(|f| !f.is_empty());
        e.chain = self.frames.clone();
        e.chain.push(ChainLink { file: file.to_string(), node: node.clone(), prefab: String::new() });
        e
    }

    /// Reads and checks a prefab file (once per expansion).
    fn fetch(&mut self, path: &str) -> Result<Rc<Checked>, PrefabError> {
        let key = normalize_path(path);
        if let Some(c) = self.cache.get(&key) {
            return Ok(c.clone());
        }
        let file = match self.source.prefab(path) {
            Ok(f) => f,
            Err(m) => {
                let mut e = self.error(m.clone());
                e.line = line_of(&m);
                if e.line.is_some() {
                    e.file = Some(path.to_string());
                }
                return Err(e);
            }
        };
        if file.kind != FileKind::Prefab {
            return Err(self.error("this is a scene ([scene] header), not a prefab: a prefab file has a [prefab] header"));
        }
        let roots: Vec<usize> = file.nodes.iter().enumerate().filter(|(_, n)| n.parent.is_none()).map(|(i, _)| i).collect();
        let [_root] = roots[..] else {
            return Err(
                self.error(format!("a prefab has exactly one root node (a [[node]] without `parent`), this one has {}", roots.len()))
            );
        };
        let checked = Rc::new(Checked { file });
        self.cache.insert(key, checked.clone());
        Ok(checked)
    }

    /// Expands the instance node `n` (written in `file`): its prefab with the instance's own components and overrides.
    fn instance(&mut self, n: &FileNode, file: &str) -> Result<Group, PrefabError> {
        let path = n.prefab.as_deref().expect("an instance has a prefab");
        self.frames.push(ChainLink { file: file.to_string(), node: n.id.clone(), prefab: path.to_string() });
        let r = self.instance_inner(n, path);
        self.frames.pop();
        r
    }

    fn instance_inner(&mut self, n: &FileNode, path: &str) -> Result<Group, PrefabError> {
        let norm = normalize_path(path);
        if let Some(at) = self.visiting.iter().position(|p| *p == norm) {
            let mut cycle: Vec<String> = self.visiting[at..].to_vec();
            cycle.push(norm);
            return Err(self.error(format!(
                "prefab cycle: {} (a prefab cannot contain itself, directly or through other prefabs)",
                cycle.join(" -> ")
            )));
        }
        if self.frames.len() > MAX_DEPTH {
            return Err(self.error(format!(
                "prefabs are nested more than {MAX_DEPTH} levels deep (the limit of the hierarchy depth: nodes may be at most {MAX_DEPTH} levels deep)"
            )));
        }
        let pf = self.fetch(path)?;
        self.visiting.push(norm);
        let flat = self.flatten(&pf, path);
        self.visiting.pop();
        let mut nodes = flat?;
        let root = nodes[0].id.clone();

        // The instance node's own components replace the root's.
        {
            let m = &mut nodes[0];
            if !n.name.is_empty() {
                m.name = n.name.clone();
            }
            m.visible = m.visible && n.visible;
            if !n.tags.is_empty() {
                m.tags = n.tags.clone();
            }
            for (name, v) in &n.components {
                m.set_component(name, v.clone());
            }
        }
        let mut shape = Vec::new();
        for (k, v) in &n.overrides {
            let fail = |this: &Self, m: String| {
                let mut e = this.error(format!("override `{k}`: {m}"));
                e.key = Some(k.clone());
                e
            };
            let key = split_override_key(k).map_err(|m| {
                let mut e = self.error(m);
                e.key = Some(k.clone());
                e
            })?;
            let listing = node_list(&nodes);
            if key.component == "node" && matches!(key.field, Some("removed" | "parent")) {
                check_shape(key.field.unwrap_or_default(), v).map_err(|m| fail(self, m))?;
                if key.node == root.as_str() {
                    return Err(fail(self, "the root of the prefab is the instance itself: delete or move the instance".into()));
                }
                let known = nodes.iter().any(|g| g.id.as_str() == key.node);
                match v {
                    // The prefab lost the node too: nothing is left to leave out.
                    Value::Bool(_) if !known => continue,
                    Value::Bool(on) => shape.push((key.node, Shape::Removed(*on), k)),
                    Value::Str(p) if known => match nodes.iter().find(|g| g.id.as_str() == p) {
                        Some(p) => shape.push((key.node, Shape::Parent(p.id.clone()), k)),
                        None => return Err(fail(self, format!("the prefab has no node '{p}' (its nodes: {listing})"))),
                    },
                    _ => return Err(fail(self, format!("the prefab has no node '{}' (its nodes: {listing})", key.node))),
                }
                continue;
            }
            let Some(target) = nodes.iter_mut().find(|g| g.id.as_str() == key.node) else {
                return Err(fail(self, format!("the prefab has no node '{}' (its nodes: {listing})", key.node)));
            };
            apply_override(target, &key, v).map_err(|m| fail(self, m))?;
        }
        reshape(&mut nodes, &shape).map_err(|(k, m)| {
            let mut e = self.error(format!("override `{k}`: {m}"));
            e.key = Some(k);
            e
        })?;
        Ok(Group { prefab: path.to_string(), root, nodes })
    }

    /// The nodes of the prefab `pf` (read from `file`), instances inside it expanded; the root is first. Keys: a node's
    /// id, an inner instance's root is the instance node's id, the other nodes of an inner instance `<instance>/<key>`.
    fn flatten(&mut self, pf: &Checked, file: &str) -> Result<Vec<FileNode>, PrefabError> {
        let nodes = &pf.file.nodes;
        let mut groups: HashMap<NodeId, Group> = HashMap::new();
        for n in nodes {
            if n.prefab.is_some() {
                groups.insert(n.id.clone(), self.instance(n, file)?);
            } else if !n.overrides.is_empty() {
                return Err(self.error_at(
                    file,
                    &n.id,
                    "`overrides` belong to prefab instances (a node with `prefab = \"...\"`); this node is not one",
                ));
            }
        }
        let mut out: Vec<FileNode> = Vec::with_capacity(nodes.len());
        for n in nodes {
            let parent = self.parent_key(file, n, &groups, true)?;
            match groups.get(&n.id) {
                None => {
                    let mut c = n.clone();
                    c.parent = parent;
                    c.parent_in = None;
                    out.push(c);
                }
                Some(g) => {
                    for (i, m) in g.nodes.iter().enumerate() {
                        let mut m = m.clone();
                        m.parent = if i == 0 { parent.clone() } else { m.parent.map(|p| key_in(&n.id, &g.root, &p)) };
                        m.id = key_in(&n.id, &g.root, &m.id);
                        out.push(m);
                    }
                }
            }
        }
        self.produced += out.len();
        if self.produced > MAX_EXPANDED_NODES {
            return Err(self.error(format!(
                "the instances expand to more than {MAX_EXPANDED_NODES} nodes (prefabs that contain prefabs multiply: check for an instance that is not meant to be there)"
            )));
        }
        if let Some(r) = out.iter().position(|n| n.parent.is_none())
            && r != 0
        {
            let root = out.remove(r);
            out.insert(0, root);
        }
        Ok(out)
    }

    /// The parent of `n` as a key of the expanded file (`nested`: keys of the file that holds the instances, else
    /// the keys of the group, the caller maps them to ids).
    fn parent_key(&self, file: &str, n: &FileNode, groups: &HashMap<NodeId, Group>, nested: bool) -> Result<Option<NodeId>, PrefabError> {
        let (Some(p), Some(inner)) = (&n.parent, &n.parent_in) else { return Ok(n.parent.clone()) };
        let Some(g) = groups.get(p) else {
            return Err(self.error_at(
                file,
                &n.id,
                format!("`parent = \"{p}/{inner}\"` needs '{p}' to be a prefab instance (a node with `prefab = \"...\"`)"),
            ));
        };
        if *inner != g.root && !g.has(inner.as_str()) {
            let mut e = self.error_at(
                file,
                &n.id,
                format!("`parent = \"{p}/{inner}\"`: the prefab has no node '{inner}' (its nodes: {})", node_list(&g.nodes)),
            );
            e.prefab = Some(g.prefab.clone());
            return Err(e);
        }
        Ok(Some(if nested { key_in(p, &g.root, inner) } else { inner.clone() }))
    }
}

// ---------------------------------------------------------------------------------------------------------
// expand

/// FNV-1a of `instance/node#salt` as 8 hex digits, probed until it is free: the ids of a prefab's nodes in a scene
/// are the same on every load, and never clash with the ids of the file or (`taken`) of the world.
fn derive_id(instance: &NodeId, node: &NodeId, used: &mut HashSet<NodeId>, taken: &dyn Fn(&NodeId) -> bool) -> NodeId {
    let mut salt = 0u32;
    loop {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in format!("{instance}/{node}#{salt}").bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        let id = NodeId::new(&format!("{:08x}", (h >> 32) as u32)).expect("8 hex digits are a valid id");
        if !used.contains(&id) && !taken(&id) {
            used.insert(id.clone());
            return id;
        }
        salt += 1;
    }
}

/// Turns every prefab instance of `file` into the nodes of its prefab with the overrides applied.
///
/// The instance root keeps the id of the instance node; the other nodes get derived ids (unique in the file and not
/// `taken`). Every expanded node carries a [`PrefabMember`], which is what [`spark_core::doc::instantiate`] uses to
/// remember the instance; for a node of a nested prefab its `node` is the path of ids through the instances. Nodes that
/// are not instances are copied; a node whose `parent` is `"door1/leaf"` is attached to that node of the instance. A
/// file without instances comes back unchanged.
///
/// Errors name the instance, the prefab and the chain of instances that leads to it ([`PrefabError::chain`]).
pub fn expand(file: &SceneFile, source: &mut dyn PrefabSource, taken: &dyn Fn(&NodeId) -> bool) -> Result<SceneFile, PrefabError> {
    expand_named(file, "", source, taken)
}

/// [`expand`] of a file whose game path is `name` (`"levels/arena.scene"`): errors name it, and a prefab that contains
/// itself is found when the chain comes back to `name`.
pub fn expand_named(
    file: &SceneFile,
    name: &str,
    source: &mut dyn PrefabSource,
    taken: &dyn Fn(&NodeId) -> bool,
) -> Result<SceneFile, PrefabError> {
    expand_reusing(file, name, source, taken, &|_, _| None)
}

/// [`expand_named`] that keeps the ids live instances already have: `previous_id` gets the instance and the node of the
/// prefab, `None` = a new id.
pub fn expand_reusing(
    file: &SceneFile,
    name: &str,
    source: &mut dyn PrefabSource,
    taken: &dyn Fn(&NodeId) -> bool,
    previous_id: &dyn Fn(&NodeId, &NodeId) -> Option<NodeId>,
) -> Result<SceneFile, PrefabError> {
    let is_instance = |n: &FileNode| n.prefab.is_some() && n.member.is_none();
    if !file.nodes.iter().any(is_instance) {
        return Ok(file.clone());
    }
    let mut ctx = Ctx::new(source);
    if file.kind == FileKind::Prefab && !name.is_empty() {
        ctx.visiting.push(normalize_path(name));
    }
    let mut used: HashSet<NodeId> = file.nodes.iter().map(|n| n.id.clone()).collect();
    // The instances, and for each the id every one of its nodes has in the expanded file.
    let mut groups: HashMap<NodeId, Group> = HashMap::new();
    let mut ids: HashMap<NodeId, HashMap<NodeId, NodeId>> = HashMap::new();
    for n in file.nodes.iter().filter(|n| is_instance(n)) {
        let g = ctx.instance(n, name)?;
        let mut map = HashMap::new();
        for m in &g.nodes {
            let id = if m.id == g.root {
                n.id.clone()
            } else if let Some(id) = previous_id(&n.id, &m.id).filter(|id| *id != n.id) {
                if !used.insert(id.clone()) {
                    return Err(ctx.error_at(name, &n.id, format!("previous prefab node ID '{id}' is no longer available")));
                }
                id
            } else {
                derive_id(&n.id, &m.id, &mut used, taken)
            };
            map.insert(m.id.clone(), id);
        }
        ids.insert(n.id.clone(), map);
        groups.insert(n.id.clone(), g);
    }

    let mut out = file.clone();
    out.nodes.clear();
    for n in &file.nodes {
        let parent = match ctx.parent_key(name, n, &groups, false)? {
            Some(inner) if n.parent_in.is_some() => n.parent.as_ref().and_then(|p| ids.get(p)).and_then(|m| m.get(&inner)).cloned(),
            other => other,
        };
        let Some(g) = groups.get(&n.id) else {
            let mut c = n.clone();
            c.parent = parent;
            c.parent_in = None;
            out.nodes.push(c);
            continue;
        };
        let map = &ids[&n.id];
        let mut replacements: HashMap<&str, Vec<String>> = HashMap::new();
        for (key, _) in &n.overrides {
            let key = split_override_key(key).expect("instance overrides were already checked");
            if key.field.is_none() {
                replacements.entry(key.node).or_default().push(key.component.to_string());
            }
        }
        replacements.entry(g.root.as_str()).or_default().extend(n.components.iter().map(|(name, _)| name.clone()));
        for (i, m) in g.nodes.iter().enumerate() {
            let mut m = m.clone();
            m.replaced_components = replacements.remove(m.id.as_str()).unwrap_or_default();
            m.member = Some(PrefabMember { instance: n.id.clone(), node: m.id.clone() });
            m.id = map[&m.id].clone();
            m.parent = if i == 0 { parent.clone() } else { m.parent.as_ref().map(|p| map[p].clone()) };
            m.parent_in = None;
            m.overrides.clear();
            m.prefab = (i == 0).then(|| g.prefab.clone());
            out.nodes.push(m);
        }
    }
    check_depth(&out.nodes, &ctx)?;
    Ok(out)
}

/// The hierarchy of the expanded file must stay within [`MAX_DEPTH`] levels (the instances add levels).
fn check_depth(nodes: &[FileNode], ctx: &Ctx<'_>) -> Result<(), PrefabError> {
    let index: HashMap<&NodeId, usize> = nodes.iter().enumerate().map(|(i, n)| (&n.id, i)).collect();
    let parent_of: Vec<Option<usize>> = nodes.iter().map(|n| n.parent.as_ref().and_then(|p| index.get(p).copied())).collect();
    let mut depth = vec![0usize; nodes.len()];
    for i in 0..nodes.len() {
        let mut pending = Vec::new();
        let mut cur = Some(i);
        while let Some(c) = cur {
            if depth[c] != 0 {
                break;
            }
            pending.push(c);
            cur = parent_of[c];
            if pending.len() > nodes.len() {
                return Ok(()); // a cycle: the structure check of the instantiation reports it
            }
        }
        let mut d = cur.map_or(0, |c| depth[c]);
        for c in pending.into_iter().rev() {
            d += 1;
            depth[c] = d;
            if d > MAX_DEPTH {
                let mut e =
                    ctx.error_at("", &nodes[c].id, format!("the instances expand to a hierarchy more than {MAX_DEPTH} levels deep"));
                e.chain.clear();
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Moves nodes under their new parents, then leaves the removed ones out with everything below them.
fn reshape(nodes: &mut Vec<FileNode>, shape: &[(&str, Shape, &String)]) -> Result<(), (String, String)> {
    if shape.is_empty() {
        return Ok(());
    }
    let index: HashMap<NodeId, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id.clone(), i)).collect();
    let at = |id: &str| nodes.iter().position(|n| n.id.as_str() == id);
    let moves: Vec<_> = shape
        .iter()
        .filter_map(|(id, s, k)| if let Shape::Parent(p) = s { Some((at(id)?, p.clone(), (*k).clone())) } else { None })
        .collect();
    let mut gone: HashSet<usize> =
        shape.iter().filter(|(_, s, _)| matches!(s, Shape::Removed(true))).filter_map(|(id, ..)| at(id)).collect();
    for (i, p, _) in &moves {
        nodes[*i].parent = Some(p.clone());
    }
    let up = |i: usize| nodes[i].parent.as_ref().and_then(|p| index.get(p).copied());
    for (i, _, k) in &moves {
        let (mut cur, mut steps) = (up(*i), 0);
        while let Some(c) = cur {
            if c == *i || steps > nodes.len() {
                return Err((k.clone(), "the node would be its own ancestor".into()));
            }
            steps += 1;
            cur = up(c);
        }
    }
    if gone.is_empty() {
        return Ok(());
    }
    for i in 0..nodes.len() {
        let mut path = vec![i];
        while let Some(&last) = path.last() {
            if gone.contains(&last) {
                gone.extend(path);
                break;
            }
            match up(last) {
                Some(p) => path.push(p),
                None => break,
            }
        }
    }
    let mut i = 0;
    nodes.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
    Ok(())
}

/// Applies one override to the expanded node it names.
fn apply_override(node: &mut FileNode, k: &OverrideKey<'_>, v: &Value) -> Result<(), String> {
    match (override_target(k), k.field) {
        (Target::Unknown, _) => Err(format!("'{}' is not a component", k.component)),
        (Target::Node, Some("name")) => match v {
            Value::Str(s) => {
                node.name = s.clone();
                Ok(())
            }
            other => Err(format!("`name` must be a string, found {}", other.type_name())),
        },
        (Target::Node, Some("visible")) => match v {
            Value::Bool(b) => {
                node.visible = *b;
                Ok(())
            }
            other => Err(format!("`visible` must be true or false, found {}", other.type_name())),
        },
        (Target::Node, Some("tags")) => match v {
            Value::List(items) => {
                node.tags = items.iter().filter_map(|t| if let Value::Str(s) = t { Some(s.clone()) } else { None }).collect();
                Ok(())
            }
            other => Err(format!("`tags` must be a list of strings, found {}", other.type_name())),
        },
        (Target::Node, Some("without")) => {
            check_shape("without", v)?;
            let Value::List(names) = v else { return Ok(()) };
            node.components.retain(|(name, _)| !names.iter().any(|n| matches!(n, Value::Str(n) if n == name)));
            Ok(())
        }
        (Target::Node, _) => Err("`node` has the fields `name`, `visible`, `tags`, `removed`, `parent` and `without`".into()),
        (Target::Reserved, None) => {
            node.set_component(k.component, v.clone());
            Ok(())
        }
        (Target::Reserved, Some(_)) => Err(format!("`{}` is overridden whole", k.component)),
        (Target::Registry, None) => {
            let v = normalize_component(k.component, v).map_err(|e| e.to_string())?;
            node.set_component(k.component, v);
            Ok(())
        }
        (Target::Registry, Some(_)) if k.component == "mesh" => Err("a mesh is overridden whole".into()),
        (Target::Registry, Some(field)) => {
            let mut cur = match node.component(k.component) {
                Some(c) => c.clone(),
                None => normalize_component(k.component, &Value::Map(Vec::new())).map_err(|e| e.to_string())?,
            };
            let Value::Map(pairs) = &mut cur else { return Err(format!("component `{}` is not a table", k.component)) };
            match pairs.iter_mut().find(|(n, _)| n == field) {
                Some(slot) => slot.1 = v.clone(),
                None => pairs.push((field.to_string(), v.clone())),
            }
            // Validates the value (ranges, types) and widens numbers the way every component value is.
            let norm = normalize_component(k.component, &cur).map_err(|e| e.to_string())?;
            node.set_component(k.component, norm);
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// collapse

/// What [`collapse`] made.
#[derive(Clone, Debug, PartialEq)]
pub struct Collapsed {
    /// The document to write: instances are one node again, with the components and overrides that differ from the
    /// prefab; nodes added to an instance are normal nodes that name their parent.
    pub file: SceneFile,
    /// Changes to prefab instances that a file cannot hold (a prefab node moved out of its instance, a mesh made by code). The prefab's version stays; nothing is dropped without a line here.
    pub warnings: Vec<String>,
}

/// The inverse of [`expand`] for a captured world ([`spark_core::doc::capture`]): the nodes of every live instance are
/// compared with their prefab (fully expanded: nested instances included) and replaced by one instance node with the
/// differences. A change to a node of a nested prefab becomes an override with the path of ids
/// (`"handle/knob/material.color"`).
pub fn collapse(captured: &SceneFile, source: &mut dyn PrefabSource) -> Result<Collapsed, PrefabError> {
    let mut warnings = Vec::new();
    let is_root = |n: &FileNode| n.prefab.is_some() && n.member.as_ref().is_some_and(|m| m.instance == n.id);
    if !captured.nodes.iter().any(|n| n.member.is_some()) {
        return Ok(Collapsed { file: captured.clone(), warnings });
    }
    // Captured node id -> (instance root, node in the prefab), and back.
    let mut member_of: HashMap<&NodeId, &PrefabMember> = HashMap::new();
    let mut by_prefab: HashMap<(&NodeId, &NodeId), &FileNode> = HashMap::new();
    let mut by_id: HashMap<&NodeId, &FileNode> = HashMap::new();
    for n in &captured.nodes {
        by_id.insert(&n.id, n);
        if let Some(m) = &n.member {
            member_of.insert(&n.id, m);
            by_prefab.insert((&m.instance, &m.node), n);
        }
    }
    let mut ctx = Ctx::new(source);
    let mut prefabs: HashMap<String, Vec<FileNode>> = HashMap::new();
    let mut out = captured.clone();
    out.nodes.clear();
    for n in &captured.nodes {
        if n.member.is_some() && !is_root(n) {
            // A prefab node below the root: part of its instance node.
            continue;
        }
        let parent = collapsed_parent(n, &member_of);
        let mut c = n.clone();
        c.parent = parent.0;
        c.parent_in = parent.1;
        c.member = None;
        c.replaced_components.clear();
        if !is_root(n) {
            out.nodes.push(c);
            continue;
        }
        let path = n.prefab.as_deref().expect("a root has a prefab").to_string();
        if !prefabs.contains_key(&path) {
            let flat = flat_prefab(&mut ctx, &path, &n.id)?;
            prefabs.insert(path.clone(), flat);
        }
        let flat = &prefabs[&path];
        let mut inst = FileNode::new(n.id.clone());
        inst.components.clear();
        inst.parent = c.parent;
        inst.parent_in = c.parent_in;
        inst.prefab = Some(path.clone());
        let mut w = |msg: String| warnings.push(format!("instance '{}' of '{path}': {msg}", n.id));
        for (i, pn) in flat.iter().enumerate() {
            let Some(live) = by_prefab.get(&(&n.id, &pn.id)) else {
                // Below a removed node everything is gone with it.
                if pn.parent.as_ref().is_none_or(|p| by_prefab.contains_key(&(&n.id, p))) {
                    inst.overrides.push((format!("{}/node.removed", pn.id), Value::Bool(true)));
                }
                continue;
            };
            let at = format!("{}/", pn.id);
            diff_node(live, pn, i == 0, &at, &mut inst, &mut w);
            if i == 0 {
                continue;
            }
            let expected = pn.parent.as_ref().and_then(|p| by_prefab.get(&(&n.id, p))).map(|p| &p.id);
            if live.parent.as_ref() == expected {
                continue;
            }
            match live.parent.as_ref().and_then(|p| member_of.get(p)).filter(|m| m.instance == n.id) {
                Some(m) => inst.overrides.push((format!("{at}node.parent"), Value::Str(m.node.to_string()))),
                None => w(format!("node '{}' was moved out of the instance; that is not saved, it is back in its place on load", pn.id)),
            }
        }
        out.nodes.push(inst);
    }
    Ok(Collapsed { file: out, warnings })
}

/// Nodes of the captured instances that live outside the captured subtrees (moved there by a script or an edit). A
/// [`collapse`] of the subtrees alone would take them for removed.
pub fn strays(world: &spark_core::World, captured: &SceneFile) -> Vec<String> {
    let ids: HashSet<&NodeId> = captured.nodes.iter().map(|n| &n.id).collect();
    let mut out = Vec::new();
    for root in captured.nodes.iter().filter(|n| n.member.as_ref().is_some_and(|m| m.instance == n.id)) {
        let Some(instance) = world.prefab_instance(&root.id) else { continue };
        for (key, id) in instance.members.iter().filter(|(_, id)| !ids.contains(id) && world.find_node(id).is_some()) {
            out.push(format!("instance '{}' of '{}': node '{key}' ('{id}') was moved out of the instance", root.id, instance.path));
        }
    }
    out
}

/// The prefab `path` with every nested instance expanded, keyed like the members of a live instance.
fn flat_prefab(ctx: &mut Ctx<'_>, path: &str, instance: &NodeId) -> Result<Vec<FileNode>, PrefabError> {
    ctx.frames.push(ChainLink { file: String::new(), node: instance.clone(), prefab: path.to_string() });
    ctx.visiting.push(normalize_path(path));
    let r = ctx.fetch(path).and_then(|pf| ctx.flatten(&pf, path));
    ctx.visiting.pop();
    ctx.frames.pop();
    r
}

/// `(parent, parent_in)` of a node that is not part of an instance: a node added under a prefab node attaches to the
/// instance (`"door1"` for its root, `"door1/leaf"` or `"door1/handle/knob"` for another node).
fn collapsed_parent(n: &FileNode, member_of: &HashMap<&NodeId, &PrefabMember>) -> (Option<NodeId>, Option<NodeId>) {
    let Some(p) = &n.parent else { return (None, None) };
    match member_of.get(p) {
        Some(m) if m.instance != *p => (Some(m.instance.clone()), Some(m.node.clone())),
        _ => (Some(p.clone()), None),
    }
}

/// A component value without what a file cannot hold (runtime handles), or `None` when nothing of it can be saved.
fn saveable(name: &str, v: &Value, warn: &mut dyn FnMut(String)) -> Option<Value> {
    if name == "mesh" {
        return match mesh_from_value(v) {
            Ok((MeshSource::RuntimeOnly, _)) => {
                warn("the mesh was made by code (Mesh.custom) and has no recipe; the prefab's mesh is kept".into());
                None
            }
            Ok((_, lod)) if lod.iter().any(|(_, s)| *s == MeshSource::RuntimeOnly) => {
                warn("a level of detail was made by code and has no recipe; the prefab's mesh is kept".into());
                None
            }
            _ => Some(v.clone()),
        };
    }
    let (Some(info), Value::Map(pairs)) = (registry().component(name), v) else { return Some(v.clone()) };
    let ty = info.info();
    let mut kept = Vec::with_capacity(pairs.len());
    for (k, val) in pairs {
        let transient = ty.field(k).is_some_and(|f| f.flags.contains(FieldFlags::TRANSIENT));
        let handle = transient && asset_path(val).is_none() && matches!(val, Value::Asset(_));
        if handle {
            warn(format!("{name}.{k} was made by code (not loaded from a file) and cannot be saved; the prefab's value is kept"));
        } else {
            kept.push((k.clone(), val.clone()));
        }
    }
    Some(Value::Map(kept))
}

/// Records field differences, except for explicitly replaced components and components that cannot be patched field by field.
fn diff_node(live: &FileNode, prefab: &FileNode, root: bool, at: &str, inst: &mut FileNode, warn: &mut dyn FnMut(String)) {
    let describe = |what: String| if root { what } else { format!("node '{}': {what}", prefab.id) };
    if live.name != prefab.name && !live.name.is_empty() {
        if root {
            inst.name = live.name.clone();
        } else {
            inst.overrides.push((format!("{at}node.name"), Value::Str(live.name.clone())));
        }
    }
    if live.visible != prefab.visible {
        if root && !live.visible {
            inst.visible = false;
        } else if root {
            inst.overrides.push((format!("{at}node.visible"), Value::Bool(true)));
        } else {
            inst.overrides.push((format!("{at}node.visible"), Value::Bool(live.visible)));
        }
    }
    if live.tags != prefab.tags {
        if root && !live.tags.is_empty() {
            inst.tags = live.tags.clone();
        } else {
            inst.overrides.push((format!("{at}node.tags"), Value::List(live.tags.iter().map(|t| Value::Str(t.clone())).collect())));
        }
    }
    for (name, cv) in &live.components {
        let mut w = |m: String| warn(describe(format!("{name}: {m}")));
        // Capture omits empty map slots. Check before saveable removes runtime-only handles:
        // those warn and keep the inherited asset, unlike a deliberate clear. TOML has no null.
        let base = prefab.component(name);
        let cleared_map = name == "material"
            && base
                .is_some_and(|m| MATERIAL_ASSETS.into_iter().any(|k| m.field(k).and_then(asset_path).is_some() && cv.field(k).is_none()));
        let Some(cv) = saveable(name, cv, &mut w) else { continue };
        if cleared_map || live.replaced_components.contains(name) {
            if root {
                inst.set_component(name, cv);
            } else {
                inst.overrides.push((format!("{at}{name}"), cv));
            }
            continue;
        }
        match base {
            Some(pv) if *pv == cv => {}
            None if root => inst.set_component(name, cv),
            None => inst.overrides.push((format!("{at}{name}"), cv)),
            Some(pv) => match (&cv, pv) {
                (Value::Map(cur), Value::Map(base)) if name != "mesh" && !RESERVED_COMPONENTS.contains(&name.as_str()) => {
                    for (k, val) in cur {
                        if base.iter().find(|(bk, _)| bk == k).map(|(_, b)| b) != Some(val) {
                            inst.overrides.push((format!("{at}{name}.{k}"), val.clone()));
                        }
                    }
                }
                _ if root => inst.set_component(name, cv),
                _ => inst.overrides.push((format!("{at}{name}"), cv)),
            },
        }
    }
    let without: Vec<Value> =
        prefab.components.iter().filter(|(name, _)| live.component(name).is_none()).map(|(name, _)| Value::Str(name.clone())).collect();
    if !without.is_empty() {
        inst.overrides.push((format!("{at}node.without"), Value::List(without)));
    }
}

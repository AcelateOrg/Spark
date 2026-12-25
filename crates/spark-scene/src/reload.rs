//! Prefab reload: a prefab file that changed on disk updates every live instance that uses it, directly or through other
//! prefabs (a nested prefab is a dependency of every prefab that contains it, and of every scene that contains those).
//!
//! The files are watched by the [`FsLoader`] (it knows which files were read and their modification times). When one
//! changed, [`reload_prefabs`] finds the live instances whose prefab depends on it and replaces each one in place:
//!
//! 1. the instance and everything below it (children added to the instance included) is captured and collapsed against
//!    the *previous* versions of the files, which gives the instance node with exactly what differs from its prefab
//!    (overrides written in the scene and values changed at run time);
//! 2. that is expanded again against the new versions, so a nested prefab's new values show up and the overrides are
//!    applied on top of them;
//! 3. the old objects are deleted and the new ones created at the same place of the hierarchy, in one all-or-nothing
//!    step: an instance that cannot be rebuilt (an override names a node the new prefab no longer has, the new file is
//!    broken) keeps running as it was and the problem is reported.
//!
//! The objects of the instance are new objects (script handles to the old ones are dead, object scripts start again);
//! the node ids of the instance are the same.

use std::collections::{HashMap, HashSet};

use spark_core::doc::{FileKind, FileNode, PrefabInstance, SceneFile, capture_subtrees, instantiate_replacing_in_place};
use spark_core::{NodeId, World};

use crate::prefab::{FsLoader, PrefabSource, collapse, expand_reusing, normalize_path, strays};

/// What [`reload_prefabs`] did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReloadReport {
    /// The prefab files that changed on disk and were read again.
    pub files: Vec<String>,
    /// The roots (node ids) of the live instances that were rebuilt.
    pub instances: Vec<NodeId>,
    /// Changes the files cannot hold, found while collapsing the old instances (see [`crate::Collapsed`]).
    pub warnings: Vec<String>,
    /// Files that cannot be read and instances that could not be rebuilt. The previous version keeps running.
    pub errors: Vec<String>,
}

impl ReloadReport {
    /// Nothing changed and nothing went wrong.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.errors.is_empty()
    }
}

/// Every prefab path `path` uses, directly or through other prefabs (normalized, `path` itself included). Files that
/// cannot be read end the walk there.
fn closure(source: &mut dyn PrefabSource, path: &str) -> HashSet<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut todo = vec![path.to_string()];
    while let Some(p) = todo.pop() {
        if !seen.insert(normalize_path(&p)) {
            continue;
        }
        if let Ok(file) = source.prefab(&p) {
            todo.extend(file.nodes.iter().filter_map(|n| n.prefab.clone()));
        }
    }
    seen
}

/// Looks for prefab files that changed since they were read; when there are some, rebuilds every live instance of
/// `world` that depends on them. Cheap when nothing changed (a `stat` per file read so far). See the module
/// documentation.
pub fn reload_prefabs(world: &mut World, loader: &mut FsLoader) -> ReloadReport {
    reload_prefabs_with(world, loader, &HashMap::new(), HashSet::new(), |_, _| Ok(()))
}

/// Like [`reload_prefabs`], also prepares editor history against the same versions and node IDs. `retained`
/// includes instances currently absent from the world but reachable by undo or redo. `reserved` includes
/// their IDs and those of ordinary nodes that can return. Publish anything computed by `prepare` only if
/// the report has accepted files: a failure in history or in a live subtree rejects the transaction.
pub fn reload_prefabs_with(
    world: &mut World,
    loader: &mut FsLoader,
    retained: &HashMap<NodeId, PrefabInstance>,
    mut reserved: HashSet<NodeId>,
    prepare: impl FnOnce(&mut World, &mut PrefabUpdate<'_>) -> Result<(), String>,
) -> ReloadReport {
    let mut report = ReloadReport::default();
    let refreshed = loader.refresh();
    let mut pending = loader.pending_changes();
    pending.sort();
    if pending.is_empty() && refreshed.errors.is_empty() {
        loader.reload_error = None;
        return report;
    }
    let changed: HashSet<_> = pending.iter().map(String::as_str).collect();
    // A newly discovered dependency is a candidate too. If its parent is rejected, do not remember
    // that dependency as an accepted version for a later spawn/load that refers to it independently.
    let mut candidate = loader.clone();

    // The live instances that use a changed file, in the version they were made from or in the new one.
    let live = world.prefab_instances();
    let all: HashMap<_, _> = retained.iter().chain(live.iter().copied()).collect();
    let mut affected = HashSet::new();
    let mut dependencies = HashMap::new();
    for (&root, &inst) in &all {
        let path = &inst.path;
        let (uses_new, uses_old) = dependencies.entry(path).or_insert_with(|| {
            let new = closure(&mut candidate.latest(), path);
            let old = closure(&mut loader.previous(), path);
            (new, old)
        });
        if uses_new.iter().chain(uses_old.iter()).any(|p| changed.contains(p.as_str())) {
            affected.insert(root.clone());
        }
    }
    // A broken file from a closed level or one no longer referenced by the new graph cannot block the rest.
    let uses: HashSet<_> = dependencies.values().flat_map(|(latest, _)| latest.iter().map(String::as_str)).collect();
    report.errors.extend(
        refreshed
            .errors
            .iter()
            .filter(|(p, _)| uses.contains(p.as_str()))
            .map(|(p, e)| format!("{p}: {e} (the previous version keeps running)")),
    );
    if loader.broken_files().any(|(p, _)| uses.contains(p)) || pending.is_empty() {
        return report;
    }
    if !affected.is_empty() {
        let mut members = HashMap::new();
        reserved.extend(world.scene.iter().filter_map(|(oid, _)| world.node_id_of(oid).cloned()));
        for (root, inst) in all {
            for (key, id) in &inst.members {
                reserved.insert(id.clone());
                members.insert((root.clone(), key.clone()), id.clone());
            }
        }
        let mut update = PrefabUpdate { loader: &mut candidate, affected, members, reserved };
        let mark = world.assets.mark();
        match prepare(world, &mut update).and_then(|()| replace_instances(world, &mut update)) {
            Ok((roots, warnings)) => {
                report.instances = roots;
                report.warnings = warnings;
            }
            Err(e) => {
                world.assets.rollback(mark);
                if loader.reload_error.as_ref() != Some(&e) {
                    report.errors.push(format!("{e} (the previous instances keep running)"));
                    loader.reload_error = Some(e);
                }
                return report;
            }
        }
    }
    report.files = pending;
    candidate.forget_previous();
    candidate.reload_error = None;
    *loader = candidate;
    report
}

/// Accepted and candidate prefab versions for a single reload. Derived IDs are assigned once, including for nodes
/// first seen in an undo snapshot, so the history and the live subtrees agree about a node's identity.
pub struct PrefabUpdate<'a> {
    loader: &'a mut FsLoader,
    affected: HashSet<NodeId>,
    members: HashMap<(NodeId, NodeId), NodeId>,
    reserved: HashSet<NodeId>,
}

impl PrefabUpdate<'_> {
    pub fn affects(&self, root: &NodeId) -> bool {
        self.affected.contains(root)
    }

    /// The prefab before and after the edit, without this instance's overrides.
    pub fn baselines(&mut self, root: &NodeId, path: &str, name: &str) -> Result<(SceneFile, SceneFile), crate::PrefabError> {
        let mut file = SceneFile::new(FileKind::Prefab);
        let mut node = FileNode::new(root.clone());
        node.components.clear();
        node.prefab = Some(path.to_string());
        file.nodes.push(node);
        let old = expand_reusing(&file, name, &mut self.loader.previous(), &|id| self.reserved.contains(id), &|root, key| {
            self.members.get(&(root.clone(), key.clone())).cloned()
        })?;
        let new = self.expand(&file, name)?;
        Ok((old, new))
    }

    /// Keeps the overrides of a captured subtree while expanding it against the new files.
    pub fn reexpand(&mut self, captured: &SceneFile, name: &str) -> Result<crate::Collapsed, crate::PrefabError> {
        let mut collapsed = collapse(captured, &mut self.loader.previous())?;
        collapsed.file = self.expand(&collapsed.file, name)?;
        Ok(collapsed)
    }

    fn expand(&mut self, file: &SceneFile, name: &str) -> Result<SceneFile, crate::PrefabError> {
        let expanded = expand_reusing(file, name, &mut self.loader.latest(), &|id| self.reserved.contains(id), &|root, key| {
            self.members.get(&(root.clone(), key.clone())).cloned()
        })?;
        for n in &expanded.nodes {
            self.reserved.insert(n.id.clone());
            if let Some(m) = &n.member {
                self.members.insert((m.instance.clone(), m.node.clone()), n.id.clone());
            }
        }
        Ok(expanded)
    }
}

fn replace_instances(world: &mut World, update: &mut PrefabUpdate<'_>) -> Result<(Vec<NodeId>, Vec<String>), String> {
    // Only the topmost affected instances need capturing. A rebuilt subtree includes prefab instances
    // attached inside it, as well as ordinary children. Leave all other objects and handles untouched.
    let mut objects = Vec::new();
    let mut stack: Vec<_> = world.scene.roots().into_iter().rev().collect();
    while let Some(oid) = stack.pop() {
        if world.node_id_of(oid).is_some_and(|id| update.affects(id) && world.prefab_instance(id).is_some()) {
            objects.push(oid);
        } else {
            stack.extend(world.scene[oid].child_ids().iter().rev().copied());
        }
    }
    if objects.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut captured = capture_subtrees(world, &objects);
    captured.kind = FileKind::Prefab; // subtree patch, not a level/environment change
    let cut: HashSet<_> = objects.iter().filter_map(|&oid| world.node_id_of(oid)).collect();
    for node in &mut captured.nodes {
        if cut.contains(&node.id) {
            node.parent = None;
        }
    }
    let outside = strays(world, &captured);
    if !outside.is_empty() {
        return Err(outside.join("; "));
    }
    let rebuilt = update.reexpand(&captured, "").map_err(|e| e.to_string())?;
    if !rebuilt.warnings.is_empty() {
        return Err(rebuilt.warnings.join("; "));
    }
    let done = instantiate_replacing_in_place(&rebuilt.file, world).map_err(|e| format!("prefab replacement: {e}"))?;
    Ok((done.roots, done.warnings))
}

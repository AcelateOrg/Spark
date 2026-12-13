//! A scene (or prefab) file open in the editor.
//!
//! The document is a headless [`World`]: no scripts run and nothing is simulated. Every edit is a [`Command`] applied
//! through one [`History`], so undo / redo, the hierarchy, the inspector, the gizmos and (while the game runs) the
//! live link all go through the same path, the one an agent uses over MCP. Saving captures the world and writes the
//! canonical text (`spark-scene`): the file on disk is always what the engine itself would write.
//!
//! No egui here: everything in this module is tested without a window.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine::doc::{Environment, FileKind, FileNode, PrefabInstance, SceneFile, capture, instantiate};
use engine::file_tx::{self, Revision};
use engine::{
    Applied, CameraNode, Color, Command, ComponentState, History, Light, MeshDoc, MeshSource, MeshState, NodeDoc, NodeId, ObjectId, Quat,
    SceneDoc, Vec3, World,
};
use spark_reflect::Value;
use spark_scene::{FsLoader, PrefabSource, ReloadReport, collapse, expand_named, load_scene, reload_prefabs_with, to_string};

mod overrides;

/// Something the editor can create from its menus.
#[derive(Clone, Debug, PartialEq)]
pub enum NewNode {
    /// A group / pivot: only a transform.
    Empty,
    /// A generated shape.
    Mesh(MeshSource),
    PointLight,
    SpotLight,
    Camera,
}

impl NewNode {
    pub fn cube() -> Self {
        NewNode::Mesh(MeshSource::Cube { size: 1.0 })
    }

    pub fn sphere() -> Self {
        NewNode::Mesh(MeshSource::Sphere { radius: 0.5, segments: 24 })
    }

    pub fn cylinder() -> Self {
        NewNode::Mesh(MeshSource::Cylinder { radius: 0.5, height: 1.0, segments: 24 })
    }

    pub fn plane() -> Self {
        NewNode::Mesh(MeshSource::Plane { width: 10.0, depth: 10.0, tile: None, cell: None, surface: false })
    }

    pub fn quad() -> Self {
        NewNode::Mesh(MeshSource::Quad { width: 1.0, height: 1.0, tile: None, cell: None, surface: false })
    }

    /// The name a new node of this kind gets (made unique in the scene: `Cube`, `Cube 2`, ...). Names are data of
    /// the scene, not interface text, so they are not translated.
    pub fn base_name(&self) -> &'static str {
        match self {
            NewNode::Empty => "Empty",
            NewNode::Mesh(MeshSource::Cube { .. }) => "Cube",
            NewNode::Mesh(MeshSource::Box { .. }) => "Box",
            NewNode::Mesh(MeshSource::Sphere { .. }) => "Sphere",
            NewNode::Mesh(MeshSource::Cylinder { .. }) => "Cylinder",
            NewNode::Mesh(MeshSource::Plane { .. }) => "Plane",
            NewNode::Mesh(MeshSource::Quad { .. }) => "Quad",
            NewNode::Mesh(_) => "Mesh",
            NewNode::PointLight => "Point Light",
            NewNode::SpotLight => "Spot Light",
            NewNode::Camera => "Camera",
        }
    }

    /// How far above the ground point a new node of this kind is put, so that shapes rest on the ground and lights
    /// and cameras start at a useful height.
    pub fn lift(&self) -> f32 {
        match self {
            NewNode::Empty => 0.0,
            NewNode::Mesh(MeshSource::Cube { size }) => size * 0.5,
            NewNode::Mesh(MeshSource::Box { size, .. }) => size.y * 0.5,
            NewNode::Mesh(MeshSource::Sphere { radius, .. }) => *radius,
            NewNode::Mesh(MeshSource::Cylinder { height, .. }) => height * 0.5,
            NewNode::Mesh(MeshSource::Quad { height, .. }) => height * 0.5,
            NewNode::Mesh(_) => 0.0,
            NewNode::PointLight | NewNode::SpotLight => 3.0,
            NewNode::Camera => 1.5,
        }
    }

    fn node(&self, name: &str, position: Vec3) -> NodeDoc {
        let mut n = NodeDoc::named(name);
        n.transform.position = position;
        match self {
            NewNode::Empty => {}
            NewNode::Mesh(source) => n.mesh = Some(MeshState { mesh: MeshDoc::from_source(source.clone()), lod: Vec::new() }),
            NewNode::PointLight => n.light = Some(Light::point(Color::WHITE, 1.0, 10.0)),
            NewNode::SpotLight => {
                n.light = Some(Light::spot(Color::WHITE, 1.0, 10.0, 45f32.to_radians(), 0.3));
                // Spot lights shine along -Z: a new one points at the ground.
                n.transform.rotation = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
            }
            NewNode::Camera => n.camera = Some(CameraNode::default()),
        }
        n
    }
}

/// What a node is, for its icon in the hierarchy (the first that applies).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Camera,
    Light,
    /// The root of a prefab instance.
    Prefab,
    Mesh,
    Empty,
}

/// How a node relates to a prefab instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefabRole {
    /// The root of an instance of this prefab file.
    Root(String),
    /// A node that came from the prefab of this instance (root id).
    Member(NodeId),
}

/// What [`SceneDocument::disk_change`] decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskChange {
    Nothing,
    /// Read the file again (the document has no edits).
    Reload,
    /// Its own file changed under edits: the user chooses.
    Conflict,
}

/// The history step of a prefab made from a node: it owns the prefab file as well as the world state.
///
/// Nothing in [`Command`] can describe "a file was written and the world now treats this node as an instance", so the
/// step records a no-op command and keeps the two worlds around it. Undo deletes the file and rebuilds the state
/// before the instance existed; redo writes the same bytes and rebuilds the state after it. Node ids survive the
/// rebuild, which is what history entries address.
#[derive(Clone, Debug)]
struct PrefabStep {
    label: String,
    /// Absolute path of the prefab file.
    path: PathBuf,
    /// The bytes written by "make prefab" (redo writes exactly these again).
    text: String,
    before: SceneFile,
    after: SceneFile,
    root: NodeId,
    instance: PrefabInstance,
}

/// A run of single-node creations can extend the same index. Any other edit, even an
/// undo restoring an earlier history state, must allow the first vacant suffix again.
#[derive(Default)]
struct CreationNames {
    revision: Option<(u64, u64)>,
    taken: HashSet<String>,
    /// All suffixes from 2 up to (but not including) the cursor are occupied.
    suffix: HashMap<String, u64>,
}

impl CreationNames {
    fn available(&mut self, base: &str) -> String {
        let CreationNames { taken, suffix, .. } = self;
        if base.is_empty() || !taken.contains(base) {
            return base.to_owned();
        }
        // "Crate 2" duplicated again continues the same series ("Crate 3"), not "Crate 2 2".
        let stem = match base.rsplit_once(' ') {
            Some((stem, n)) if !stem.is_empty() && n.parse::<u32>().is_ok() => stem,
            _ => base,
        };
        let cursor = suffix.entry(stem.to_owned()).or_insert(2);
        loop {
            let candidate = format!("{stem} {cursor}");
            if !taken.contains(&candidate) {
                return candidate; // A query or a failed spawn must not reserve the name.
            }
            *cursor += 1;
        }
    }
}

/// An open `.scene` / `.prefab`.
pub struct SceneDocument {
    path: PathBuf,
    /// The game folder: asset and prefab paths are relative to it.
    root: PathBuf,
    kind: FileKind,
    /// `name` of the header and the leading comment block of the file, kept for the next save.
    name: String,
    comment: Vec<String>,
    /// The scene being edited. Read it freely; change it only through the methods of the document.
    pub world: World,
    history: History,
    /// State of a complete, uninterrupted assistant edit in this document, never a count of arbitrary undos.
    assistant_step: Option<u64>,
    /// [`History::state_id`] of what is on disk.
    saved_state: u64,
    /// The revision this edit was based on (`None` = there was no file).
    disk: Option<Revision>,
    /// The file changed on disk and the user has not decided yet which version to keep.
    pub conflict: bool,
    /// Members of prefab instances -> their root, for the revision it was built at ([`SceneDocument::prefab_role`]).
    member_of: std::cell::RefCell<(Option<u64>, HashMap<NodeId, NodeId>)>,
    creation_names: CreationNames,
    selection: Vec<NodeId>,
    /// Baselines for hot reload, including instances only in history. A matching id does not imply membership.
    instances: HashMap<NodeId, PrefabInstance>,
    /// Prefab versions used to build the current world, retained until reload.
    prefab_loader: FsLoader,
    override_cache: Option<overrides::Cache>,
    /// File-owning "make prefab" steps by the [`History::state_id`] after the step.
    prefab_steps: HashMap<u64, PrefabStep>,
    /// The state a file-owning step starts from -> the state it produces, so redo can find it before the history moves.
    prefab_pre: HashMap<u64, u64>,
    revision: u64,
    /// What the last load or save reported (prefab changes a file cannot hold, renamed ids).
    pub warnings: Vec<String>,
    /// The commands applied to the world since the last [`SceneDocument::take_applied`], in order (an undo is its
    /// inverse command): what a running game needs to follow the editor.
    applied: Vec<Command>,
}

fn game_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

impl SceneDocument {
    fn empty(root: &Path, path: &Path, kind: FileKind) -> Self {
        let mut world = World::new();
        world.assets.root = root.to_path_buf();
        world.assets.confine = true;
        // A scene view outlives the document, even across a reload of the same path.
        world.assets.isolate_renderer_cache();
        world.randomize_node_ids();
        Self {
            path: path.to_path_buf(),
            root: root.to_path_buf(),
            kind,
            name: String::new(),
            comment: Vec::new(),
            world,
            history: History::default(),
            assistant_step: None,
            saved_state: 0,
            disk: None,
            conflict: false,
            member_of: Default::default(),
            creation_names: Default::default(),
            selection: Vec::new(),
            instances: HashMap::new(),
            prefab_loader: FsLoader::new(root, true),
            override_cache: None,
            prefab_steps: HashMap::new(),
            prefab_pre: HashMap::new(),
            revision: 0,
            warnings: Vec::new(),
            applied: Vec::new(),
        }
    }

    /// A new, empty scene that will be saved to `path` (nothing is written yet: the document starts unsaved).
    pub fn new_scene(root: &Path, path: &Path) -> Self {
        let mut doc = Self::empty(root, path, kind_of(path));
        // A prefab has exactly one root node; without it the file could not even be opened again.
        if doc.kind == FileKind::Prefab {
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Prefab".into());
            let root = doc.world.spawn_empty();
            doc.world.scene[root].name = name;
            doc.world.node_id(root);
        }
        // A state no history returns to: the file does not exist yet.
        doc.saved_state = u64::MAX;
        doc
    }

    /// Opens a `.scene` or `.prefab` of the game in `root`.
    pub fn open(root: &Path, path: &Path) -> Result<Self, String> {
        let bytes = file_tx::read_optional(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .ok_or_else(|| format!("{}: file does not exist", path.display()))?;
        let text = std::str::from_utf8(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut doc = Self::from_text(root, path, text)?;
        doc.disk = Some(Revision::of(&bytes));
        Ok(doc)
    }

    /// The file is not what this document last read or wrote (another program, an agent, git).
    #[cfg(test)]
    pub fn changed_on_disk(&self) -> bool {
        file_tx::read_revision(&self.path).map_or(true, |now| now != self.disk)
    }

    pub fn disk_revision(&self) -> Option<Revision> {
        self.disk
    }

    /// Reads the file again, dropping the edits. On an error the document stays as it is.
    pub fn reload(&mut self) -> Result<(), String> {
        let mut fresh = Self::open(&self.root, &self.path)?;
        fresh.revision = self.revision + 1;
        fresh.selection = self.selection.iter().filter(|id| fresh.world.find_node(id).is_some()).cloned().collect();
        *self = fresh;
        Ok(())
    }

    /// The edits win: the next save replaces exactly what is on disk now, even if it is not UTF-8.
    pub fn keep_mine(&mut self) -> Result<(), String> {
        self.disk = file_tx::read_revision(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.conflict = false;
        Ok(())
    }

    /// Recover the unsaved world without authorizing an overwrite of someone else's saved revision.
    pub fn restore_draft(&mut self, text: &str, base: Option<Revision>) -> Result<(), String> {
        let mut doc = Self::from_text(&self.root, &self.path, text)?;
        doc.disk = base;
        doc.conflict = base != self.disk;
        doc.saved_state = u64::MAX;
        doc.revision = self.revision + 1;
        *self = doc;
        Ok(())
    }

    /// The file was renamed or moved (with its folder).
    pub fn set_path(&mut self, path: &Path) {
        self.path = path.to_path_buf();
    }

    /// [`SceneDocument::open`] for text already in memory (also used to restore an autosave).
    pub fn from_text(root: &Path, path: &Path, text: &str) -> Result<Self, String> {
        let loaded = spark_scene::parse(text).map_err(|e| format!("{}: {e}", game_path(root, path)))?;
        let file = loaded.file;
        let mut doc = Self::empty(root, path, file.kind);
        doc.name = file.name.clone();
        doc.comment = file.comment.clone();
        let mut loader = FsLoader::new(root, true);
        match file.kind {
            FileKind::Scene => {
                let done = load_scene(&mut doc.world, &file, &mut loader, true).map_err(|e| format!("{}: {e}", game_path(root, path)))?;
                doc.warnings = done.warnings;
            }
            FileKind::Prefab => {
                let path = game_path(root, path);
                let expanded = expand_named(&file, &path, &mut loader, &|_| false).map_err(|e| e.to_string())?;
                let done = instantiate(&expanded, &mut doc.world).map_err(|e| format!("{path}: {e}"))?;
                doc.warnings = done.warnings;
            }
        }
        doc.prefab_loader = loader;
        if loaded.version != spark_scene::FORMAT_VERSION {
            doc.warnings.push(format!(
                "the file is in format version {} and was read as version {}; saving writes the current format",
                loaded.version,
                spark_scene::FORMAT_VERSION
            ));
        }
        doc.remember_instances();
        doc.history = History::default();
        doc.saved_state = doc.history.state_id();
        Ok(doc)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    #[allow(dead_code)] // document API (tests, upcoming panels)
    pub fn kind(&self) -> FileKind {
        self.kind
    }

    /// Whether this document owns the scene environment (`[environment]`). A prefab has none: the environment belongs
    /// to the scene that places it, so sun / ambient / fog edits on a prefab cannot be represented in its file.
    pub fn edits_environment(&self) -> bool {
        self.kind == FileKind::Scene
    }

    /// The file's path inside the game folder, with forward slashes (`levels/arena.scene`).
    pub fn game_path(&self) -> String {
        game_path(&self.root, &self.path)
    }

    /// File name for a tab title.
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Only an external change to the open file can reopen it. Prefab and render dependencies reload in place.
    pub fn disk_change(&self, changes: &HashSet<PathBuf>) -> DiskChange {
        if !changes.contains(&self.path) {
            return DiskChange::Nothing;
        }
        match file_tx::read_revision(&self.path) {
            Ok(revision) if revision == self.disk => DiskChange::Nothing,
            _ if self.is_dirty() => DiskChange::Conflict,
            Ok(None) => DiskChange::Nothing, // a removed document stays open and can be saved again
            _ => DiskChange::Reload,
        }
    }

    pub fn refresh_render_assets(&mut self, changes: &HashSet<PathBuf>) -> Vec<String> {
        let (meshes, errors) = self.world.assets.refresh_document_files(changes);
        if !meshes.is_empty() {
            let affected: Vec<_> =
                self.world.scene.iter().filter_map(|(id, o)| o.mesh.filter(|m| meshes.contains(m)).map(|m| (id, m))).collect();
            for (id, mesh) in affected {
                self.world.set_mesh(id, mesh);
            }
        }
        errors
    }

    /// Reloads every changed nested dependency in one transaction, including instances currently only in history.
    pub fn reload_prefab_dependencies(&mut self, changes: &HashSet<PathBuf>) -> ReloadReport {
        for path in changes {
            if let Ok(rel) = path.strip_prefix(&self.root) {
                self.prefab_loader.invalidate(&rel.to_string_lossy());
            }
        }
        if self.instances.is_empty() {
            return ReloadReport::default();
        }
        let mut reserved = HashSet::new();
        for step in self.history.undo_steps().iter().chain(self.history.redo_steps()) {
            spawned_ids(&step.forward, &mut reserved);
            spawned_ids(&step.inverse, &mut reserved);
        }
        // Dead registrations with no way back into the document must not block a reload.
        let retained = self
            .instances
            .iter()
            .filter(|(id, _)| self.world.find_node(id).is_some() || reserved.contains(*id))
            .map(|(id, instance)| (id.clone(), instance.clone()))
            .collect();
        let mut rebased = None;
        let name = self.game_path();
        let report = reload_prefabs_with(&mut self.world, &mut self.prefab_loader, &retained, reserved, |world, update| {
            rebased = Some(super::prefab_history::rebase(world, &self.history, &retained, update, &name)?);
            Ok(())
        });
        if !report.files.is_empty()
            && let Some((history, registrations)) = rebased
        {
            self.history = history;
            self.instances.extend(registrations);
            self.remember_instances();
            self.after_change();
        }
        report
    }

    /// The document differs from the file on disk.
    pub fn is_dirty(&self) -> bool {
        self.history.state_id() != self.saved_state
    }

    /// Changes whenever the world was edited (panels cache by it).
    #[allow(dead_code)] // document API (tests, upcoming panels)
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[allow(dead_code)] // document API (tests, upcoming panels)
    pub fn history(&self) -> &History {
        &self.history
    }

    // ------------------------------------------------------------------ saving

    /// The text of the file for the current state, and what cannot be represented in it (warnings).
    pub fn file_text(&mut self) -> Result<(String, Vec<String>), String> {
        let mut captured = capture(&mut self.world);
        captured.kind = self.kind;
        captured.name = self.name.clone();
        captured.comment = self.comment.clone();
        if self.kind == FileKind::Prefab {
            captured.environment = Environment::default();
            let roots = captured.nodes.iter().filter(|n| n.parent.is_none()).count();
            if roots != 1 {
                return Err(format!(
                    "a prefab has exactly one root node, this one has {roots}: put everything under one node (drag the others onto it)"
                ));
            }
        }
        let collapsed = collapse(&captured, &mut self.prefab_loader.previous()).map_err(|e| e.to_string())?;
        let text = to_string(&collapsed.file).map_err(|e| e.to_string())?;
        Ok((text, collapsed.warnings))
    }

    /// Writes the file (through a temporary file and a rename: a crash leaves the old file or the new one).
    pub fn save(&mut self) -> Result<(), String> {
        let (text, warnings) = self.file_text()?;
        let revision = match file_tx::save(&self.path, self.disk, text.as_bytes()) {
            Ok(revision) => revision,
            Err(e) => {
                self.conflict |= e.needs_review();
                return Err(e.to_string());
            }
        };
        self.disk = Some(revision);
        self.conflict = false;
        self.warnings = warnings;
        // A later assistant command must not merge across this saved state.
        self.end_group();
        self.history.seal();
        self.saved_state = self.history.state_id();
        Ok(())
    }

    /// Saves to a new name without clobbering a file that already exists; the document continues as that file.
    #[allow(dead_code)] // document API (tests, upcoming panels)
    pub fn save_as(&mut self, path: &Path) -> Result<(), String> {
        if path == self.path {
            return self.save();
        }
        let (old_path, old_kind, old_disk, old_conflict) = (self.path.clone(), self.kind, self.disk.take(), self.conflict);
        self.path = path.to_path_buf();
        self.kind = kind_of(path);
        let result = self.save();
        if result.is_err() {
            self.path = old_path;
            self.kind = old_kind;
            self.disk = old_disk;
            self.conflict = old_conflict;
        }
        result
    }

    // ------------------------------------------------------------------ commands

    fn remember_instances(&mut self) {
        for (root, inst) in self.world.prefab_instances() {
            self.instances.insert(root.clone(), inst.clone());
        }
    }

    /// After the world changed: the selection loses what is gone. Registration is part of the edit itself.
    fn after_change(&mut self) {
        self.override_cache = None;
        self.revision += 1;
        let world = &self.world;
        self.selection.retain(|id| world.find_node(id).is_some());
        // What no undo or redo can bring back is forgotten (a long session of placing and deleting prefabs).
        if self.instances.len() > 64 + 2 * self.world.prefab_instances().len() {
            let mut reachable = HashSet::new();
            for step in self.history.undo_steps().iter().chain(self.history.redo_steps()) {
                spawned_ids(&step.forward, &mut reachable);
                spawned_ids(&step.inverse, &mut reachable);
            }
            let world = &self.world;
            self.instances.retain(|root, _| world.find_node(root).is_some() || reachable.contains(root));
        }
    }

    fn run(&mut self, cmd: Command) -> Result<Vec<NodeId>, String> {
        let state = self.history.state_id();
        let applied = self.history.apply(&mut self.world, cmd.clone()).map_err(|e| e.to_string())?;
        // Recording a command clears the redo stack: a prefab step that was undone and is now unreachable forgets its
        // file state too (its file was already deleted by the undo).
        if let Some(post) = self.prefab_pre.remove(&state) {
            self.prefab_steps.remove(&post);
        }
        self.applied.push(applied.resolved.clone().unwrap_or(cmd));
        self.after_change();
        Ok(applied.changed)
    }

    /// Applies one edit as its own undo step. Returns the nodes that changed (created ones first for a spawn).
    pub fn apply(&mut self, cmd: Command) -> Result<Vec<NodeId>, String> {
        self.end_group();
        self.apply_discrete(cmd)
    }

    fn apply_discrete(&mut self, cmd: Command) -> Result<Vec<NodeId>, String> {
        self.history.seal();
        let changed = self.run(cmd);
        self.history.seal();
        changed
    }

    /// Applies one step of a continuous edit (a gizmo drag, a value being dragged or typed): steps that set the same
    /// properties of the same nodes are one undo step until [`SceneDocument::end_interaction`].
    pub fn apply_continuous(&mut self, cmd: Command) -> Result<Vec<NodeId>, String> {
        self.end_group();
        self.run(cmd)
    }

    /// Group consecutive assistant commands, never a user's edit between tool calls. After an interruption,
    /// Ctrl+Z still undoes each contiguous group but "Undo turn" cannot safely undo the whole answer.
    pub fn apply_assistant(&mut self, cmd: Command, label: &str, first: bool) -> Result<Vec<NodeId>, String> {
        let start = first || !self.history.in_group();
        let uninterrupted = first || (!start && self.assistant_step == Some(self.history.state_id()));
        if start {
            self.history.begin_group(label);
        }
        let result = self.apply_discrete(cmd);
        if result.is_ok() {
            self.assistant_step = uninterrupted.then_some(self.history.state_id());
        } else if start {
            self.end_group();
        }
        result
    }

    pub fn end_group(&mut self) {
        self.history.end_group();
    }

    pub fn can_undo_assistant(&self) -> bool {
        !self.history.in_group() && self.assistant_step == Some(self.history.state_id())
    }

    /// The mouse was released / the field lost focus: the next edit is a new undo step.
    pub fn end_interaction(&mut self) {
        self.history.seal();
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Label of the step undo would revert (also for a file-owning prefab step, whose command has no useful label).
    pub fn undo_label(&self) -> Option<String> {
        self.prefab_steps.get(&self.history.state_id()).map(|s| s.label.clone()).or_else(|| self.history.undo_label().map(str::to_string))
    }

    /// Label of the step redo would re-apply.
    pub fn redo_label(&self) -> Option<String> {
        self.prefab_pre
            .get(&self.history.state_id())
            .and_then(|post| self.prefab_steps.get(post))
            .map(|s| s.label.clone())
            .or_else(|| self.history.redo_label().map(str::to_string))
    }

    /// Reverts the last step. `Ok(Some(label))` names what was undone; `Ok(None)` = nothing to undo.
    pub fn undo(&mut self) -> Result<Option<String>, String> {
        // Capture the entire group's inverse for live sync even if Ctrl+Z arrived before the agent went idle.
        self.end_group();
        let Some(step) = self.history.undo_steps().last() else { return Ok(None) };
        let prefab = self.prefab_steps.get(&self.history.state_id()).cloned();
        let label = prefab.as_ref().map_or_else(|| step.label.clone(), |s| s.label.clone());
        let inverse = step.inverse.clone();
        if let Some(step) = &prefab {
            self.undo_prefab(step)?;
        }
        self.history.undo(&mut self.world).map_err(|e| e.to_string())?;
        self.applied.push(inverse);
        self.after_change();
        Ok(Some(label))
    }

    pub fn redo(&mut self) -> Result<Option<String>, String> {
        self.end_group();
        let Some(step) = self.history.redo_steps().last() else { return Ok(None) };
        let prefab = self.prefab_pre.get(&self.history.state_id()).and_then(|post| self.prefab_steps.get(post)).cloned();
        let label = prefab.as_ref().map_or_else(|| step.label.clone(), |s| s.label.clone());
        let forward = step.forward.clone();
        if let Some(step) = &prefab {
            self.redo_prefab(step)?;
        }
        self.history.redo(&mut self.world).map_err(|e| e.to_string())?;
        self.applied.push(forward);
        self.after_change();
        Ok(Some(label))
    }

    /// The commands applied since the last call (see the `applied` field). The list does not grow without limit: with nobody
    /// listening only the most recent ones are kept.
    pub fn take_applied(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.applied)
    }

    /// Forgets the applied commands (no game is running).
    pub fn drop_applied(&mut self) {
        self.applied.clear();
    }

    // ------------------------------------------------------------------ selection

    pub fn selection(&self) -> &[NodeId] {
        &self.selection
    }

    /// The node the inspector shows and the gizmo sits on: the one selected last.
    pub fn primary(&self) -> Option<&NodeId> {
        self.selection.last()
    }

    pub fn is_selected(&self, id: &NodeId) -> bool {
        self.selection.contains(id)
    }

    /// Selects only this node.
    pub fn select(&mut self, id: NodeId) {
        self.selection = if self.world.find_node(&id).is_some() { vec![id] } else { Vec::new() };
    }

    /// Ctrl+click: adds the node to the selection, or removes it.
    pub fn toggle(&mut self, id: NodeId) {
        if let Some(i) = self.selection.iter().position(|s| *s == id) {
            self.selection.remove(i);
        } else if self.world.find_node(&id).is_some() {
            self.selection.push(id);
        }
    }

    /// Shift+click: everything between the primary node and `to` in `order` (the rows as the hierarchy shows them).
    pub fn select_range(&mut self, order: &[NodeId], to: &NodeId) {
        let from = self.primary().and_then(|p| order.iter().position(|o| o == p));
        let (Some(a), Some(b)) = (from, order.iter().position(|o| o == to)) else {
            return self.select(to.clone());
        };
        let (lo, hi) = (a.min(b), a.max(b));
        let mut ids: Vec<NodeId> = order[lo..=hi].to_vec();
        // The clicked node becomes the primary one.
        ids.retain(|i| i != to);
        ids.push(to.clone());
        self.selection = ids;
    }

    #[allow(dead_code)] // document API (tests, upcoming panels)
    pub fn set_selection(&mut self, ids: Vec<NodeId>) {
        let world = &self.world;
        let mut seen = HashSet::new();
        self.selection = ids.into_iter().filter(|i| world.find_node(i).is_some() && seen.insert(i.clone())).collect();
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// The selected nodes without the ones that have a selected ancestor (what delete, duplicate and the gizmos act on).
    pub fn selected_roots(&self) -> Vec<NodeId> {
        self.top_level(&self.selection)
    }

    fn top_level(&self, ids: &[NodeId]) -> Vec<NodeId> {
        let set: HashSet<ObjectId> = ids.iter().filter_map(|i| self.world.find_node(i)).collect();
        ids.iter()
            .filter(|id| {
                let Some(mut cur) = self.world.find_node(id).and_then(|o| self.world.scene[o].parent()) else {
                    return self.world.find_node(id).is_some();
                };
                loop {
                    if set.contains(&cur) {
                        return false;
                    }
                    match self.world.scene[cur].parent() {
                        Some(p) => cur = p,
                        None => return true,
                    }
                }
            })
            .cloned()
            .collect()
    }

    // ------------------------------------------------------------------ queries

    pub fn object(&self, id: &NodeId) -> Option<ObjectId> {
        self.world.find_node(id)
    }

    pub fn id_of(&self, oid: ObjectId) -> Option<NodeId> {
        self.world.node_id_of(oid).cloned()
    }

    /// The root nodes in document order.
    pub fn roots(&self) -> Vec<NodeId> {
        self.world.scene.roots().into_iter().filter_map(|o| self.id_of(o)).collect()
    }

    pub fn children(&self, id: &NodeId) -> Vec<NodeId> {
        let Some(o) = self.object(id) else { return Vec::new() };
        self.world.scene[o].child_ids().iter().filter_map(|c| self.id_of(*c)).collect()
    }

    pub fn parent(&self, id: &NodeId) -> Option<NodeId> {
        self.object(id).and_then(|o| self.world.scene[o].parent()).and_then(|p| self.id_of(p))
    }

    /// The name of a node (empty for an unnamed one).
    pub fn name(&self, id: &NodeId) -> String {
        self.object(id).map(|o| self.world.scene[o].name.clone()).unwrap_or_default()
    }

    pub fn node_count(&self) -> usize {
        self.world.scene.len()
    }

    pub fn node_kind(&self, id: &NodeId) -> NodeKind {
        let Some(o) = self.object(id).map(|o| &self.world.scene[o]) else { return NodeKind::Empty };
        if o.camera().is_some() {
            NodeKind::Camera
        } else if o.light.is_some() {
            NodeKind::Light
        } else if self.world.prefab_instance(id).is_some() {
            NodeKind::Prefab
        } else if o.mesh.is_some() {
            NodeKind::Mesh
        } else {
            NodeKind::Empty
        }
    }

    /// Whether the node is the root of a prefab instance or one of the nodes that came from the prefab.
    pub fn prefab_role(&self, id: &NodeId) -> Option<PrefabRole> {
        if let Some(inst) = self.world.prefab_instance(id) {
            return Some(PrefabRole::Root(inst.path.clone()));
        }
        // Member -> instance root, built once per revision (panels ask for every row).
        let mut cache = self.member_of.borrow_mut();
        if cache.0 != Some(self.revision) {
            let mut map = HashMap::new();
            for (root, inst) in self.world.prefab_instances() {
                for (_, world_id) in &inst.members {
                    map.entry(world_id.clone()).or_insert_with(|| root.clone());
                }
            }
            *cache = (Some(self.revision), map);
        }
        cache.1.get(id).map(|root| PrefabRole::Member(root.clone()))
    }

    /// A name no node of the scene has yet: `base`, else `base 2`, `base 3`, ...
    fn unique_name(&mut self, base: &str) -> String {
        let names = &mut self.creation_names;
        let revision = (self.revision, self.world.scene.revision());
        if names.revision != Some(revision) {
            names.taken = self.world.scene.iter().map(|(_, o)| o.name.clone()).collect();
            names.suffix.clear();
            names.revision = Some(revision);
        }
        names.available(base)
    }

    // ------------------------------------------------------------------ node operations

    /// Creates a node under `parent` (`None` = a root) at a position in the parent's space and selects it.
    pub fn create(&mut self, what: &NewNode, parent: Option<&NodeId>, position: Vec3) -> Result<NodeId, String> {
        let name = self.unique_name(what.base_name());
        let id = self.spawn(what.node(&name, position), parent, None)?;
        // Only this path adds exactly one known name. Subtree spawns and other edits invalidate by revision.
        let names = &mut self.creation_names;
        names.taken.insert(name);
        names.revision = Some((self.revision, self.world.scene.revision()));
        Ok(id)
    }

    /// Spawns a prepared subtree as one undo step and selects its root.
    pub fn spawn(&mut self, node: NodeDoc, parent: Option<&NodeId>, index: Option<usize>) -> Result<NodeId, String> {
        let changed = self.apply(Command::Spawn { subtree: SceneDoc::new(node), parent: parent.cloned(), index })?;
        let id = changed.into_iter().next().ok_or("the spawn created nothing")?;
        self.selection = vec![id.clone()];
        Ok(id)
    }

    fn member_error(&self, id: &NodeId, what: &str) -> Option<String> {
        match self.prefab_role(id) {
            Some(PrefabRole::Member(root)) => Some(format!(
                "'{}' is part of the prefab instance '{}': a scene file cannot {what} a prefab's node (prefab format v1). \
                 Change its properties instead, or edit the prefab file",
                self.display_name(id),
                self.display_name(&root)
            )),
            _ => None,
        }
    }

    /// The name for messages: the node's name, or its id when it has none.
    /// A free game path for a prefab made from `id`: `prefabs/<name>.prefab`, numbered when that exists.
    pub fn suggest_prefab_path(&self, id: &NodeId) -> String {
        let name = self.display_name(id);
        let stem: String =
            name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c.to_ascii_lowercase() } else { '_' }).collect();
        (1..)
            .map(|n| if n == 1 { format!("prefabs/{stem}.prefab") } else { format!("prefabs/{stem}_{n}.prefab") })
            .find(|p| !self.root.join(p).exists())
            .unwrap_or_default()
    }

    pub fn display_name(&self, id: &NodeId) -> String {
        let name = self.name(id);
        if name.is_empty() { id.to_string() } else { name }
    }

    /// Deletes nodes (with their children) as one undo step. Returns how many subtrees were deleted.
    pub fn delete(&mut self, ids: &[NodeId]) -> Result<usize, String> {
        let tops = self.top_level(ids);
        if tops.is_empty() {
            return Ok(0);
        }
        if let Some(e) = tops.iter().find_map(|id| self.member_error(id, "remove")) {
            return Err(e);
        }
        let cmds: Vec<Command> = tops.iter().map(|n| Command::Delete { node: n.clone() }).collect();
        self.apply(Command::Batch(cmds))?;
        Ok(tops.len())
    }

    pub fn delete_selected(&mut self) -> Result<usize, String> {
        let ids = self.selection.clone();
        self.delete(&ids)
    }

    /// Copies of the nodes (with their children) right after the originals, as one undo step; the copies become the
    /// selection. A copy of a prefab instance is an instance of the same prefab.
    pub fn duplicate(&mut self, ids: &[NodeId]) -> Result<Vec<NodeId>, String> {
        let tops = self.top_level(ids);
        if tops.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(e) = tops.iter().find_map(|id| self.member_error(id, "copy")) {
            return Err(e);
        }
        let mut cmds = Vec::new();
        let mut roots = Vec::new();
        let mut reserved = HashSet::new();
        let mut names = CreationNames { taken: self.world.scene.iter().map(|(_, o)| o.name.clone()).collect(), ..Default::default() };
        // Where every original sits among its siblings, before anything is inserted.
        let place = |doc: &Self, id: &NodeId| -> (Option<NodeId>, Option<usize>) {
            let parent = doc.parent(id);
            let siblings = match &parent {
                Some(p) => doc.children(p),
                None => doc.roots(),
            };
            let index = siblings.iter().position(|s| s == id);
            (parent, index)
        };
        let places: Vec<(Option<NodeId>, Option<usize>)> = tops.iter().map(|id| place(self, id)).collect();
        for (n, id) in tops.iter().enumerate() {
            let oid = self.object(id).ok_or_else(|| format!("no node '{id}'"))?;
            let mut copy = self.world.capture(oid);
            let mut map = HashMap::new();
            remap_copy(&mut copy, &mut self.world, &mut reserved, &mut map);
            roots.push(map[id].clone());
            copy.name = names.available(&copy.name);
            names.taken.insert(copy.name.clone());
            // Right after the original. A copy inserted earlier in front of it (same parent, smaller index) moved the
            // original one place down.
            let (parent, at) = places[n].clone();
            let shift = places[..n].iter().filter(|(p, i)| *p == parent && *i < at).count();
            let index = at.map(|i| i + 1 + shift);
            cmds.push(Command::Spawn { subtree: SceneDoc::new(copy), parent, index });
            if let Some(inst) = self.world.prefab_instance(id) {
                let members = inst.members.iter().filter_map(|(p, w)| map.get(w).map(|n| (p.clone(), n.clone()))).collect();
                let replaced_components =
                    inst.replaced_components.iter().filter_map(|(id, names)| map.get(id).map(|new| (new.clone(), names.clone()))).collect();
                let copy = PrefabInstance { path: inst.path.clone(), members, replaced_components };
                cmds.push(Command::Restore { node: map[id].clone(), state: ComponentState::Prefab(Some(copy)) });
            }
        }
        self.apply(Command::Batch(cmds))?;
        self.remember_instances();
        self.selection = roots.clone();
        Ok(roots)
    }

    pub fn duplicate_selected(&mut self) -> Result<Vec<NodeId>, String> {
        let ids = self.selection.clone();
        self.duplicate(&ids)
    }

    pub fn rename(&mut self, id: &NodeId, name: &str) -> Result<(), String> {
        if self.name(id) == name {
            return Ok(());
        }
        self.apply(Command::SetProperty { node: id.clone(), path: "name".into(), value: Value::Str(name.to_string()) }).map(|_| ())
    }

    /// Moves nodes under `parent` (`None` = to the root) at `index` among its children, as one undo step. The nodes
    /// keep their place in the world (their local transforms are recomputed), like dragging in any scene editor.
    pub fn reparent(&mut self, ids: &[NodeId], parent: Option<&NodeId>, index: Option<usize>) -> Result<(), String> {
        let tops = self.top_level(ids);
        if let Some(e) = tops.iter().find_map(|id| self.member_error(id, "move")) {
            return Err(e);
        }
        // (Attaching to a node of a prefab instance is fine: a scene writes it as `parent = "door1/leaf"`.)
        if parent.is_some_and(|p| tops.contains(p)) {
            return Err("a node cannot become its own child".into());
        }
        let parent_matrix = match parent {
            Some(p) => {
                let oid = self.object(p).ok_or_else(|| format!("no node '{p}'"))?;
                self.world.scene.world_matrix(oid)
            }
            None => engine::Mat4::IDENTITY,
        };
        let mut cmds = Vec::new();
        for (n, id) in tops.iter().enumerate() {
            let oid = self.object(id).ok_or_else(|| format!("no node '{id}'"))?;
            let same_parent = self.parent(id).as_ref() == parent;
            cmds.push(Command::Reparent { node: id.clone(), parent: parent.cloned(), index: index.map(|i| i + n) });
            if same_parent {
                continue; // only the order changes
            }
            // Keep the world pose: local = parent^-1 * world.
            let local = parent_matrix.inverse() * self.world.scene.world_matrix(oid);
            let (scale, rotation, position) = local.to_scale_rotation_translation();
            if !(scale.is_finite() && rotation.is_finite() && position.is_finite()) {
                continue; // a degenerate parent scale: keep the local transform as it is
            }
            let set = |path: &str, value: Value| Command::SetProperty { node: id.clone(), path: path.into(), value };
            cmds.push(set("transform.position", Value::Vec3(position.to_array())));
            cmds.push(set("transform.rotation", euler_degrees(rotation)));
            cmds.push(set("transform.scale", Value::Vec3(scale.to_array())));
        }
        if cmds.is_empty() {
            return Ok(());
        }
        self.apply(Command::Batch(cmds)).map(|_| ())
    }

    /// Sets one property on several nodes (the ones that have it): one command, one undo step. With `continuous`
    /// the step stays open for the next value of the same drag.
    pub fn set_property(&mut self, ids: &[NodeId], path: &str, value: Value, continuous: bool) -> Result<(), String> {
        let (component, _) = spark_reflect::split_path(path);
        let has = |id: &&NodeId| {
            let Some(o) = self.object(id).map(|o| &self.world.scene[o]) else { return false };
            match engine::registry::registry().component(component) {
                Some(c) => (c.get)(o).is_some(),
                None => true, // node fields and tags
            }
        };
        let targets: Vec<&NodeId> = ids.iter().filter(has).collect();
        let set = |id: &NodeId| Command::SetProperty { node: id.clone(), path: path.to_string(), value: value.clone() };
        let cmd = match targets.as_slice() {
            [] => return Ok(()),
            [one] => set(one),
            many => Command::Batch(many.iter().map(|id| set(id)).collect()),
        };
        if continuous { self.apply_continuous(cmd) } else { self.apply(cmd) }.map(|_| ())
    }

    /// Sets one axis of a vector property on several nodes; the other axes of each node stay (one command, one undo
    /// step, like [`SceneDocument::set_property`]).
    pub fn set_axis(&mut self, ids: &[NodeId], path: &str, axis: usize, x: f32, continuous: bool) -> Result<(), String> {
        let mut cmds = Vec::new();
        for id in ids {
            let Some(o) = self.object(id) else { continue };
            let Ok(mut value) = engine::registry::registry().get_prop(&self.world.scene[o], path) else { continue };
            let slot = match &mut value {
                Value::Vec2(a) => a.get_mut(axis),
                Value::Vec3(a) => a.get_mut(axis),
                Value::Vec4(a) => a.get_mut(axis),
                _ => None,
            };
            let Some(slot) = slot else { continue };
            *slot = x;
            cmds.push(Command::SetProperty { node: id.clone(), path: path.to_string(), value });
        }
        let cmd = match cmds.len() {
            0 => return Ok(()),
            1 => cmds.remove(0),
            _ => Command::Batch(cmds),
        };
        if continuous { self.apply_continuous(cmd) } else { self.apply(cmd) }.map(|_| ())
    }

    /// Sets a property of the scene environment (`sun.intensity`, `ambient`, `fog`, ...).
    pub fn set_environment(&mut self, path: &str, value: Value, continuous: bool) -> Result<(), String> {
        if !self.edits_environment() {
            return Err("a prefab has no [environment]: sun, ambient, fog and sky belong to a scene".into());
        }
        let cmd = Command::SetProperty { node: NodeId::environment(), path: path.to_string(), value };
        if continuous { self.apply_continuous(cmd) } else { self.apply(cmd) }.map(|_| ())
    }

    /// Adds a component with its default values (or `value`) to every given node that does not have it yet.
    pub fn add_component(&mut self, ids: &[NodeId], component: &str, value: Option<Value>) -> Result<(), String> {
        let info = engine::registry::registry().component(component).ok_or_else(|| format!("unknown component '{component}'"))?;
        let cmds: Vec<Command> = ids
            .iter()
            .filter(|id| self.object(id).is_some_and(|o| (info.get)(&self.world.scene[o]).is_none()))
            .map(|id| Command::AddComponent { node: id.clone(), component: component.to_string(), value: value.clone() })
            .collect();
        if cmds.is_empty() {
            return Ok(());
        }
        self.apply(Command::Batch(cmds)).map(|_| ())
    }

    pub fn remove_component(&mut self, ids: &[NodeId], component: &str) -> Result<(), String> {
        let info = engine::registry::registry().component(component).ok_or_else(|| format!("unknown component '{component}'"))?;
        if let Some(id) = self.inherited_owner(ids, component)? {
            return Err(format!(
                "'{}' has its '{component}' from a prefab: a scene file cannot remove a prefab's component. \
                 Change its properties instead, or edit the prefab file",
                self.display_name(&id)
            ));
        }
        let cmds: Vec<Command> = ids
            .iter()
            .filter(|id| self.object(id).is_some_and(|o| (info.get)(&self.world.scene[o]).is_some()))
            .map(|id| Command::RemoveComponent { node: id.clone(), component: component.to_string() })
            .collect();
        if cmds.is_empty() {
            return Ok(());
        }
        self.apply(Command::Batch(cmds)).map(|_| ())
    }

    /// A world rebuilt from a snapshot of this document (see [`capture`]). Node ids are kept; object handles change.
    fn world_from(&self, snapshot: &SceneFile) -> Result<World, String> {
        let mut world = World::new();
        world.assets.root = self.root.clone();
        world.assets.confine = true;
        world.randomize_node_ids();
        instantiate(snapshot, &mut world).map_err(|e| e.to_string())?;
        Ok(world)
    }

    /// Undo half of a file-owning prefab step: delete the file, then put the world back before the instance existed.
    /// The file is put back if the rebuild fails, so a failed undo changes nothing.
    fn undo_prefab(&mut self, step: &PrefabStep) -> Result<(), String> {
        match std::fs::remove_file(&step.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot delete '{}': {e}", step.path.display())),
        }
        let world = match self.world_from(&step.before) {
            Ok(world) => world,
            Err(e) => {
                let _ = engine::file_tx::save(&step.path, None, step.text.as_bytes());
                return Err(format!("cannot undo the prefab: {e}"));
            }
        };
        self.world = world;
        self.instances.remove(&step.root);
        if let Ok(rel) = step.path.strip_prefix(&self.root) {
            self.prefab_loader.invalidate(&rel.to_string_lossy());
        }
        Ok(())
    }

    /// Redo half of a file-owning prefab step: write the same bytes again, then rebuild the world with the instance.
    /// The file is removed again if the rebuild fails.
    fn redo_prefab(&mut self, step: &PrefabStep) -> Result<(), String> {
        if step.path.exists() {
            return Err(format!("'{}' exists again; delete or rename it before redoing", step.path.display()));
        }
        engine::file_tx::save(&step.path, None, step.text.as_bytes())
            .map_err(|e| format!("cannot recreate '{}': {e}", step.path.display()))?;
        let world = match self.world_from(&step.after) {
            Ok(world) => world,
            Err(e) => {
                let _ = std::fs::remove_file(&step.path);
                return Err(format!("cannot redo the prefab: {e}"));
            }
        };
        self.world = world;
        self.instances.insert(step.root.clone(), step.instance.clone());
        if let Ok(rel) = step.path.strip_prefix(&self.root) {
            self.prefab_loader.invalidate(&rel.to_string_lossy());
            let _ = self.prefab_loader.prefab(&rel.to_string_lossy());
        }
        Ok(())
    }

    /// Writes the node and its children as the prefab file `prefab` (game path, `prefabs/door.prefab`; it must not exist)
    /// and makes the node an instance of it, as one undo step that owns the file. The scene itself is saved as usual.
    pub fn make_prefab(&mut self, id: &NodeId, prefab: &str) -> Result<(), String> {
        if self.kind == FileKind::Prefab {
            return Err("a prefab cannot contain other prefabs yet (prefab format v1)".into());
        }
        let oid = self.object(id).ok_or_else(|| format!("no node '{id}'"))?;
        let subtree = self.world.capture(oid);
        let mut ids = Vec::new();
        collect_ids(&subtree, &mut ids);
        if let Some(inner) = ids.iter().find(|i| self.prefab_role(i).is_some()) {
            return Err(format!(
                "'{}' belongs to a prefab instance: a prefab cannot contain other prefabs yet (prefab format v1)",
                self.display_name(inner)
            ));
        }
        let path = FsLoader::new(&self.root, true).resolve(prefab)?;
        // The prefab's own place in the world is not part of it: instances say where they are.
        let mut alone = World::new();
        alone.assets.root = self.root.clone();
        alone.assets.confine = true;
        let mut root = subtree;
        root.transform = engine::Transform::default();
        alone.apply(&Command::Spawn { subtree: SceneDoc::new(root), parent: None, index: None }).map_err(|e| e.to_string())?;
        let mut file = capture(&mut alone);
        file.kind = FileKind::Prefab;
        file.environment = Environment::default();
        let text = to_string(&file).map_err(|e| e.to_string())?;
        // What undo returns to: the scene before the node became an instance (and before its file existed).
        let before = capture(&mut self.world);
        file_tx::save(&path, None, text.as_bytes()).map_err(|e| e.to_string())?;
        if let Err(e) = self.prefab_loader.prefab(prefab) {
            // The step was not recorded: the file it just made must not stay behind.
            let _ = std::fs::remove_file(&path);
            return Err(e.to_string());
        }
        let members = ids.iter().map(|i| (i.clone(), i.clone())).collect();
        let inst = PrefabInstance { path: prefab.to_string(), members, replaced_components: HashMap::new() };
        self.world.register_prefab_instance(id.clone(), inst.clone());
        self.instances.insert(id.clone(), inst.clone());
        let after = capture(&mut self.world);
        let label = format!("Make prefab '{prefab}'");
        self.end_group();
        let pre = self.history.state_id();
        // Recording clears the redo stack: a prefab step made from this state earlier could never be redone again.
        if let Some(post) = self.prefab_pre.remove(&pre) {
            self.prefab_steps.remove(&post);
        }
        let applied = Applied { inverse: Command::Batch(Vec::new()), changed: Vec::new(), resolved: None };
        self.history.seal();
        self.history.record(Command::Batch(Vec::new()), applied);
        self.history.seal();
        let post = self.history.state_id();
        self.prefab_pre.insert(pre, post);
        self.prefab_steps.insert(post, PrefabStep { label, path, text, before, after, root: id.clone(), instance: inst });
        self.after_change();
        Ok(())
    }

    /// Gives the nodes a mesh made from a recipe (replacing the one they have).
    pub fn set_mesh(&mut self, ids: &[NodeId], source: &MeshSource) -> Result<(), String> {
        use spark_reflect::ReflectEnum;
        let value = source.to_value();
        let cmds: Vec<Command> = ids
            .iter()
            .filter(|id| self.object(id).is_some())
            .map(|id| Command::AddComponent { node: id.clone(), component: "mesh".into(), value: Some(value.clone()) })
            .collect();
        if cmds.is_empty() {
            return Ok(());
        }
        self.apply(Command::Batch(cmds)).map(|_| ())
    }

    /// The recipe of the node's mesh, if it has a mesh.
    pub fn mesh_source(&self, id: &NodeId) -> Option<MeshSource> {
        let o = &self.world.scene[self.object(id)?];
        o.mesh.map(|m| self.world.assets.mesh_source(m).clone())
    }

    /// Places an instance of a prefab file (game path, `prefabs/door.prefab`) under `parent` at `position` (in the
    /// parent's space) as one undo step and selects it.
    pub fn instantiate_prefab(&mut self, prefab: &str, parent: Option<&NodeId>, position: Vec3) -> Result<NodeId, String> {
        let default_parent = (self.kind == FileKind::Prefab && parent.is_none()).then(|| self.roots().into_iter().next()).flatten();
        let parent = parent.or(default_parent.as_ref());
        let parent_oid = match parent {
            Some(p) => Some(self.object(p).ok_or_else(|| format!("no node '{p}'"))?),
            None => None,
        };
        // The instance as a scene would write it, expanded to the prefab's nodes.
        let id = self.world.fresh_node_id(&|_| false);
        let mut node = FileNode::new(id.clone());
        node.components.clear();
        node.prefab = Some(prefab.to_string());
        let mut file = SceneFile::new(FileKind::Prefab);
        file.nodes.push(node);
        let name = self.game_path();
        let expanded = {
            let world = &self.world;
            // The synthetic file is a prefab only when it stands in for the open prefab (for cycle detection).
            file.kind = self.kind;
            expand_named(&file, &name, &mut self.prefab_loader.pinned(), &|c| world.find_node(c).is_some()).map_err(|e| e.to_string())?
        };
        // Expanded at the root, captured, and taken out again: the instance then goes in as one `Spawn` under its
        // parent, which checks the depth and is all-or-nothing like every other edit.
        let mut expanded = expanded;
        expanded.kind = FileKind::Prefab; // placement never modifies the document's environment
        let done = instantiate(&expanded, &mut self.world).map_err(|e| e.to_string())?;
        let Some(oid) = self.world.find_node(&id) else {
            let _ = self.world.apply(&done.undo);
            return Err(format!("prefab '{prefab}': the instance was not created"));
        };
        self.world.scene[oid].transform.position = position;
        if self.world.scene[oid].name.is_empty() {
            let stem = Path::new(prefab).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Prefab".into());
            self.world.scene[oid].name = stem;
        }
        let unique = self.unique_name_except(&self.world.scene[oid].name.clone(), oid);
        self.world.scene[oid].name = unique;
        let subtree = self.world.capture(oid);
        let instance = self.world.prefab_instance(&id).cloned();
        self.world.apply(&done.undo).map_err(|e| e.to_string())?;
        if let Some(p) = parent_oid
            && !self.world.scene.contains(p)
        {
            return Err(format!("prefab '{prefab}': the parent is gone"));
        }
        let spawn = Command::Spawn { subtree: SceneDoc::new(subtree), parent: parent.cloned(), index: None };
        let register = Command::Restore { node: id.clone(), state: ComponentState::Prefab(instance) };
        self.apply(Command::Batch(vec![spawn, register])).map_err(|e| format!("prefab '{prefab}': {e}"))?;
        self.remember_instances();
        self.warnings.extend(done.warnings);
        self.selection = vec![id.clone()];
        Ok(id)
    }

    fn unique_name_except(&self, base: &str, except: ObjectId) -> String {
        let taken: HashSet<String> = self.world.scene.iter().filter(|(id, _)| *id != except).map(|(_, o)| o.name.clone()).collect();
        CreationNames { taken, ..Default::default() }.available(base)
    }
}

/// Scene or prefab, by the file extension.
pub fn kind_of(path: &Path) -> FileKind {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("prefab")) { FileKind::Prefab } else { FileKind::Scene }
}

/// Whether the editor opens this file as a scene document.
pub fn is_scene_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("scene") || e.eq_ignore_ascii_case("prefab"))
}

/// A rotation as the registry takes it: Euler angles in degrees (pitch, yaw, roll; Y-X-Z order).
pub fn euler_degrees(q: Quat) -> Value {
    let (y, x, z) = q.to_euler(engine::EulerRot::YXZ);
    Value::Vec3([x.to_degrees(), y.to_degrees(), z.to_degrees()])
}

/// Assign the copy's ids before recording it so its registration can travel in the same undo step.
fn remap_copy(n: &mut NodeDoc, world: &mut World, reserved: &mut HashSet<NodeId>, map: &mut HashMap<NodeId, NodeId>) {
    let id = world.fresh_node_id(&|id| reserved.contains(id));
    reserved.insert(id.clone());
    if let Some(old) = n.id.replace(id.clone()) {
        map.insert(old, id);
    }
    for c in &mut n.children {
        remap_copy(c, world, reserved, map);
    }
}

/// The ids of the nodes a command creates.
fn spawned_ids(cmd: &Command, out: &mut HashSet<NodeId>) {
    match cmd {
        Command::Spawn { subtree, .. } => {
            let mut ids = Vec::new();
            collect_ids(&subtree.root, &mut ids);
            out.extend(ids);
        }
        Command::Batch(cmds) => cmds.iter().for_each(|c| spawned_ids(c, out)),
        _ => {}
    }
}

fn collect_ids(n: &NodeDoc, out: &mut Vec<NodeId>) {
    out.extend(n.id.iter().cloned());
    for c in &n.children {
        collect_ids(c, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// A game folder in the temp dir, removed when dropped.
    pub(crate) struct Game(pub PathBuf);

    impl Game {
        pub(crate) fn new(files: &[(&str, &str)]) -> Self {
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("spark-editor-doc-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in files {
                let p = dir.join(name);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, text).unwrap();
            }
            Self(dir)
        }

        pub(crate) fn path(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
    }

    impl Drop for Game {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const DOOR: &str = "[prefab]\nformat_version = 2\n\n[[node]]\nid = \"root\"\nname = \"Door\"\n\n[[node]]\nid = \"leaf\"\nparent = \"root\"\nname = \"Leaf\"\n\n[node.mesh]\nprimitive = \"box\"\nsize = [1, 2, 0.1]\n\n[node.material]\ncolor = \"#a67c52\"\n";

    fn names(doc: &SceneDocument) -> String {
        fn walk(doc: &SceneDocument, id: &NodeId, out: &mut Vec<String>) {
            let kids = doc.children(id);
            if kids.is_empty() {
                out.push(doc.name(id));
            } else {
                let mut inner = Vec::new();
                for k in &kids {
                    walk(doc, k, &mut inner);
                }
                out.push(format!("{}({})", doc.name(id), inner.join(" ")));
            }
        }
        let mut out = Vec::new();
        for r in doc.roots() {
            walk(doc, &r, &mut out);
        }
        out.join(" ")
    }

    fn position(doc: &SceneDocument, id: &NodeId) -> Vec3 {
        doc.world.scene[doc.object(id).unwrap()].transform.position
    }

    #[test]
    fn a_new_scene_is_built_saved_and_opened_again() {
        let game = Game::new(&[("main.luau", "")]);
        let path = game.path("levels/one.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        assert!(doc.is_dirty(), "a new scene is not on disk yet");
        assert_eq!(doc.game_path(), "levels/one.scene");
        let floor = doc.create(&NewNode::plane(), None, Vec3::ZERO).unwrap();
        let cube = doc.create(&NewNode::cube(), None, Vec3::new(0.0, 0.5, 0.0)).unwrap();
        let cube2 = doc.create(&NewNode::cube(), None, Vec3::new(2.0, 0.5, 0.0)).unwrap();
        let lamp = doc.create(&NewNode::SpotLight, Some(&cube), Vec3::new(0.0, 3.0, 0.0)).unwrap();
        doc.create(&NewNode::Camera, None, Vec3::new(0.0, 1.5, 6.0)).unwrap();
        assert_eq!(names(&doc), "Plane Cube(Spot Light) Cube 2 Camera");
        assert_eq!(doc.primary().map(|p| doc.name(p)), Some("Camera".to_string()), "a new node is selected");
        assert_eq!(doc.node_kind(&floor), NodeKind::Mesh);
        assert_eq!(doc.node_kind(&lamp), NodeKind::Light);
        doc.rename(&cube2, "Crate").unwrap();
        doc.set_property(&[cube.clone(), cube2.clone()], "material.color", Value::Color([1.0, 0.0, 0.0, 1.0]), false).unwrap();
        doc.set_environment("sun.intensity", Value::Float(2.0), false).unwrap();
        doc.save().unwrap();
        assert!(!doc.is_dirty());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[scene]\nformat_version = 2\n"), "{text}");
        assert!(text.contains("name = \"Crate\"") && text.contains("color = \"#ff0000\"") && text.contains("intensity = 2.0"), "{text}");

        let mut again = SceneDocument::open(&game.0, &path).unwrap();
        assert!(!again.is_dirty() && again.warnings.is_empty(), "{:?}", again.warnings);
        assert_eq!(names(&again), "Plane Cube(Spot Light) Crate Camera");
        assert_eq!(again.file_text().unwrap().0, text, "open -> save gives the same bytes");
        assert_eq!(again.world.scene.sun.intensity, 2.0);
    }

    #[test]
    fn creation_names_reuse_gaps_without_reserving_failed_spawns_or_colliding_after_undo() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let add = |doc: &mut SceneDocument| doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        add(&mut doc);
        let second = add(&mut doc);
        add(&mut doc);
        doc.save().unwrap();
        doc.delete(std::slice::from_ref(&second)).unwrap();
        assert_eq!(doc.unique_name("Empty 3"), "Empty 2");
        doc.undo().unwrap();
        assert_eq!(doc.unique_name("Empty"), "Empty 4");
        doc.redo().unwrap();
        assert!(doc.create(&NewNode::Empty, Some(&second), Vec3::ZERO).is_err());
        let replacement = add(&mut doc);
        assert_eq!(doc.name(&replacement), "Empty 2");
        assert_eq!(doc.unique_name("Empty"), "Empty 4");
        doc.duplicate(&[replacement]).unwrap();
        assert_eq!(doc.unique_name("Empty"), "Empty 5");
        doc.reload().unwrap();
        assert_eq!(doc.unique_name("Empty"), "Empty 4");
    }

    #[test]
    fn save_detects_external_deletion_and_allows_explicit_recovery() {
        let game = Game::new(&[]);
        let path = game.path("a.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        doc.save().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(doc.changed_on_disk());
        assert!(doc.save().is_err());
        assert!(doc.conflict && !path.exists());
        doc.keep_mine().unwrap();
        doc.save().unwrap();
        assert!(path.is_file() && !doc.conflict);
    }

    #[test]
    fn save_preserves_an_unreadable_external_scene() {
        let game = Game::new(&[]);
        let path = game.path("a.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        doc.save().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("contents"), "external data").unwrap();
        assert!(doc.save().is_err());
        assert!(doc.conflict);
        assert!(doc.keep_mine().is_err() && doc.conflict, "a read error cannot authorize replacement");
        assert_eq!(std::fs::read_to_string(path.join("contents")).unwrap(), "external data");
    }

    #[test]
    fn a_conflict_compares_bytes_even_when_the_external_file_is_not_utf8() {
        let game = Game::new(&[]);
        let path = game.path("a.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        let node = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        std::fs::write(&path, [0xff]).unwrap();
        assert!(doc.changed_on_disk() && doc.save().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), [0xff]);
        doc.keep_mine().unwrap();
        assert!(!doc.changed_on_disk());
        std::fs::write(&path, [0xfe]).unwrap();
        assert!(doc.save().is_err() && doc.conflict && doc.can_undo());
        assert_eq!(std::fs::read(&path).unwrap(), [0xfe]);
        doc.keep_mine().unwrap();
        doc.save().unwrap();
        assert!(SceneDocument::open(&game.0, &path).unwrap().object(&node).is_some());
    }

    #[test]
    fn dirty_follows_undo_and_redo_back_to_the_saved_state() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let cube = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.save().unwrap();
        assert!(!doc.is_dirty());
        doc.rename(&cube, "Box").unwrap();
        assert!(doc.is_dirty());
        assert_eq!(doc.undo().unwrap().as_deref(), Some("Set name"));
        assert!(!doc.is_dirty(), "back at what is on disk");
        assert_eq!(doc.redo().unwrap().as_deref(), Some("Set name"));
        assert!(doc.is_dirty());
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert!(doc.is_dirty() && doc.node_count() == 0, "before the saved state is not the saved state");
        assert_eq!(doc.undo().unwrap(), None);
        // A revision per change of the world.
        let r = doc.revision();
        doc.redo().unwrap();
        assert_eq!(doc.revision(), r + 1);
    }

    /// Persistent node ids stay valid across undo/redo of a delete; a node that undo removed cannot be edited through
    /// its old id (an error, no change); a reload drops the history and the ids of nodes that are gone.
    #[test]
    fn node_ids_follow_undo_and_a_reload_drops_dead_ones() {
        let game = Game::new(&[("prefabs/door.prefab", DOOR)]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let keep = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.save().unwrap();
        let gone = doc.create(&NewNode::cube(), None, Vec3::new(1.0, 0.0, 0.0)).unwrap();
        doc.rename(&gone, "Gone").unwrap();

        // Delete and undo: the same id names the same node again.
        doc.delete(std::slice::from_ref(&gone)).unwrap();
        assert_eq!(doc.name(&gone), "");
        doc.undo().unwrap();
        assert_eq!(doc.name(&gone), "Gone");

        // Undo the rename and the creation: the id is dead; edits through it fail and change nothing.
        doc.undo().unwrap();
        doc.undo().unwrap();
        let (nodes, revision) = (doc.node_count(), doc.revision());
        assert_eq!(doc.name(&gone), "");
        assert!(doc.rename(&gone, "Zombie").is_err());
        // Bulk edits skip ids that are gone: a no-op, not an error.
        doc.set_property(std::slice::from_ref(&gone), "material.color", Value::Color([1.0, 0.0, 0.0, 1.0]), false).unwrap();
        doc.reparent(std::slice::from_ref(&gone), Some(&keep), None).unwrap();
        assert_eq!((doc.node_count(), doc.revision()), (nodes, revision));
        assert_eq!(doc.name(&gone), "");

        // Redo brings the node back under the same id.
        doc.redo().unwrap();
        doc.redo().unwrap();
        assert_eq!(doc.name(&gone), "Gone");

        // A reload (the file changed outside) forgets the unsaved node: its id is dead and the history is empty.
        doc.set_selection(vec![keep.clone(), gone.clone()]);
        doc.reload().unwrap();
        assert_eq!(doc.name(&gone), "");
        assert_eq!(doc.selection(), std::slice::from_ref(&keep));
        assert!(!doc.can_undo());
        assert!(doc.rename(&gone, "Zombie").is_err());
        assert_eq!(doc.name(&keep), "Cube");
    }

    #[test]
    fn a_drag_is_one_undo_step_for_all_the_selected_nodes() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let a = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let b = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        let steps = doc.history().len();
        for i in 1..=30 {
            doc.set_property(&[a.clone(), b.clone()], "transform.position", Value::Vec3([i as f32 * 0.1, 0.0, 0.0]), true).unwrap();
        }
        doc.end_interaction();
        assert_eq!(doc.history().len(), steps + 1);
        assert!((position(&doc, &b).x - 3.0).abs() < 1e-5);
        // The next drag is a new step even though it sets the same property.
        doc.set_property(&[a.clone(), b.clone()], "transform.position", Value::Vec3([9.0, 0.0, 0.0]), true).unwrap();
        doc.end_interaction();
        assert_eq!(doc.history().len(), steps + 2);
        doc.undo().unwrap();
        assert!((position(&doc, &a).x - 3.0).abs() < 1e-5);
        doc.undo().unwrap();
        assert_eq!(position(&doc, &a), Vec3::ZERO);
        assert_eq!(position(&doc, &b), Vec3::ZERO);
        // A node without the component is skipped instead of failing the edit for all.
        doc.add_component(std::slice::from_ref(&a), "body", None).unwrap();
        doc.set_property(&[a.clone(), b.clone()], "body.mass", Value::Float(4.0), false).unwrap();
        assert_eq!(doc.world.scene[doc.object(&a).unwrap()].body.as_ref().unwrap().mass, Some(4.0));
        // An invalid value is an error and changes nothing.
        let before = doc.revision();
        let e = doc.set_property(std::slice::from_ref(&a), "body.mass", Value::Float(-1.0), false).unwrap_err();
        assert!(e.contains("out of range"), "{e}");
        assert_eq!(doc.revision(), before);
    }

    #[test]
    fn delete_and_duplicate_act_on_the_top_selected_nodes() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let a = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        let kid = doc.create(&NewNode::cube(), Some(&a), Vec3::X).unwrap();
        let b = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        doc.create(&NewNode::cylinder(), None, Vec3::ZERO).unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Sphere Cylinder");

        // The copy comes right after the original, with its children and a new name.
        doc.set_selection(vec![a.clone(), kid.clone()]);
        assert_eq!(doc.selected_roots(), vec![a.clone()], "a selected child of a selected node is not a root of the selection");
        let copies = doc.duplicate_selected().unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Empty 2(Cube) Sphere Cylinder");
        assert_eq!(doc.selection(), copies.as_slice());
        doc.duplicate(&copies).unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Empty 2(Cube) Empty 3(Cube) Sphere Cylinder");
        // Two nodes at once: each copy follows its original.
        doc.duplicate(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Empty 4(Cube) Empty 2(Cube) Empty 3(Cube) Sphere Sphere 2 Cylinder");
        doc.undo().unwrap();
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Sphere Cylinder");

        doc.set_selection(vec![kid.clone(), b.clone()]);
        assert_eq!(doc.delete_selected().unwrap(), 2);
        assert_eq!(names(&doc), "Empty Cylinder");
        assert!(doc.selection().is_empty(), "deleted nodes leave the selection");
        doc.undo().unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Sphere Cylinder", "one step, everything back in place");
        assert_eq!(doc.delete(&[]).unwrap(), 0);
    }

    #[test]
    fn reparenting_keeps_the_world_position_and_can_reorder() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let parent = doc.create(&NewNode::Empty, None, Vec3::new(10.0, 0.0, 0.0)).unwrap();
        doc.set_property(std::slice::from_ref(&parent), "transform.scale", Value::Vec3([2.0, 2.0, 2.0]), false).unwrap();
        let a = doc.create(&NewNode::cube(), None, Vec3::new(1.0, 2.0, 3.0)).unwrap();
        let b = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        let world_pos = |doc: &SceneDocument, id: &NodeId| doc.world.scene.world_position(doc.object(id).unwrap());

        doc.reparent(std::slice::from_ref(&a), Some(&parent), None).unwrap();
        assert_eq!(names(&doc), "Empty(Cube) Sphere");
        assert!(world_pos(&doc, &a).distance(Vec3::new(1.0, 2.0, 3.0)) < 1e-4, "{}", world_pos(&doc, &a));
        assert!(position(&doc, &a).distance(Vec3::new(-4.5, 1.0, 1.5)) < 1e-4, "{}", position(&doc, &a));
        doc.reparent(std::slice::from_ref(&b), Some(&parent), Some(0)).unwrap();
        assert_eq!(names(&doc), "Empty(Sphere Cube)");
        // Back to the root, before the old parent; one undo step each.
        doc.reparent(std::slice::from_ref(&a), None, Some(0)).unwrap();
        assert_eq!(names(&doc), "Cube Empty(Sphere)");
        assert!(world_pos(&doc, &a).distance(Vec3::new(1.0, 2.0, 3.0)) < 1e-4);
        doc.undo().unwrap();
        assert_eq!(names(&doc), "Empty(Sphere Cube)");
        // Reordering the roots.
        doc.reparent(std::slice::from_ref(&a), None, None).unwrap();
        doc.reparent(std::slice::from_ref(&parent), None, Some(1)).unwrap();
        assert_eq!(names(&doc), "Cube Empty(Sphere)");
        // A node cannot go under itself or its own child.
        assert!(doc.reparent(std::slice::from_ref(&parent), Some(&parent), None).is_err());
        assert!(doc.reparent(std::slice::from_ref(&parent), Some(&b), None).unwrap_err().contains("ancestor"));
    }

    #[test]
    fn selection_modes() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let ids: Vec<NodeId> = (0..5).map(|_| doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap()).collect();
        doc.select(ids[1].clone());
        doc.select_range(&ids, &ids[3]);
        assert_eq!(doc.selection(), &[ids[1].clone(), ids[2].clone(), ids[3].clone()]);
        assert_eq!(doc.primary(), Some(&ids[3]));
        doc.toggle(ids[2].clone());
        doc.toggle(ids[0].clone());
        assert_eq!(doc.selection(), &[ids[1].clone(), ids[3].clone(), ids[0].clone()]);
        doc.select_range(&ids, &ids[4]);
        assert_eq!(doc.selection().len(), 5, "from the primary (the first) to the last");
        doc.clear_selection();
        doc.select_range(&ids, &ids[2]);
        assert_eq!(doc.selection(), &[ids[2].clone()], "without a primary a range is one node");
        doc.set_selection(vec![ids[0].clone(), ids[0].clone(), NodeId::new("nope").unwrap()]);
        assert_eq!(doc.selection(), &[ids[0].clone()]);
    }

    #[test]
    fn plain_spawn_reusing_a_deleted_instance_id_stays_plain_through_history() {
        let game = Game::new(&[("prefabs/door.prefab", DOOR)]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("level.scene"));
        let id = doc.instantiate_prefab("prefabs/door.prefab", None, Vec3::ZERO).unwrap();
        doc.delete(std::slice::from_ref(&id)).unwrap();
        let plain = NodeDoc { id: Some(id.clone()), ..NodeDoc::named("Plain") };
        doc.apply(Command::Spawn { subtree: SceneDoc::new(plain), parent: None, index: None }).unwrap();
        assert_eq!(doc.prefab_role(&id), None);
        assert!(!doc.file_text().unwrap().0.contains("door.prefab"));
        let plain_object = doc.object(&id).unwrap();
        let path = game.path("prefabs/door.prefab");
        std::fs::write(&path, DOOR.replace("Leaf", "Updated")).unwrap();
        let report = doc.reload_prefab_dependencies(&[path].into());
        assert!(report.errors.is_empty() && report.instances.is_empty() && !report.files.is_empty(), "{report:?}");
        assert_eq!(doc.object(&id), Some(plain_object), "reload must not replace the ordinary node");
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(names(&doc), "Door(Updated)");
        assert!(doc.file_text().unwrap().0.contains("door.prefab"));
        doc.redo().unwrap();
        doc.redo().unwrap();
        assert_eq!(doc.prefab_role(&id), None);
        assert_eq!(names(&doc), "Plain");
    }

    #[test]
    fn prefab_instances_are_placed_copied_and_saved_as_instances() {
        let game = Game::new(&[("prefabs/door.prefab", DOOR)]);
        let path = game.path("level.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        let door = doc.instantiate_prefab("prefabs/door.prefab", None, Vec3::new(4.0, 0.0, -2.0)).unwrap();
        assert_eq!(names(&doc), "Door(Leaf)");
        assert_eq!(doc.node_kind(&door), NodeKind::Prefab);
        assert_eq!(doc.prefab_role(&door), Some(PrefabRole::Root("prefabs/door.prefab".into())));
        let leaf = doc.children(&door)[0].clone();
        assert_eq!(doc.prefab_role(&leaf), Some(PrefabRole::Member(door.clone())));
        // A property of a prefab's node is an override; removing or moving the node is refused with the reason.
        doc.set_property(std::slice::from_ref(&leaf), "material.color", Value::Color([0.0, 0.0, 1.0, 1.0]), false).unwrap();
        assert!(doc.delete(std::slice::from_ref(&leaf)).unwrap_err().contains("part of the prefab instance 'Door'"));
        assert!(doc.reparent(std::slice::from_ref(&leaf), None, None).is_err());

        let copy = doc.duplicate(std::slice::from_ref(&door)).unwrap()[0].clone();
        assert_eq!(names(&doc), "Door(Leaf) Door 2(Leaf)");
        assert_eq!(doc.prefab_role(&copy), Some(PrefabRole::Root("prefabs/door.prefab".into())), "a copy is an instance too");
        let (text, warnings) = doc.file_text().unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(text.matches("prefab = \"prefabs/door.prefab\"").count(), 2, "{text}");
        assert_eq!(text.matches("\"leaf/material.color\" = \"#0000ff\"").count(), 2, "the override was copied: {text}");
        assert!(!text.contains("primitive"), "the prefab's own nodes are not written into the scene: {text}");

        // Undo removes the copy and then the instance; redo brings them back as instances.
        doc.undo().unwrap();
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(doc.node_count(), 0);
        doc.redo().unwrap();
        doc.redo().unwrap();
        doc.redo().unwrap();
        assert_eq!(doc.file_text().unwrap().0, text, "the registration of the instances survives undo / redo");

        doc.save().unwrap();
        let again = SceneDocument::open(&game.0, &path).unwrap();
        assert_eq!(names(&again), "Door(Leaf) Door 2(Leaf)");
        assert!(
            SceneDocument::open(&game.0, &game.path("prefabs/door.prefab"))
                .unwrap()
                .instantiate_prefab("prefabs/door.prefab", None, Vec3::ZERO)
                .is_err()
        );
    }

    #[test]
    fn clearing_an_inherited_map_round_trips_only_the_selected_instance() {
        let prefab = format!("{DOOR}texture = 'wood.png'\nnormal_map = 'wood.png'\n");
        let game = Game::new(&[("door.prefab", &prefab)]);
        engine::assets::ImageData::solid(Color::RED).save_png(&game.path("wood.png")).unwrap();
        let path = game.path("level.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        let first = doc.instantiate_prefab("door.prefab", None, Vec3::ZERO).unwrap();
        let second = doc.instantiate_prefab("door.prefab", None, Vec3::X).unwrap();
        let other = doc.children(&second)[0].clone();
        doc.set_property(&[other], "material.color", Value::Color([0.0, 0.0, 1.0, 1.0]), false).unwrap();
        doc.save().unwrap();

        let check = |doc: &SceneDocument, edited: bool| {
            let a = &doc.world.scene[doc.object(&doc.children(&first)[0]).unwrap()];
            let b = &doc.world.scene[doc.object(&doc.children(&second)[0]).unwrap()];
            assert_eq!(a.material.texture.is_none(), edited);
            assert!(a.material.normal_map.is_some());
            assert_eq!(a.material.color, Color::hex(0xa67c52));
            assert_eq!(a.transform.position, if edited { Vec3::Y } else { Vec3::ZERO });
            assert_eq!(a.light.is_some(), edited);
            assert!(b.material.texture.is_some() && b.material.normal_map.is_some());
            assert_eq!(b.material.color, Color::rgb(0.0, 0.0, 1.0));
            assert_eq!(b.transform.position, Vec3::ZERO);
            assert!(b.light.is_none());
        };
        doc.select(doc.children(&first)[0].clone());
        let target = doc.selection().to_vec();
        doc.set_property(&target, "material.texture", Value::None, false).unwrap();
        doc.set_axis(&target, "transform.position", 1, 1.0, true).unwrap();
        doc.end_interaction();
        doc.add_component(&target, "light", None).unwrap();
        check(&doc, true);
        for _ in 0..3 {
            doc.undo().unwrap();
        }
        check(&doc, false);
        assert!(!doc.is_dirty());
        for _ in 0..3 {
            doc.redo().unwrap();
        }
        check(&doc, true);
        doc.save().unwrap();
        assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
        assert_eq!(std::fs::read_to_string(game.path("door.prefab")).unwrap(), prefab);
        check(&SceneDocument::open(&game.0, &path).unwrap(), true);
        let text = std::fs::read_to_string(path).unwrap();
        assert_eq!(text.matches("\"leaf/material\" = ").count(), 1, "{text}");
        assert_eq!(text.matches("\"leaf/material.color\" = ").count(), 1, "{text}");
    }

    #[test]
    fn prefab_collider_edits_leave_the_other_body_fields_inherited() {
        use spark_reflect::ReflectField;

        let prefab = format!("{DOOR}\n[node.body]\nfriction = 0.25\n");
        let game = Game::new(&[("door.prefab", &prefab)]);
        let path = game.path("level.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        let door = doc.instantiate_prefab("door.prefab", None, Vec3::ZERO).unwrap();
        let leaf = doc.children(&door)[0].clone();
        let parts = vec![engine::ColliderPart { position: Vec3::X, ..Default::default() }];
        doc.set_property(std::slice::from_ref(&leaf), "body.colliders", parts.to_val(), false).unwrap();
        let (text, warnings) = doc.file_text().unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(text.contains("\"leaf/body.colliders\" = ["), "{text}");
        assert!(!text.contains("\"leaf/body\""), "{text}");
        doc.save().unwrap();

        std::fs::write(game.path("door.prefab"), prefab.replace("friction = 0.25", "friction = 0.75")).unwrap();
        let reopened = SceneDocument::open(&game.0, &path).unwrap();
        let body = reopened.world.scene[reopened.object(&leaf).unwrap()].body.as_ref().unwrap();
        assert_eq!(body.colliders, parts);
        assert_eq!(body.friction, 0.75);
    }

    #[test]
    fn a_prefab_too_deep_for_the_scene_is_refused_and_leaves_nothing() {
        let game = Game::new(&[("prefabs/door.prefab", DOOR)]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("level.scene"));
        let mut parent = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        for _ in 1..engine::doc::MAX_DEPTH - 1 {
            parent = doc.create(&NewNode::Empty, Some(&parent), Vec3::ZERO).unwrap();
        }
        let (nodes, can_undo) = (doc.node_count(), doc.history.undo_steps().len());
        // The door has two levels: under a node at depth 255 it would reach 257.
        let e = doc.instantiate_prefab("prefabs/door.prefab", Some(&parent), Vec3::ZERO).unwrap_err();
        assert!(e.contains("nested more than"), "{e}");
        assert_eq!((doc.node_count(), doc.history.undo_steps().len()), (nodes, can_undo));
        // One level higher it fits, as one undo step.
        let up = doc.parent(&parent).unwrap();
        let door = doc.instantiate_prefab("prefabs/door.prefab", Some(&up), Vec3::ZERO).unwrap();
        assert_eq!(doc.prefab_role(&door), Some(PrefabRole::Root("prefabs/door.prefab".into())));
        assert_eq!(doc.prefab_role(&doc.children(&door)[0]), Some(PrefabRole::Member(door.clone())));
        doc.undo().unwrap();
        assert_eq!(doc.node_count(), nodes);
        doc.redo().unwrap();
        assert_eq!(doc.prefab_role(&door), Some(PrefabRole::Root("prefabs/door.prefab".into())));
    }

    #[test]
    fn only_a_prefab_the_scene_uses_reloads_it() {
        let game = Game::new(&[("prefabs/door.prefab", DOOR), ("prefabs/lamp.prefab", DOOR)]);
        let path = game.path("level.scene");
        let mut doc = SceneDocument::new_scene(&game.0, &path);
        let door = doc.instantiate_prefab("prefabs/door.prefab", None, Vec3::ZERO).unwrap();
        doc.save().unwrap();
        let old = doc.object(&door).unwrap();
        let lamp_path = game.path("prefabs/lamp.prefab");
        std::fs::write(&lamp_path, DOOR.replace("Leaf", "Other")).unwrap();
        assert!(doc.reload_prefab_dependencies(&[lamp_path].into()).is_empty());
        assert_eq!(doc.object(&door), Some(old));
        let door_path = game.path("prefabs/door.prefab");
        std::fs::write(&door_path, DOOR.replace("Leaf", "Updated")).unwrap();
        assert_eq!(doc.reload_prefab_dependencies(&[door_path].into()).instances, [door]);
        assert!(!doc.world.scene.contains(old));
        assert!(!doc.is_dirty() && doc.can_undo(), "a clean document keeps its history and saved state");
    }

    const OUTER: &str = "[prefab]\nformat_version = 2\n\n[[node]]\nid = 'root'\n\n[[node]]\nid = 'inner'\nparent = 'root'\nprefab = './prefabs/inner.prefab'\n";
    const LEVEL: &str = "[scene]\nformat_version = 2\n\n[[node]]\nid = 'instance'\nprefab = 'prefabs/outer.prefab'\n\n[[node]]\nid = 'removed'\nprefab = './prefabs/outer.prefab'\n\n[[node]]\nid = 'other'\nname = 'Unrelated'\n";

    #[test]
    fn revert_one_nested_prefab_override_uses_the_accepted_version_and_preserves_neighbors() {
        let game = Game::new(&[("prefabs/outer.prefab", OUTER), ("prefabs/inner.prefab", DOOR), ("level.scene", LEVEL)]);
        let path = game.path("level.scene");
        let mut doc = SceneDocument::open(&game.0, &path).unwrap();
        let root = doc.roots()[0].clone();
        let leaf = doc.children(&doc.children(&root)[0])[0].clone();
        let other = doc.children(&doc.children(&doc.roots()[1])[0])[0].clone();
        let target = std::slice::from_ref(&leaf);
        doc.set_property(target, "transform.position", Value::Vec3([0.0, 2.0, 0.0]), false).unwrap();
        doc.set_property(target, "transform.scale", Value::Vec3([4.0; 3]), false).unwrap();
        doc.set_property(std::slice::from_ref(&other), "transform.position", Value::Vec3([0.0, 5.0, 0.0]), false).unwrap();
        doc.select(other.clone()); // The Inspector can be pinned to the first instance.
        let before = doc.file_text().unwrap().0;
        let revision = doc.revision();
        let source = game.path("prefabs/inner.prefab");
        let revised = DOOR.replace("name = \"Leaf\"", "name = \"Leaf\"\n[node.transform]\nposition = [0, 3, 0]");
        std::fs::write(&source, &revised).unwrap();
        assert!(doc.remove_component(target, "mesh").is_err(), "nested mesh is inherited");
        let diff = doc.prefab_diff(&root).unwrap();
        assert_eq!(diff.rows.len(), 2);
        let row = diff.rows.iter().find(|r| r.key == "inner/leaf/transform.position").unwrap().clone();
        assert_eq!(row.node, leaf);
        assert_eq!(row.inherited, Value::Vec3([0.0; 3]), "not the newer file on disk");
        assert_eq!(row.local, Value::Vec3([0.0, 2.0, 0.0]));
        assert_eq!(doc.revision(), revision, "inspecting is read-only");
        doc.revert_override(&root, &row).unwrap();
        assert!(doc.revert_override(&root, &row).is_err(), "no second edit from a stale row");
        assert_eq!(doc.primary(), Some(&other));
        assert_eq!(position(&doc, &leaf), Vec3::ZERO);
        assert_eq!(doc.prefab_diff(&root).unwrap().rows[0].key, "inner/leaf/transform.scale");
        assert_eq!(doc.file_text().unwrap().0.matches("inner/leaf/transform.position").count(), 1);
        doc.undo().unwrap();
        assert_eq!(doc.file_text().unwrap().0, before);

        let reload = doc.reload_prefab_dependencies(&[source.clone()].into());
        assert_eq!(reload.instances.len(), 2, "{reload:?}");
        assert!(doc.revert_override(&root, &row).is_err(), "source changed since inspection");
        doc.redo().unwrap();
        doc.save().unwrap();
        let reopened = SceneDocument::open(&game.0, &path).unwrap();
        assert_eq!(position(&reopened, &leaf), 3.0 * Vec3::Y, "redo now inherits the accepted position");
        assert_eq!(reopened.world.scene[reopened.object(&leaf).unwrap()].transform.scale, 4.0 * Vec3::ONE);
        assert_eq!(position(&reopened, &other), 5.0 * Vec3::Y);
        assert_eq!(std::fs::read_to_string(source).unwrap(), revised);
    }

    #[test]
    fn nested_prefab_reload_rebases_both_stacks_without_reopening_the_scene() {
        let game = Game::new(&[("prefabs/outer.prefab", OUTER), ("prefabs/inner.prefab", DOOR), ("level.scene", LEVEL)]);
        let mut doc = SceneDocument::open(&game.0, &game.path("level.scene")).unwrap();
        let root = doc.roots()[0].clone();
        let removed = doc.roots()[1].clone();
        let unrelated = doc.object(&doc.roots()[2]).unwrap();
        let inner = doc.children(&root)[0].clone();
        let leaf = doc.children(&inner)[0].clone();
        let other_leaf = doc.children(&doc.children(&removed)[0])[0].clone();
        let old = doc.object(&leaf).unwrap();
        let added = doc.create(&NewNode::Empty, Some(&leaf), Vec3::ZERO).unwrap();
        doc.apply(Command::SetProperty { node: leaf.clone(), path: "transform.scale".into(), value: Value::Vec3([2.0, 2.0, 2.0]) })
            .unwrap();
        doc.rename(&leaf, "Local override").unwrap();
        doc.delete(std::slice::from_ref(&removed)).unwrap();
        doc.rename(&leaf, "In redo").unwrap();
        doc.undo().unwrap();
        doc.select(leaf.clone());
        let state = doc.history.state_id();
        let inner_path = game.path("prefabs/inner.prefab");
        let changes: HashSet<PathBuf> = [inner_path.clone()].into();
        let revised = DOOR.replace("name = \"Leaf\"", "name = \"Changed\"\n\n[node.transform]\nposition = [0, 3, 0]");
        std::fs::write(&inner_path, format!("{revised}\n[[node]]\nid = 'new-child'\nparent = 'leaf'\nname = 'New child'\n")).unwrap();
        let report = doc.reload_prefab_dependencies(&changes);
        assert_eq!(report.instances, [root], "{report:?}");
        assert_eq!(doc.history.state_id(), state);
        assert_eq!(doc.primary(), Some(&leaf));
        assert_eq!(doc.name(&leaf), "Local override");
        assert_eq!(position(&doc, &leaf), 3.0 * Vec3::Y);
        assert_eq!(doc.parent(&added), Some(leaf.clone()));
        assert!(doc.world.scene.contains(unrelated) && !doc.world.scene.contains(old));

        doc.redo().unwrap();
        assert_eq!(doc.name(&leaf), "In redo");
        doc.undo().unwrap();
        doc.undo().unwrap(); // undo the deletion
        assert_eq!(doc.name(&other_leaf), "Changed");
        let new_child = doc.children(&other_leaf)[0].clone();
        assert_eq!(doc.name(&new_child), "New child");
        let restored = doc.object(&new_child).unwrap();
        doc.redo().unwrap();
        assert!(doc.object(&new_child).is_none());
        doc.undo().unwrap();
        assert!(doc.object(&new_child).is_some() && !doc.world.scene.contains(restored));
        doc.undo().unwrap();
        assert_eq!(doc.name(&leaf), "Changed", "undo restores the new inherited value");
        doc.undo().unwrap();
        let transform = doc.world.scene[doc.object(&leaf).unwrap()].transform;
        assert_eq!((transform.position, transform.scale), (3.0 * Vec3::Y, Vec3::ONE));
        doc.redo().unwrap();
        assert_eq!(doc.world.scene[doc.object(&leaf).unwrap()].transform.scale, 2.0 * Vec3::ONE);
        let saved_handle = doc.object(&leaf).unwrap();
        doc.save().unwrap();
        assert_eq!(doc.object(&leaf), Some(saved_handle));
        assert!(doc.can_undo() && doc.can_redo());
        let text = std::fs::read_to_string(doc.path()).unwrap();
        assert!(!text.contains("node.name") && !text.contains("Changed"), "inherited values are not saved as overrides: {text}");
    }

    #[test]
    fn a_rejected_prefab_edit_keeps_world_history_and_accepted_versions() {
        let game = Game::new(&[("prefabs/outer.prefab", OUTER), ("prefabs/inner.prefab", DOOR), ("level.scene", LEVEL)]);
        let mut doc = SceneDocument::open(&game.0, &game.path("level.scene")).unwrap();
        let old = doc.world.scene.find("Leaf").unwrap();
        let leaf = doc.id_of(old).unwrap();
        doc.rename(&leaf, "Redo keeps working").unwrap();
        doc.undo().unwrap();
        let inner_path = game.path("prefabs/inner.prefab");
        let changes = [inner_path.clone()].into();

        std::fs::write(&inner_path, "invalid").unwrap();
        assert_eq!(doc.reload_prefab_dependencies(&changes).errors.len(), 1);
        assert!(doc.reload_prefab_dependencies(&changes).is_empty());
        // Even a valid revision cannot be applied if a command on the redo branch would lose its target.
        std::fs::write(&inner_path, DOOR.split("\n\n[[node]]").take(2).collect::<Vec<_>>().join("\n\n[[node]]")).unwrap();
        let report = doc.reload_prefab_dependencies(&changes);
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(report.errors[0].contains("undo/redo") && report.instances.is_empty() && report.files.is_empty(), "{report:?}");
        assert_eq!(doc.object(&leaf), Some(old));
        doc.redo().unwrap();
        assert_eq!(doc.name(&leaf), "Redo keeps working");
        assert!(doc.file_text().unwrap().0.contains("inner/leaf/node.name"));
        doc.undo().unwrap();
        std::fs::write(&inner_path, DOOR.replace("Leaf", "Repaired")).unwrap();
        assert_eq!(doc.reload_prefab_dependencies(&changes).instances.len(), 2);
        assert_eq!(doc.name(&leaf), "Repaired");
        assert!(!doc.world.scene.contains(old));
        doc.redo().unwrap();
        assert_eq!(doc.name(&leaf), "Redo keeps working");
    }

    #[test]
    fn root_property_edits_and_whole_replacements_rebase_differently() {
        let outer = OUTER.replace("id = 'root'", "id = 'root'\n[node.transform]\nposition = [0, 1, 0]");
        let mut level = LEVEL.to_string();
        level = level.replace(
            "id = 'removed'\nprefab = './prefabs/outer.prefab'",
            "id = 'whole'\nprefab = 'prefabs/outer.prefab'\n[node.transform]\nposition = [0, 1, 0]",
        );
        let game = Game::new(&[("prefabs/outer.prefab", &outer), ("prefabs/inner.prefab", DOOR), ("level.scene", &level)]);
        let path = game.path("level.scene");
        let mut doc = SceneDocument::open(&game.0, &path).unwrap();
        let partial = NodeId::new("instance").unwrap();
        let whole = NodeId::new("whole").unwrap();
        let pinned = doc.prefab_diff(&whole).unwrap().rows.iter().find(|r| r.key == "root/transform").unwrap().clone();
        assert!(pinned.property().is_none(), "equal values still form a whole-component replacement");
        assert!(doc.revert_override(&whole, &pinned).is_err());
        doc.set_property(std::slice::from_ref(&partial), "transform.scale", Value::Vec3([2.0; 3]), false).unwrap();
        doc.set_property(std::slice::from_ref(&whole), "transform.position", Value::Vec3([0.0, 8.0, 0.0]), false).unwrap();
        doc.undo().unwrap();
        let prefab = game.path("prefabs/outer.prefab");
        std::fs::write(&prefab, outer.replace("position = [0, 1, 0]", "position = [0, 4, 0]\nscale = [3, 3, 3]")).unwrap();
        let report = doc.reload_prefab_dependencies(&[prefab].into());
        assert_eq!(report.instances.len(), 2, "{report:?}");
        let transform = |doc: &SceneDocument, id: &NodeId| doc.world.scene[doc.object(id).unwrap()].transform;
        assert_eq!(position(&doc, &partial), 4.0 * Vec3::Y);
        assert_eq!(transform(&doc, &partial).scale, 2.0 * Vec3::ONE);
        assert_eq!(position(&doc, &whole), Vec3::Y);
        assert_eq!(transform(&doc, &whole).scale, Vec3::ONE);
        doc.redo().unwrap();
        assert_eq!(position(&doc, &whole), 8.0 * Vec3::Y);
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(position(&doc, &whole), Vec3::Y, "undo restores the explicit old value, not the new default");
        assert_eq!(transform(&doc, &partial).scale, 3.0 * Vec3::ONE);
        doc.redo().unwrap();
        doc.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"root/transform.scale\" = [2, 2, 2]"), "{text}");
        let again = SceneDocument::open(&game.0, &path).unwrap();
        assert_eq!(transform(&again, &partial), transform(&doc, &partial));
        assert_eq!(transform(&again, &whole), transform(&doc, &whole));
    }

    #[test]
    fn a_prefab_document_can_open_and_place_nested_instances_but_not_cycles() {
        let game = Game::new(&[("prefabs/outer.prefab", OUTER), ("prefabs/inner.prefab", DOOR)]);
        let path = game.path("prefabs/outer.prefab");
        let mut doc = SceneDocument::open(&game.0, &path).unwrap();
        assert!(doc.world.scene.find("Leaf").is_some());
        let err = doc.instantiate_prefab("./prefabs/outer.prefab", None, Vec3::ZERO).unwrap_err();
        assert!(err.contains("cycle"), "{err}");
        let placed = doc.instantiate_prefab("prefabs/inner.prefab", None, Vec3::X).unwrap();
        assert_eq!(doc.parent(&placed), Some(doc.roots()[0].clone()));
        doc.save().unwrap();
        let again = SceneDocument::open(&game.0, &path).unwrap();
        assert_eq!(again.node_count(), doc.node_count());
        assert_eq!(position(&again, &placed), Vec3::X);
    }

    #[test]
    fn a_prefab_file_is_edited_like_a_scene_and_keeps_its_header() {
        let text = format!(
            "# The door of every level\n{}",
            DOOR.replace("[prefab]\nformat_version = 2\n", "[prefab]\nformat_version = 2\nname = \"Door\"\n")
        );
        let game = Game::new(&[("prefabs/door.prefab", &text)]);
        let path = game.path("prefabs/door.prefab");
        let mut doc = SceneDocument::open(&game.0, &path).unwrap();
        assert_eq!(doc.kind(), FileKind::Prefab);
        assert_eq!(doc.file_text().unwrap().0, text, "the comment and the header name survive");
        let root = doc.roots()[0].clone();
        doc.create(&NewNode::PointLight, Some(&root), Vec3::Y).unwrap();
        doc.save().unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved.starts_with("# The door of every level\n[prefab]\nformat_version = 2\nname = \"Door\"\n")
                && saved.contains("[node.light]"),
            "{saved}"
        );
        // A second root is refused at save, with what to do about it.
        doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        let e = doc.save().unwrap_err();
        assert!(e.contains("exactly one root node") && doc.is_dirty(), "{e}");
    }

    #[test]
    fn a_changed_texture_recovers_in_place_without_losing_unsaved_changes() {
        let scene = "[scene]\nformat_version = 1\n\n[[node]]\nid = \"a\"\nname = \"Box\"\n\n[node.mesh]\nprimitive = \"box\"\n\n[node.material]\ntexture = \"tex/wood.png\"\n";
        let game = Game::new(&[("a.scene", scene)]);
        engine::assets::ImageData::solid(engine::Color::RED).save_png(&game.path("tex/wood.png")).unwrap();
        let path = game.path("a.scene");
        let mut doc = SceneDocument::open(&game.0, &path).unwrap();
        let texture = game.path("tex/wood.png");
        let changed = [texture.clone()].into();
        assert_eq!(doc.disk_change(&changed), DiskChange::Nothing);
        let a = doc.roots()[0].clone();
        let handle = doc.object(&a).unwrap();
        let id = doc.world.scene[handle].material.texture.unwrap();
        doc.rename(&a, "Crate").unwrap();
        std::fs::write(&texture, "bad image").unwrap();
        assert_eq!(doc.refresh_render_assets(&changed).len(), 1);
        assert_eq!(doc.world.assets.texture(id), Some(&engine::assets::ImageData::solid(engine::Color::RED)));
        let blue = engine::assets::ImageData::solid(engine::Color::BLUE);
        blue.save_png(&texture).unwrap();
        // Another document may reuse the same local slot for different pixels. A shared
        // renderer needs both a generation change and a cache miss on the former UID.
        let other = SceneDocument::open(&game.0, &path).unwrap();
        let other_id = other.world.scene[other.object(&a).unwrap()].material.texture.unwrap();
        assert_eq!(other_id, id);
        assert_eq!(other.world.assets.texture(other_id), Some(&blue));
        assert_ne!(other.world.assets.generation(), doc.world.assets.generation());
        assert_ne!(other.world.assets.texture_uid(other_id), doc.world.assets.texture_uid(id));
        assert!(doc.refresh_render_assets(&changed).is_empty());
        assert_eq!(doc.world.assets.texture(id), Some(&blue));
        assert_eq!(doc.object(&a), Some(handle));
        assert!(doc.is_dirty() && doc.can_undo());
        doc.save().unwrap();
        assert_eq!(doc.disk_change(&[path].into()), DiskChange::Nothing);
        doc.undo().unwrap();
        assert_eq!(doc.name(&a), "Box");
        assert_eq!(doc.world.scene[handle].material.texture, Some(id));
    }

    #[test]
    fn a_file_with_a_mistake_reports_the_line() {
        let game = Game::new(&[("bad.scene", "[scene]\nformat_version = 2\n\n[[node]]\nid = \"a\"\n\n[node.bodyy]\nmass = 1.0\n")]);
        let e = SceneDocument::open(&game.0, &game.path("bad.scene")).err().unwrap();
        assert!(e.contains("bad.scene") && e.contains("line 7") && e.contains("body"), "{e}");
        assert!(SceneDocument::open(&game.0, &game.path("missing.scene")).is_err());
    }

    #[test]
    fn applied_commands_are_listed_for_the_live_link() {
        let game = Game::new(&[]);
        let mut doc = SceneDocument::new_scene(&game.0, &game.path("a.scene"));
        let a = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.rename(&a, "X").unwrap();
        doc.undo().unwrap();
        let applied = doc.take_applied();
        assert_eq!(applied.len(), 3);
        assert!(
            matches!(&applied[0], Command::Spawn { subtree, .. } if subtree.root.id.as_ref() == Some(&a)),
            "the spawn carries the id it got"
        );
        assert!(matches!(&applied[1], Command::SetProperty { value: Value::Str(s), .. } if s == "X"));
        assert!(matches!(&applied[2], Command::SetProperty { value: Value::Str(s), .. } if s == "Cube"), "an undo is its inverse");
        assert!(doc.take_applied().is_empty());
    }

    #[test]
    fn one_axis_of_a_group_is_one_undo_step() {
        let root = temp("axis");
        let mut doc = SceneDocument::new_scene(&root, &root.join("a.scene"));
        let a = doc.create(&NewNode::Empty, None, Vec3::new(0.0, 1.0, 2.0)).unwrap();
        let b = doc.create(&NewNode::Empty, None, Vec3::new(3.0, 4.0, 5.0)).unwrap();
        let at = |doc: &SceneDocument, id: &NodeId| doc.world.scene[doc.object(id).unwrap()].transform.position;
        let both = [a.clone(), b.clone()];
        doc.set_axis(&both, "transform.position", 0, 5.0, true).unwrap();
        doc.set_axis(&both, "transform.position", 0, 10.0, true).unwrap();
        doc.end_interaction();
        assert_eq!((at(&doc, &a), at(&doc, &b)), (Vec3::new(10.0, 1.0, 2.0), Vec3::new(10.0, 4.0, 5.0)));
        doc.undo().unwrap();
        assert_eq!((at(&doc, &a), at(&doc, &b)), (Vec3::new(0.0, 1.0, 2.0), Vec3::new(3.0, 4.0, 5.0)));
        doc.redo().unwrap();
        assert_eq!(at(&doc, &b), Vec3::new(10.0, 4.0, 5.0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prefabs_from_the_selection_and_inherited_components() {
        let root = temp("make-prefab");
        let path = root.join("a.scene");
        let mut doc = SceneDocument::new_scene(&root, &path);
        let cube = doc.create(&NewNode::cube(), None, Vec3::new(1.0, 2.0, 3.0)).unwrap();
        let light = doc.create(&NewNode::PointLight, Some(&cube), Vec3::Y).unwrap();
        doc.make_prefab(&cube, "prefabs/lamp.prefab").unwrap();
        assert!(doc.make_prefab(&cube, "prefabs/other.prefab").is_err(), "an instance is not nested into another prefab");
        assert!(doc.is_dirty());
        doc.save().unwrap();
        assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("prefab = \"prefabs/lamp.prefab\"") && !text.contains("Point Light"), "{text}");
        // Reopened: the same scene, and the prefab itself opens too.
        let mut again = SceneDocument::open(&root, &path).unwrap();
        assert_eq!(again.node_count(), 2);
        assert_eq!(again.world.scene[again.object(&cube).unwrap()].transform.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(SceneDocument::open(&root, &root.join("prefabs/lamp.prefab")).unwrap().node_count(), 2);
        // What the file cannot hold is refused before it happens.
        let child = again.children(&cube)[0].clone();
        let e = again.remove_component(std::slice::from_ref(&child), "light").unwrap_err();
        assert!(e.contains("from a prefab") && !again.is_dirty(), "{e}");
        again.add_component(std::slice::from_ref(&child), "body", None).unwrap();
        again.remove_component(&[child], "body").unwrap();
        let _ = (light, std::fs::remove_dir_all(&root));
    }

    #[test]
    fn a_new_prefab_can_be_saved_and_opened() {
        let root = temp("new-prefab");
        let path = root.join("door.prefab");
        let mut doc = SceneDocument::new_scene(&root, &path);
        doc.save().unwrap();
        let again = SceneDocument::open(&root, &path).unwrap();
        assert_eq!((again.node_count(), again.name(&again.roots()[0])), (1, "door".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_a_scene_edits_the_environment() {
        let root = temp("prefab-environment");
        let mut prefab = SceneDocument::new_scene(&root, &root.join("door.prefab"));
        let before = prefab.world.scene.sun.intensity;
        assert!(!prefab.edits_environment(), "a prefab file has no [environment]");
        assert!(prefab.set_environment("sun.intensity", Value::Float(f64::from(before) + 1.0), false).is_err());
        assert_eq!(prefab.world.scene.sun.intensity, before, "the rejected edit changed nothing");

        let path = root.join("a.scene");
        let mut scene = SceneDocument::new_scene(&root, &path);
        assert!(scene.edits_environment());
        scene.set_environment("sun.intensity", Value::Float(2.0), false).unwrap();
        assert_eq!(scene.world.scene.sun.intensity, 2.0);
        scene.save().unwrap();
        assert_eq!(SceneDocument::open(&root, &path).unwrap().world.scene.sun.intensity, 2.0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn making_a_prefab_is_one_undoable_step_that_owns_its_file() {
        let root = temp("prefab-step");
        let path = root.join("a.scene");
        let mut doc = SceneDocument::new_scene(&root, &path);
        let cube = doc.create(&NewNode::cube(), None, Vec3::new(1.0, 2.0, 3.0)).unwrap();
        doc.create(&NewNode::PointLight, Some(&cube), Vec3::Y).unwrap();
        doc.save().unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        let steps = doc.history().undo_steps().len();

        doc.make_prefab(&cube, "prefabs/lamp.prefab").unwrap();
        let prefab = root.join("prefabs/lamp.prefab");
        let prefab_text = std::fs::read_to_string(&prefab).unwrap();
        let placed = doc.file_text().unwrap().0;
        assert_eq!(doc.history().undo_steps().len(), steps + 1, "make prefab is a history step");
        assert_eq!(doc.undo_label().as_deref(), Some("Make prefab 'prefabs/lamp.prefab'"));
        assert!(doc.is_dirty(), "the scene now places the prefab and must be saved");
        assert_eq!(doc.prefab_role(&cube), Some(PrefabRole::Root("prefabs/lamp.prefab".into())));

        // Undo removes the file and rebuilds the scene exactly as it was before the instance existed.
        assert_eq!(doc.undo().unwrap().as_deref(), Some("Make prefab 'prefabs/lamp.prefab'"));
        assert!(!prefab.exists(), "the step owns the file: undo deletes it");
        assert_eq!(doc.prefab_role(&cube), None);
        assert_eq!(doc.file_text().unwrap().0, saved, "the world is back to the saved scene");
        assert!(!doc.is_dirty(), "back at the scene that is on disk, without the file it added");
        assert_eq!(doc.redo_label().as_deref(), Some("Make prefab 'prefabs/lamp.prefab'"));

        // Redo writes the same bytes and rebuilds the state after the instance.
        doc.redo().unwrap();
        assert_eq!(std::fs::read_to_string(&prefab).unwrap(), prefab_text, "redo writes exactly what was written");
        assert_eq!(doc.prefab_role(&cube), Some(PrefabRole::Root("prefabs/lamp.prefab".into())));
        assert_eq!(doc.file_text().unwrap().0, placed, "the world after redo is the state the step recorded");
        assert!(doc.is_dirty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("spark-editor-doc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

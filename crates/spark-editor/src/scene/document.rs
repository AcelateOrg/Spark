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
use engine::solid::{Solid, SolidShape};
use engine::{
    Applied, CameraNode, Color, Command, ComponentState, History, Light, MeshDoc, MeshSource, MeshState, NodeDoc, NodeId, ObjectId, Quat,
    SceneDoc, Vec3, World,
};
use spark_reflect::Value;
use spark_scene::{FsLoader, PrefabSource, ReloadReport, collapse, expand_named, load_scene, reload_prefabs_with, to_string};

mod floor;
mod overrides;
mod reparent;
mod shared;
mod tools;
pub use floor::Settle;
pub(crate) use shared::{Outgoing, Peer};
pub use tools::{Clipboard, Step};

/// Something the editor can create from its menus.
#[derive(Clone, Debug, PartialEq)]
pub enum NewNode {
    /// A group / pivot: only a transform.
    Empty,
    /// A generated shape.
    Mesh(MeshSource),
    /// A box of flat faces for shaping a level.
    Solid,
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
            NewNode::Solid => "Block",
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
            NewNode::Mesh(_) | NewNode::Solid => 0.0,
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
            NewNode::Solid => {
                if let Ok(shape) = SolidShape::cuboid(Vec3::splat(2.0)) {
                    n.solid = Some(Solid { shape: shape.into(), ..Solid::default() });
                }
                n.body = Some(engine::Body::fixed());
            }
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
    /// Its own file is gone: what is open is the only copy.
    Removed,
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
    /// Another program deleted the file: unsaved until it is written again.
    removed: bool,
    /// The moment of a sequence the scene view shows instead of the scene as it is.
    pub(crate) moment: Option<crate::workspace::Moment>,
    /// Members of prefab instances -> their root, for the revision it was built at ([`SceneDocument::prefab_role`]).
    member_of: std::cell::RefCell<(Option<u64>, HashMap<NodeId, NodeId>)>,
    creation_names: CreationNames,
    selection: Vec<NodeId>,
    /// A view mask only. Never serialized or pushed onto the command stack.
    pub(crate) hidden: HashSet<NodeId>,
    /// Isolation mode: only these nodes (with their children) are shown. Like `hidden`, never part of the file.
    pub(crate) isolated: Option<HashSet<NodeId>>,
    /// Protected from edits and from picking in the view. The workspace keeps the set in the project's local state.
    pub(crate) locked: HashSet<NodeId>,
    /// What an undo step was, for the history panel: a command alone does not tell a paste from a new object.
    notes: HashMap<u64, &'static str>,
    recent_deletion: Option<(u64, std::time::Instant, String, usize)>,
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
    /// The call of an extension that is running: see [`SceneDocument::begin_script`].
    script: Option<Script>,
    /// Other people edit it too.
    shared: Option<shared::Shared>,
}

/// The label of the undo step a script makes, the state it started from and whether it has changed anything.
struct Script {
    label: String,
    state: u64,
    open: bool,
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
            removed: false,
            moment: None,
            member_of: Default::default(),
            creation_names: Default::default(),
            selection: Vec::new(),
            hidden: HashSet::new(),
            isolated: None,
            locked: HashSet::new(),
            notes: HashMap::new(),
            recent_deletion: None,
            instances: HashMap::new(),
            prefab_loader: FsLoader::new(root, true),
            override_cache: None,
            prefab_steps: HashMap::new(),
            prefab_pre: HashMap::new(),
            revision: 0,
            warnings: Vec::new(),
            applied: Vec::new(),
            script: None,
            shared: None,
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
    pub fn changed_on_disk(&self) -> bool {
        // The host writes a shared document too.
        if self.is_shared() {
            return false;
        }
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
        self.hand_over_marks(&mut fresh);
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
        if self.is_shared() {
            return self.share_text(text);
        }
        let mut doc = Self::from_text(&self.root, &self.path, text)?;
        doc.disk = base;
        doc.conflict = base != self.disk;
        doc.saved_state = u64::MAX;
        doc.revision = self.revision + 1;
        self.hand_over_marks(&mut doc);
        *self = doc;
        Ok(())
    }

    /// The file was renamed or moved (with its folder).
    pub fn set_path(&mut self, path: &Path) {
        self.path = path.to_path_buf();
    }

    /// [`SceneDocument::open`] for text already in memory (also used to restore an autosave).
    pub fn from_text(root: &Path, path: &Path, text: &str) -> Result<Self, String> {
        let loaded = spark_scene::parse(text).map_err(|e| {
            // The markers of git are no TOML: say what happened instead of what the parser makes of them.
            let merging = text.lines().any(|line| line.starts_with("<<<<<<< ")) && text.lines().any(|line| line.starts_with(">>>>>>> "));
            let name = game_path(root, path);
            if merging { crate::i18n::tf("scene.merging", &[("name", &name)]) } else { format!("{name}: {e}") }
        })?;
        let file = loaded.file;
        let mut doc = Self::empty(root, path, file.kind);
        doc.name = file.name.clone();
        doc.comment = file.comment.clone();
        doc.world.blocks.prefabs = Some(spark_scene::piece_prefab);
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
        // A shared document has its own way to every editor.
        if !changes.contains(&self.path) || self.is_shared() {
            return DiskChange::Nothing;
        }
        match file_tx::read_revision(&self.path) {
            Ok(revision) if revision == self.disk => DiskChange::Nothing,
            Ok(None) => DiskChange::Removed,
            _ if self.is_edited() => DiskChange::Conflict,
            _ => DiskChange::Reload,
        }
    }

    /// The file was deleted: nothing on the disk is left to choose from, so the next save simply writes it again.
    pub fn file_removed(&mut self) {
        self.disk = None;
        self.conflict = false;
        self.removed = true;
        self.revision += 1; // the drafts keep a copy of it now
    }

    pub fn refresh_render_assets(&mut self, changes: &HashSet<PathBuf>) -> Vec<String> {
        if changes.iter().any(|p| p.extension().is_some_and(|e| e == engine::blocks::palette::EXTENSION || e == "prefab")) {
            engine::blocks::build::reload(&mut self.world);
        }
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
            self.shared_files_changed(false);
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
            self.shared_files_changed(true);
        } else {
            self.shared_files_changed(false);
        }
        report
    }

    /// The document differs from the file on disk.
    pub fn is_dirty(&self) -> bool {
        if let Some(dirty) = self.shared_dirty() {
            return dirty;
        }
        self.removed || self.is_edited()
    }

    fn is_edited(&self) -> bool {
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
        if let Some(text) = self.shared_text() {
            return text.map(|text| (text, Vec::new()));
        }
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
        if self.is_shared() {
            return self.save_shared(&text);
        }
        let revision = match file_tx::save(&self.path, self.disk, text.as_bytes()) {
            Ok(revision) => revision,
            Err(e) => {
                self.conflict |= e.needs_review();
                return Err(e.to_string());
            }
        };
        self.disk = Some(revision);
        self.conflict = false;
        self.removed = false;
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
        // It is another document now.
        self.unshare();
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
        self.check_locks(&cmd)?;
        let state = self.history.state_id();
        let applied = self.history.apply(&mut self.world, cmd.clone()).map_err(|e| e.to_string())?;
        // Recording a command clears the redo stack: a prefab step that was undone and is now unreachable forgets its
        // file state too (its file was already deleted by the undo).
        if let Some(post) = self.prefab_pre.remove(&state) {
            self.prefab_steps.remove(&post);
        }
        let done = applied.resolved.clone().unwrap_or(cmd);
        // What is created while isolating belongs to the isolated set, or it would vanish at once.
        if let Some(isolated) = &mut self.isolated {
            spawned_ids(&done, isolated);
        }
        self.after_change();
        self.share_edit(Some(&done), &applied.changed);
        self.applied.push(done);
        Ok(applied.changed)
    }

    /// Applies one edit as its own undo step. Returns the nodes that changed (created ones first for a spawn).
    pub fn apply(&mut self, cmd: Command) -> Result<Vec<NodeId>, String> {
        self.next_step();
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
        self.next_step();
        self.run(cmd)
    }

    /// A new edit is a step of its own, except inside a script, whose edits fold into one.
    fn next_step(&mut self) {
        match &mut self.script {
            Some(script) if script.open => {}
            Some(script) => {
                script.open = true;
                self.history.begin_group(script.label.clone());
            }
            None => self.end_group(),
        }
    }

    /// Until [`SceneDocument::end_script`] every edit belongs to one undo step called `label`. Inside another script
    /// the outer one goes on, and `false` tells the caller not to end it; its step takes the label if it is still
    /// empty.
    pub fn begin_script(&mut self, label: &str) -> bool {
        if let Some(outer) = &mut self.script {
            if !outer.open {
                outer.label = label.to_owned();
            }
            return false;
        }
        self.script = Some(Script { label: label.to_owned(), state: self.history.state_id(), open: false });
        true
    }

    /// Ends the step; `true` = the script changed the scene.
    pub fn end_script(&mut self) -> bool {
        let Some(script) = self.script.take() else { return false };
        if script.open {
            self.end_group();
        }
        self.history.state_id() != script.state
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

    /// What undo would revert, in the user's language.
    pub fn undo_label(&self) -> Option<String> {
        self.history.undo_steps().last().map(|step| self.describe(step).caption())
    }

    /// What redo would bring back.
    pub fn redo_label(&self) -> Option<String> {
        self.history.redo_steps().last().map(|step| self.describe(step).caption())
    }

    /// Reverts the last step. `Ok(Some(label))` names what was undone; `Ok(None)` = nothing to undo.
    pub fn undo(&mut self) -> Result<Option<String>, String> {
        // Capture the entire group's inverse for live sync even if Ctrl+Z arrived before the agent went idle.
        self.end_group();
        if self.is_shared() {
            return self.undo_shared();
        }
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
        if self.is_shared() {
            return self.redo_shared();
        }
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
    pub(crate) fn unique_name(&mut self, base: &str) -> String {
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

    /// Import static geometry as authored nodes. Construct the complete subtree before
    /// spawning so a failed load cannot leave a partial model in the document.
    pub(crate) fn place_asset(&mut self, path: &str, position: Vec3, model: bool) -> Result<NodeId, String> {
        let file =
            super::inspector::checked_file(self.root(), path, &["glb", "gltf", "fbx", "blend", "png", "jpg", "jpeg", "webp", "hdr", "exr"])
                .ok_or_else(|| crate::i18n::t("studio.drop_file").to_owned())?;
        let stem = Path::new(&file).file_stem().and_then(|n| n.to_str()).unwrap_or("Asset");
        let name = self.unique_name(stem);
        let mut root = NodeDoc::named(&name);
        if model {
            let asset = self.world.assets.load_model(&file)?;
            let empty = || crate::i18n::t("studio.empty_model").to_owned();
            let data = self.world.assets.model(asset).ok_or_else(empty)?;
            let mut queue: Vec<_> = data.roots.iter().rev().map(|&i| (i, None)).collect();
            let mut seen = HashSet::new();
            let mut nodes = Vec::<(NodeDoc, Option<usize>)>::new();
            let mut parts = 0;
            while let Some((index, parent)) = queue.pop() {
                if !seen.insert(index) {
                    continue;
                }
                let source = data.nodes.get(index).ok_or_else(empty)?;
                let mut node = NodeDoc::named(&source.name);
                node.transform.position = source.translation;
                node.transform.rotation = source.rotation;
                node.transform.scale = source.scale;
                if let Some(mesh) = source.mesh.and_then(|m| data.meshes.get(m)) {
                    for (n, part) in mesh.iter().enumerate() {
                        let mut child = NodeDoc::named(&format!("{}.{n}", source.name));
                        let target = if n == 0 { &mut node } else { &mut child };
                        target.material = part.material;
                        target.mesh = Some(MeshState {
                            mesh: MeshDoc::from_source(self.world.assets.mesh_source(part.mesh).clone()),
                            lod: Vec::new(),
                        });
                        if n > 0 {
                            node.children.push(child);
                        }
                        parts += 1;
                    }
                }
                let here = nodes.len();
                queue.extend(source.children.iter().rev().map(|&i| (i, Some(here))));
                nodes.push((node, parent));
            }
            if parts == 0 {
                return Err(empty());
            }
            while let Some((mut node, parent)) = nodes.pop() {
                node.children.reverse();
                match parent {
                    Some(p) => nodes[p].0.children.push(node),
                    None => root.children.push(node),
                }
            }
            root.children.reverse();
        } else {
            let texture = self.world.assets.load_texture(&file)?;
            let aspect = self.world.assets.texture(texture).map_or(1., |image| image.width as f32 / image.height.max(1) as f32);
            root =
                NewNode::Mesh(MeshSource::Quad { width: aspect, height: 1., tile: None, cell: None, surface: false }).node(&name, position);
            root.material.texture = Some(texture);
        }
        root.transform.position = position;
        self.spawn(root, None, None)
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
                "'{}' is part of the prefab instance '{}': a scene file cannot {what} a prefab's node this way. \
                 Keep it inside the instance, or edit the prefab file",
                self.display_name(id),
                self.display_name(&root)
            )),
            _ => None,
        }
    }

    /// The name for messages: the node's name, or its id when it has none.
    /// A free game path for a prefab made from `id`: `prefabs/<name>.prefab`, numbered when that exists.
    pub fn suggest_prefab_path(&self, id: &NodeId, folder: &str) -> String {
        let folder = if folder.is_empty() { String::new() } else { format!("{}/", folder.trim_end_matches('/')) };
        let name = self.display_name(id);
        let stem: String =
            name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c.to_ascii_lowercase() } else { '_' }).collect();
        (1..)
            .map(|n| if n == 1 { format!("{folder}{stem}.prefab") } else { format!("{folder}{stem}_{n}.prefab") })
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
        let cmds: Vec<Command> = tops.iter().map(|n| Command::Delete { node: n.clone() }).collect();
        let first = self.display_name(&tops[0]);
        let before = self.world.scene.len();
        self.apply(Command::Batch(cmds))?;
        let removed = before.saturating_sub(self.world.scene.len());
        self.recent_deletion = Some((self.revision, std::time::Instant::now(), first, removed));
        Ok(tops.len())
    }

    /// Only expose Undo while the deletion is still the top operation.
    pub(super) fn recent_deletion(&self) -> Option<(&str, usize, std::time::Duration)> {
        let (revision, when, name, count) = self.recent_deletion.as_ref()?;
        if self.revision != *revision || !self.can_undo() {
            return None;
        }
        let remaining = std::time::Duration::from_secs(8).checked_sub(when.elapsed())?;
        Some((name, *count, remaining))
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
            // The instance itself, and every instance placed under a copied group.
            let nested: Vec<(NodeId, PrefabInstance)> =
                map.iter().filter_map(|(old, new)| Some((new.clone(), remap_instance(self.world.prefab_instance(old)?, &map)))).collect();
            for (root, instance) in nested {
                cmds.push(Command::Restore { node: root, state: ComponentState::Prefab(Some(instance)) });
            }
        }
        self.apply(Command::Batch(cmds))?;
        self.note("history.duplicated");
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
        let targets: Vec<&NodeId> = self.unlocked(ids)?.into_iter().filter(has).collect();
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
        for id in self.unlocked(ids)? {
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
        // The prefab's own place in the world is not part of it: instances say where they are. The capture runs in this
        // world, because texture and mesh handles mean nothing in another one.
        let place = std::mem::take(&mut self.world.scene[oid].transform);
        let mut file = engine::doc::capture_subtrees(&mut self.world, &[oid]);
        self.world.scene[oid].transform = place;
        if let Some(root) = file.nodes.first_mut() {
            root.parent = None;
        }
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
        self.note("history.prefab");
        self.prefab_steps.insert(post, PrefabStep { label, path, text, before, after, root: id.clone(), instance: inst });
        self.after_change();
        self.share_edit(None, &[]);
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

    /// The first mesh of a model file, and how many the file has.
    pub(crate) fn model_mesh(&mut self, file: &str) -> Result<(MeshSource, usize), String> {
        let empty = || crate::i18n::t("studio.empty_model").to_owned();
        let model = self.world.assets.load_model(file)?;
        let data = self.world.assets.model(model).ok_or_else(empty)?;
        let parts: Vec<_> = data.meshes.iter().flatten().map(|part| part.mesh).collect();
        let first = *parts.first().ok_or_else(empty)?;
        Ok((self.world.assets.mesh_source(first).clone(), parts.len()))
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

fn remap_instance(inst: &PrefabInstance, map: &HashMap<NodeId, NodeId>) -> PrefabInstance {
    PrefabInstance {
        path: inst.path.clone(),
        members: inst.members.iter().filter_map(|(p, w)| map.get(w).map(|n| (p.clone(), n.clone()))).collect(),
        replaced_components: inst
            .replaced_components
            .iter()
            .filter_map(|(id, names)| map.get(id).map(|new| (new.clone(), names.clone())))
            .collect(),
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

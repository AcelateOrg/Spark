//! `world.stream`: a streamed open world. A folder holds `world.toml` (cell size), `persistent.scene` (always loaded)
//! and `cell_X_Z.scene` files. The background thread reads, parses, expands and decodes a cell; the frame thread installs
//! its textures and instantiates at most `budget` cells per frame. Cells beyond `radius + 1` are unloaded, so a camera
//! moving along a border does not load/unload the same cell every frame.
//!
//! ```lua
//! world.stream({ folder = "world", radius = 2 })
//! world.on("cell_loaded", function(cell) print(cell.file) end)
//! ```
//!
//! Each cell's nodes live under one invisible root object, so unloading a cell is one subtree (and one `Scene::destroy`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, Table, Value};
use spark_core::assets::LevelAssets;
use spark_core::doc::{Environment, FileKind, FileNode, SceneFile, asset_path, instantiate, textures_in_use};
use spark_core::texture_import::{self, TextureMips};
use spark_core::vfs;
use spark_core::{CubemapId, ImageData, ModelId, ObjectId, StreamStats, TextureId, World};
use spark_scene::{CellGrid, FsLoader, WorldManifest, expand, load_scene};

use crate::convert::*;
use crate::types::Obj;

/// Folder a stream uses when `world.stream` names none.
pub(crate) const DEFAULT_FOLDER: &str = "world";
/// Radius in cells a stream uses when `world.stream` names none (a 5x5 square).
pub(crate) const DEFAULT_RADIUS: i32 = 2;
/// Cells instantiated per frame when `world.stream` names no `budget`.
pub(crate) const DEFAULT_BUDGET: usize = 1;
/// Outstanding requests for the current area. One background worker services them in order.
const MAX_INFLIGHT: usize = 2;
/// Finished cells waiting for the frame thread; beyond this the stream stops asking for more.
const MAX_READY: usize = 16;
/// Cap synchronous directory lookups too: radius 64 spans 16,641 possible files.
const MAX_LOOKUPS_PER_FRAME: usize = 64;
/// A cell stays loaded until it is this many cells beyond the radius (hysteresis).
const UNLOAD_MARGIN: i32 = 1;
/// Largest radius a script may ask for (a 129x129 square is already 16k cells).
const MAX_RADIUS: i32 = 64;
/// Largest number of cells a frame may instantiate (a script opt-in, not a default).
const MAX_BUDGET: usize = 64;

type SharedStream = Rc<RefCell<WorldStream>>;

#[derive(Clone, Debug, PartialEq)]
struct Config {
    folder: String,
    grid: CellGrid,
    radius: i32,
    budget: usize,
    /// An object that is followed instead of the camera.
    target: Option<ObjectId>,
}

struct LoadedCell {
    root: ObjectId,
}

/// Asset ids first created by a loaded cell. Unloading sweeps the ones no remaining object uses, so an asset shared by
/// two cells survives the first unload and goes when the last user does.
#[derive(Default)]
struct Owned {
    // A freed texture slot can be reused by an unrelated asset before the next sweep.
    textures: BTreeMap<TextureId, u64>,
    models: BTreeSet<ModelId>,
    cubemaps: BTreeSet<CubemapId>,
}

impl Owned {
    fn add(&mut self, created: LevelAssets, assets: &spark_core::Assets) {
        self.textures.extend(created.textures.into_iter().map(|id| (id, assets.texture_uid(id))));
        self.models.extend(created.models);
        self.cubemaps.extend(created.cubemaps);
    }

    fn return_to_level(&mut self, world: &mut World) {
        let surviving = std::mem::take(self);
        world.assets.keep_for_level(LevelAssets {
            textures: surviving.textures.into_iter().filter_map(|(id, uid)| (world.assets.texture_uid(id) == uid).then_some(id)).collect(),
            models: surviving.models.into_iter().collect(),
            cubemaps: surviving.cubemaps.into_iter().collect(),
        });
    }
}

// Do not put an unbounded history of teleports in a FIFO. The worker takes one task at a time
// from this small, replaceable queue; notifications coalesce into a single wake-up.
struct Worker {
    jobs: Arc<Mutex<VecDeque<Task>>>,
    wake: SyncSender<()>,
}

impl Worker {
    fn mailbox() -> (Self, Receiver<()>) {
        let (wake, rx) = mpsc::sync_channel(1);
        (Self { jobs: Arc::default(), wake }, rx)
    }
}

type CellResult = Result<Box<CellPayload>, String>;

// Every request owns a separate reply channel. Dropping A before a teleport both asks the
// decoder to stop and disconnects its reply, even if a new request for A already exists.
struct Request {
    cancelled: Arc<AtomicBool>,
    result: Receiver<CellResult>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Job {
    cell: (i32, i32),
    /// Game-relative path, e.g. `world/cell_1_-2.scene`.
    path: String,
    /// The game folder.
    root: PathBuf,
}

struct Task {
    job: Job,
    cancelled: Arc<AtomicBool>,
    reply: SyncSender<CellResult>,
}

impl Task {
    fn run(self) {
        let cancelled = || self.cancelled.load(Ordering::Relaxed);
        if cancelled() {
            return;
        }
        let result = load_cell(&self.job, &cancelled).map(Box::new);
        if !cancelled() {
            let _ = self.reply.try_send(result);
        }
    }
}

/// Textures decoded off the frame thread, by game-relative path.
type PreparedTextures = Vec<(String, ImageData, Option<TextureMips>)>;
/// Models decoded off the frame thread, by game-relative path.
type PreparedModels = Vec<(String, spark_core::assets::PreparedModelWithStreams)>;

/// A parsed cell, ready for the frame thread.
struct CellPayload {
    doc: SceneFile,
    textures: PreparedTextures,
    models: PreparedModels,
}

struct CellPlan {
    center: (i32, i32),
    radius: i32,
    ordered: Arc<[(i32, i32)]>,
}

#[derive(Default)]
struct WorldStream {
    config: Option<Config>,
    loaded: BTreeMap<(i32, i32), LoadedCell>,
    /// Cells whose worker has not answered yet.
    requested: BTreeMap<(i32, i32), Request>,
    /// Finished cells waiting for an instantiate slot.
    ready: BTreeMap<(i32, i32), CellPayload>,
    /// Only actual parse/instantiate failures last for the lifetime of the stream.
    failed: BTreeSet<(i32, i32)>,
    /// Missing coordinates in an open, sparse world are unbounded. Only cache nearby ones.
    empty: BTreeSet<(i32, i32)>,
    plan: Option<CellPlan>,
    worker: Option<Worker>,
    owned: Owned,
    // Inspect only the detached owners tracked during an unload, not the entire scene each frame.
    fading: Vec<ObjectId>,
}

// The stream is discovered by directory and coordinate, not by an authored reference to each cell.
// Missing packed cells must stay empty, even when a loose world from another game sits beside the executable.
fn has_stream_file(root: &Path, path: &str) -> bool {
    if let Some(pack) = vfs::mounted_pack(root) {
        return pack.contains(path);
    }
    vfs::jail(root, path).is_ok_and(|full| vfs::is_file(&full))
}

impl WorldStream {
    /// Configures or reconfigures the stream around `folder`. A different folder or cell size unloads every cell first.
    fn start(&mut self, world: &mut World, folder: String, radius: i32, budget: usize, target: Option<ObjectId>) -> Result<(), String> {
        if !(0..=MAX_RADIUS).contains(&radius) {
            return Err(format!("world.stream: radius must be between 0 and {MAX_RADIUS}, got {radius}"));
        }
        if !(1..=MAX_BUDGET).contains(&budget) {
            return Err(format!("world.stream: budget must be between 1 and {MAX_BUDGET} cells per frame, got {budget}"));
        }
        let folder = folder.replace('\\', "/");
        let folder = folder.trim_end_matches('/');
        if folder.is_empty() {
            return Err("world.stream: folder must name a folder, e.g. \"world\"".into());
        }
        if folder.starts_with('/') || folder.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
            return Err(format!("world.stream: folder must stay inside the game folder, got '{folder}'"));
        }
        let folder = folder.to_string();
        let root = &world.assets.root;
        let dir = vfs::jail(root, &folder).map_err(|e| format!("world.stream: {e}"))?;
        if cfg!(target_arch = "wasm32") {
            return Err("world.stream: background cell loading requires a desktop player".into());
        }
        let packed = vfs::mounted_pack(root);
        if !packed.map_or_else(|| dir.is_dir(), |pack| pack.contains_dir(&folder)) {
            return Err(format!("world.stream: '{folder}' is not a folder in the game"));
        }
        let manifest = if packed.is_some_and(|pack| !pack.contains(&format!("{folder}/{}", spark_scene::WORLD_MANIFEST_FILE))) {
            WorldManifest::default()
        } else {
            WorldManifest::load(&dir).map_err(|e| format!("world.stream: {e}"))?
        };
        let grid = manifest.grid();
        // Each job owns its input path. Switching folders can reuse the same thread.
        if self.worker.is_none() {
            self.worker = Some(spawn_worker()?);
        }
        if let Some(current) = &self.config
            && current.folder == folder
            && current.grid == grid
        {
            self.config = Some(Config { folder, grid, radius, budget, target });
            self.update_stats(world);
            return Ok(());
        }
        self.requested.clear();
        self.unload_all(world);
        if self.fading.is_empty() {
            self.owned.return_to_level(world);
        }
        self.failed.clear();
        self.empty.clear();
        self.plan = None;
        self.ready.clear();
        self.config = Some(Config { folder: folder.clone(), grid, radius, budget, target });
        if let Err(error) = self.load_persistent(world, &folder) {
            self.config = None;
            world.stream = StreamStats::default();
            return Err(error);
        }
        world.stream = StreamStats { active: true, folder, cell_size: grid.size(), radius, budget, ..StreamStats::default() };
        self.update_stats(world);
        Ok(())
    }

    fn load_persistent(&mut self, world: &mut World, folder: &str) -> Result<(), String> {
        let path = format!("{folder}/{}", spark_scene::PERSISTENT_SCENE);
        if !has_stream_file(&world.assets.root, &path) {
            return Ok(());
        }
        let mut files = FsLoader::new(world.assets.root.clone(), true);
        crate::untimed(|| {
            let file = files.read(&path).map_err(|e| format!("world.stream: {e}"))?;
            let expanded = expand(&file, &mut files, &|_| false).map_err(|e| format!("world.stream: {e}"))?;
            let loaded = load_scene(world, &expanded, &mut files.pinned(), false).map_err(|e| format!("world.stream: {e}"))?;
            for warning in loaded.warnings {
                log::warn!("world.stream: persistent.scene: {warning}");
            }
            Ok(())
        })
    }

    fn stop(&mut self, world: &mut World) {
        // Cancel reads now. Keep this Lua host's one worker idle until restart or host drop:
        // stop/start loops must not leave one detached decoder per trip.
        self.requested.clear();
        self.unload_all(world);
        self.config = None;
        self.ready.clear();
        self.failed.clear();
        self.empty.clear();
        self.plan = None;
        if self.fading.is_empty() {
            self.owned.return_to_level(world);
        }
        world.stream = StreamStats::default();
    }

    fn unload_all(&mut self, world: &mut World) {
        let cells: Vec<(i32, i32)> = self.loaded.keys().copied().collect();
        if cells.is_empty() {
            return;
        }
        for &cell in &cells {
            if let Some(loaded) = self.loaded.remove(&cell) {
                world.destroy_object(loaded.root);
            }
        }
        world.scene.sync_camera_from_node();
        // One sweep after the whole batch: `start`/`stop` reset the counters anyway.
        self.free_assets(world);
    }

    /// Where the stream is centered.
    fn center(&self, world: &World) -> (i32, i32) {
        let Some(config) = &self.config else { return (0, 0) };
        let position = match config.target {
            Some(target) => world.scene.get(target).map(|_| world.scene.world_position(target)),
            None => Some(world.scene.camera.position),
        };
        config.grid.cell_of(position.unwrap_or(world.scene.camera.position))
    }

    /// Cells that should be loaded now, nearest first (distance, then X, then Z: deterministic).
    fn wanted(&mut self, config: &Config, center: (i32, i32)) -> Arc<[(i32, i32)]> {
        if let Some(plan) = &self.plan
            && plan.center == center
            && plan.radius == config.radius
        {
            return Arc::clone(&plan.ordered);
        }
        let keep = config.radius + UNLOAD_MARGIN;
        self.empty.retain(|cell| config.grid.within(center, *cell, keep));
        let mut cells = Vec::new();
        for dx in -config.radius..=config.radius {
            for dz in -config.radius..=config.radius {
                let cell = (center.0.saturating_add(dx), center.1.saturating_add(dz));
                cells.push((CellGrid::distance(center, cell), cell.0, cell.1));
            }
        }
        cells.sort_unstable();
        cells.dedup(); // Extreme coordinates saturate at the i32 boundaries.
        let ordered: Arc<[_]> = cells.into_iter().map(|(_, x, z)| (x, z)).collect();
        self.plan = Some(CellPlan { center, radius: config.radius, ordered: Arc::clone(&ordered) });
        ordered
    }

    fn request_cell(&mut self, job: Job) -> bool {
        let Some(worker) = &self.worker else { return false };
        // Neither the decoder nor a full wake-up channel may stall the frame. On contention
        // leave this cell pending until the next pump, still ahead of more distant cells.
        let Ok(mut jobs) = worker.jobs.try_lock() else { return false };
        jobs.retain(|task| !task.cancelled.load(Ordering::Relaxed));
        if jobs.len() >= MAX_INFLIGHT {
            return false;
        }
        let cell = job.cell;
        let (reply, result) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        jobs.push_back(Task { job, cancelled: Arc::clone(&cancelled), reply });
        drop(jobs);
        if matches!(worker.wake.try_send(()), Err(TrySendError::Disconnected(_))) {
            self.worker = None;
            return false;
        }
        self.requested.insert(cell, Request { cancelled, result });
        true
    }

    fn pump(&mut self, world: &mut World, events: &mut Vec<(String, (i32, i32))>) {
        // This runs even after world.stop(). A final sweep releases the old image once
        // its last tail is gone; still shared assets pass to the level on shutdown.
        if self.fading.iter().any(|id| world.particles().get(*id).is_none_or(|e| e.count() == 0)) {
            self.free_assets(world);
            if self.config.is_none() && self.fading.is_empty() {
                self.owned.return_to_level(world);
            }
        }
        let Some(config) = self.config.clone() else { return };
        let center = self.center(world);
        let wanted_now = |cell| config.grid.within(center, cell, config.radius);
        // Decide what is relevant before accepting either payloads or errors. A superseded
        // request must not mark the coordinate as failed on a future trip back.
        self.requested.retain(|&cell, request| {
            if !wanted_now(cell) {
                return false;
            }
            let error = match request.result.try_recv() {
                Ok(Ok(payload)) => {
                    self.ready.insert(cell, *payload);
                    return false;
                }
                Ok(Err(error)) => error,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => "the loading thread stopped".into(),
            };
            self.failed.insert(cell);
            log::warn!("world.stream: cell ({}, {}): {error}", cell.0, cell.1);
            world.stream.errors += 1;
            false
        });
        let wanted = self.wanted(&config, center);
        let keep = config.radius + UNLOAD_MARGIN;
        // A `scene.load` or a script can destroy a cell root behind the stream's back: forget such cells (and their
        // assets) instead of counting objects that are gone; the cell is requested again if it is still wanted.
        let gone: Vec<(i32, i32)> =
            self.loaded.iter().filter(|(_, cell)| world.scene.get(cell.root).is_none()).map(|(key, _)| *key).collect();
        if !gone.is_empty() {
            for cell in gone {
                self.loaded.remove(&cell);
            }
            self.free_assets(world);
        }
        // Unload cells that fell out of the hysteresis band; one asset sweep for the whole batch.
        let stale: Vec<(i32, i32)> = self.loaded.keys().copied().filter(|c| !config.grid.within(center, *c, keep)).collect();
        if !stale.is_empty() {
            for &cell in &stale {
                if let Some(loaded) = self.loaded.remove(&cell) {
                    world.destroy_object(loaded.root);
                    world.stream.unloads += 1;
                }
                events.push(("cell_unloaded".into(), cell));
            }
            world.scene.sync_camera_from_node();
            self.free_assets(world);
        }
        // Finished cells that are no longer wanted are dropped (their textures were never installed).
        self.ready.retain(|&cell, _| wanted_now(cell));
        // Install at most `budget` cells this frame.
        let mut installed = 0usize;
        let mut remaining = config.budget;
        for &cell in wanted.iter() {
            if remaining == 0 {
                break;
            }
            let Some(payload) = self.ready.remove(&cell) else { continue };
            remaining -= 1; // A failed instantiate and its rollback cost work too.
            match instantiate_cell(world, cell, payload) {
                Ok((root, created, warnings)) => {
                    for warning in warnings {
                        log::warn!("world.stream: cell ({}, {}): {warning}", cell.0, cell.1);
                    }
                    self.owned.add(created, &world.assets);
                    self.loaded.insert(cell, LoadedCell { root });
                    world.stream.loads += 1;
                    installed += 1;
                    events.push(("cell_loaded".into(), cell));
                }
                Err(error) => {
                    self.failed.insert(cell);
                    log::warn!("world.stream: cell ({}, {}): {error}", cell.0, cell.1);
                    world.stream.errors += 1;
                }
            }
        }
        if installed > 0 {
            world.stream.max_cells_per_frame = world.stream.max_cells_per_frame.max(installed);
        }
        // Ask for what is missing, nearest first, but do not queue more than the frame thread can install.
        let mut lookups = 0;
        for &cell in wanted.iter() {
            if lookups >= MAX_LOOKUPS_PER_FRAME
                || self.requested.len() >= MAX_INFLIGHT
                || self.ready.len() + self.requested.len() >= MAX_READY
            {
                break;
            }
            if self.loaded.contains_key(&cell)
                || self.failed.contains(&cell)
                || self.empty.contains(&cell)
                || self.requested.contains_key(&cell)
                || self.ready.contains_key(&cell)
            {
                continue;
            }
            lookups += 1;
            let path = format!("{}/{}", config.folder, config.grid.file_name(cell));
            if !has_stream_file(&world.assets.root, &path) {
                // An empty cell is legal: a world need not be a full rectangle.
                self.empty.insert(cell);
                continue;
            }
            if !self.request_cell(Job { cell, path, root: world.assets.root.clone() }) {
                break;
            }
        }
        self.update_stats_from(world, &config, &wanted);
    }

    fn update_stats(&mut self, world: &mut World) {
        let Some(config) = self.config.clone() else {
            world.stream = StreamStats::default();
            return;
        };
        let center = self.center(world);
        let wanted = self.wanted(&config, center);
        self.update_stats_from(world, &config, &wanted);
    }

    fn update_stats_from(&self, world: &mut World, config: &Config, wanted: &[(i32, i32)]) {
        let pending = wanted
            .iter()
            .filter(|c| {
                !self.loaded.contains_key(c)
                    && !self.requested.contains_key(c)
                    && !self.ready.contains_key(c)
                    && !self.failed.contains(c)
                    && !self.empty.contains(c)
            })
            .count();
        let old = world.stream.clone();
        world.stream = StreamStats {
            active: true,
            folder: config.folder.clone(),
            cell_size: config.grid.size(),
            radius: config.radius,
            budget: config.budget,
            cells_loaded: self.loaded.len(),
            cells_loading: self.requested.len(),
            cells_pending: pending,
            loads: old.loads,
            unloads: old.unloads,
            errors: old.errors,
            max_cells_per_frame: old.max_cells_per_frame,
        };
    }

    /// Drops owned assets that no remaining object, sky or pinned handle uses.
    fn free_assets(&mut self, world: &mut World) {
        let mut used = textures_in_use(&world.scene);
        self.fading.clear();
        for (owner, texture) in world.particles().tail_textures(&world.scene) {
            if self.owned.textures.contains_key(&texture) || (!self.owned.models.is_empty() && world.assets.texture_is_embedded(texture)) {
                used.insert(texture);
                self.fading.push(owner);
            }
        }
        let sky = world.scene.sky.and_then(|s| s.cubemap);
        self.owned.models.retain(|&id| {
            world.assets.model(id).is_some()
                && (world.assets.model_is_pinned(id)
                    || world.assets.model_texture_in_use(id, &used)
                    || spark_core::animation::free_model(world, id).is_err())
        });
        self.owned.textures.retain(|&id, uid| {
            if world.assets.texture_uid(id) != *uid {
                return false;
            }
            if used.contains(&id) || world.assets.texture_is_pinned(id) || world.assets.texture_is_embedded(id) {
                return true;
            }
            world.assets.free_texture(id);
            false
        });
        self.owned.cubemaps.retain(|&id| {
            if sky == Some(id) || world.assets.cubemap_is_pinned(id) {
                return true;
            }
            world.assets.free_cubemap(id);
            false
        });
    }
}

fn spawn_worker() -> Result<Worker, String> {
    let (worker, wake) = Worker::mailbox();
    let jobs = Arc::clone(&worker.jobs);
    let spawned = std::thread::Builder::new().name("spark-world-stream".into()).spawn(move || {
        // Dropping the last sender wakes the idle worker on shutdown. No join on the frame thread.
        while wake.recv().is_ok() {
            loop {
                // Release the queue lock before any file access, decode or reply.
                let task = jobs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front();
                let Some(task) = task else { break };
                task.run();
            }
        }
    });
    spawned.map_err(|error| format!("world.stream: could not start the loading thread: {error}"))?;
    Ok(worker)
}

fn load_cell(job: &Job, cancelled: &dyn Fn() -> bool) -> Result<CellPayload, String> {
    let full = vfs::jail(&job.root, &job.path)?;
    let text = vfs::read_string(&full)?;
    if cancelled() {
        return Err("cell read cancelled".into());
    }
    let file = spark_scene::parse(&text).map_err(|e| e.to_string())?.file;
    if cancelled() {
        return Err("cell parse cancelled".into());
    }
    let mut files = FsLoader::new(job.root.clone(), true);
    let doc = expand(&file, &mut files, &|_| false).map_err(|e| e.to_string())?;
    let (textures, models) = decode_assets(&job.root, &doc, cancelled);
    Ok(CellPayload { doc, textures, models })
}

/// Best-effort asset decode off the frame thread: every plain material / emitter texture and every model a cell names.
/// A `guid:` reference is left for the instantiate step (resolving it needs the live asset cache).
fn decode_assets(root: &Path, doc: &SceneFile, cancelled: &dyn Fn() -> bool) -> (PreparedTextures, PreparedModels) {
    let mut texture_paths: BTreeSet<String> = BTreeSet::new();
    let mut model_paths: BTreeSet<String> = BTreeSet::new();
    for node in &doc.nodes {
        if cancelled() {
            break;
        }
        for (name, value) in &node.components {
            match name.as_str() {
                "material" => {
                    for field in spark_core::MATERIAL_ASSETS {
                        if let Some(path) = value.field(field).and_then(asset_path)
                            && !spark_core::is_guid_reference(path)
                            && !path.contains('#')
                        {
                            texture_paths.insert(path.to_string());
                        }
                    }
                }
                "particles" => {
                    if let Some(path) = value.field("texture").and_then(asset_path)
                        && !spark_core::is_guid_reference(path)
                        && !path.contains('#')
                    {
                        texture_paths.insert(path.to_string());
                    }
                }
                "mesh" => {
                    if let Some(path) = value.field("asset").and_then(asset_path)
                        && !spark_core::is_guid_reference(path)
                    {
                        model_paths.insert(path.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let mut textures = Vec::new();
    for path in texture_paths {
        if cancelled() {
            break;
        }
        let Ok(full) = vfs::jail(root, &path) else { continue };
        let Ok(bytes) = vfs::read(&full) else { continue };
        if cancelled() {
            break;
        }
        if let Ok((image, mips)) = texture_import::load(root, &full, &bytes) {
            textures.push((path, image, mips));
        }
    }
    let mut models = Vec::new();
    for path in model_paths {
        if cancelled() {
            break;
        }
        let Ok(full) = vfs::jail(root, &path) else { continue };
        let stamp = vfs::modified(&full);
        let Ok(bytes) = vfs::read(&full) else { continue };
        // The first cell can populate the shared model cache. Use the same VFS layer, dependency checks and
        // raw fallback as Model.load_async so subsequent spawns also see baked tangents and imported LODs.
        if let Ok(prepared) = spark_core::model_import::load_with_streams(root, full, stamp, &bytes, cancelled) {
            models.push((path, prepared));
        }
    }
    (textures, models)
}

fn instantiate_cell(world: &mut World, cell: (i32, i32), payload: CellPayload) -> Result<(ObjectId, LevelAssets, Vec<String>), String> {
    let mark = world.assets.mark();
    // Install the prepared images and models first: the instantiate step then finds them by path and does no decoding.
    for (path, image, mips) in payload.textures {
        let _ = world.assets.insert_prepared_texture(&path, image, mips);
    }
    for (path, prepared) in payload.models {
        // A model file that changed after the worker read it fails here; instantiate then loads it on the frame thread.
        let _ = world.assets.insert_prepared_model_with_streams(&path, prepared);
    }
    let root_id = world.fresh_node_id(&|_| false);
    let mut root = FileNode::new(root_id.clone());
    root.name = format!("cell {}_{}", cell.0, cell.1);
    let mut doc = SceneFile::new(FileKind::Scene);
    // Keep the environment of the world (`persistent.scene` owns it): a cell only adds objects.
    doc.environment = Environment::of(&world.scene);
    doc.nodes.push(root);
    doc.nodes.extend(payload.doc.nodes);
    // Top-level cell nodes become children of the cell root; nodes of the same cell keep their parent.
    for node in doc.nodes.iter_mut().skip(1) {
        if node.parent.is_none() {
            node.parent = Some(root_id.clone());
        }
    }
    match instantiate(&doc, world) {
        Ok(done) => {
            let root = world.find_node(&root_id).ok_or_else(|| format!("the cell root '{root_id}' was not created"))?;
            let created = world.assets.additions_since(mark);
            Ok((root, created, done.warnings))
        }
        Err(error) => {
            world.assets.rollback(mark);
            Err(error.to_string())
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Lua

fn shared(lua: &Lua) -> LuaResult<SharedStream> {
    if lua.app_data_ref::<SharedStream>().is_none() {
        lua.set_app_data::<SharedStream>(Rc::default());
    }
    lua.app_data_ref::<SharedStream>().map(|s| s.clone()).ok_or_else(|| rt("world: stream state is not available"))
}

fn cell_value(lua: &Lua, config: &Config, cell: (i32, i32)) -> LuaResult<Table> {
    let t = lua.create_table()?;
    t.set("x", cell.0)?;
    t.set("z", cell.1)?;
    t.set("file", format!("{}/{}", config.folder, config.grid.file_name(cell)))?;
    Ok(t)
}

struct Options {
    folder: String,
    radius: i32,
    budget: usize,
    target: Option<ObjectId>,
}

fn options(v: Option<Table>) -> LuaResult<Options> {
    let mut out = Options { folder: DEFAULT_FOLDER.into(), radius: DEFAULT_RADIUS, budget: DEFAULT_BUDGET, target: None };
    let Some(t) = v else { return Ok(out) };
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        match key.as_str() {
            "folder" => out.folder = to_str(&value, "world.stream option 'folder'")?,
            "radius" => {
                let n = to_num(&value, "world.stream option 'radius'")?;
                if n < 0.0 || n.fract() != 0.0 || n > MAX_RADIUS as f32 {
                    return Err(rt(format!("world.stream: radius must be a whole number in 0..{MAX_RADIUS}, got {n}")));
                }
                out.radius = n as i32;
            }
            "budget" => {
                let n = to_num(&value, "world.stream option 'budget'")?;
                if n < 1.0 || n.fract() != 0.0 || n > MAX_BUDGET as f32 {
                    return Err(rt(format!("world.stream: budget must be a whole number in 1..{MAX_BUDGET}, got {n}")));
                }
                out.budget = n as usize;
            }
            "target" => {
                out.target = match value {
                    Value::Nil => None,
                    Value::UserData(ud) => Some(ud.borrow::<Obj>().map_err(|_| rt("world.stream: target must be an object"))?.0),
                    other => {
                        return Err(rt(format!("world.stream: target must be an object, got {}", other.type_name())));
                    }
                };
            }
            _ => return Err(rt(format!("world.stream: unknown option '{key}' (allowed: folder, radius, budget, target)"))),
        }
    }
    Ok(out)
}

fn stream_call(lua: &Lua, opts: Option<Table>) -> LuaResult<()> {
    let options = options(opts)?;
    let state = shared(lua)?;
    with(lua, |world| {
        crate::convert::try_mut(&state, "world_stream")?
            .start(world, options.folder, options.radius, options.budget, options.target)
            .map_err(rt)
    })
}

fn stop_call(lua: &Lua) -> LuaResult<()> {
    let state = shared(lua)?;
    with(lua, |world| {
        crate::convert::try_mut(&state, "world_stream")?.stop(world);
        Ok(())
    })
}

fn cells_call(lua: &Lua) -> LuaResult<Table> {
    let state = shared(lua)?;
    let config = state.borrow().config.clone();
    let loaded: Vec<(i32, i32)> = state.borrow().loaded.keys().copied().collect();
    let out = lua.create_table_with_capacity(loaded.len(), 0)?;
    let Some(config) = config else { return Ok(out) };
    for (i, cell) in loaded.into_iter().enumerate() {
        out.set(i + 1, cell_value(lua, &config, cell)?)?;
    }
    Ok(out)
}

fn stats_call(lua: &Lua) -> LuaResult<Table> {
    let stats = with(lua, |world| Ok(world.stream.clone()))?;
    let t = lua.create_table()?;
    t.set("active", stats.active)?;
    t.set("folder", stats.folder)?;
    t.set("cell_size", stats.cell_size)?;
    t.set("radius", stats.radius)?;
    t.set("budget", stats.budget)?;
    t.set("cells_loaded", stats.cells_loaded)?;
    t.set("cells_loading", stats.cells_loading)?;
    t.set("cells_pending", stats.cells_pending)?;
    t.set("loads", stats.loads)?;
    t.set("unloads", stats.unloads)?;
    t.set("errors", stats.errors)?;
    t.set("max_cells_per_frame", stats.max_cells_per_frame)?;
    Ok(t)
}

fn on_call(lua: &Lua, (event, f, opts): (String, Function, Option<Table>)) -> LuaResult<crate::flow::LuaListener> {
    if event != "cell_loaded" && event != "cell_unloaded" {
        return Err(rt(format!("world.on: unknown event '{event}' (allowed: cell_loaded, cell_unloaded)")));
    }
    let opts = opts.map(Value::Table).unwrap_or(Value::Nil);
    crate::flow::listen(lua, &event, f, &opts, false, None)
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    lua.set_app_data::<SharedStream>(Rc::default());
    let ns = lua.create_table()?;
    ns.set("stream", lua.create_function(|lua, opts: Option<Table>| stream_call(lua, opts))?)?;
    ns.set("stop", lua.create_function(|lua, ()| stop_call(lua))?)?;
    ns.set("cells", lua.create_function(|lua, ()| cells_call(lua))?)?;
    ns.set("stats", lua.create_function(|lua, ()| stats_call(lua))?)?;
    ns.set("on", lua.create_function(on_call)?)?;
    g.set("world", ns)?;
    Ok(())
}

/// Once per frame: worker results, unloads, budgeted instantiation and new requests, then the cell events.
pub(crate) fn pump(lua: &Lua) -> LuaResult<()> {
    let Some(state) = lua.app_data_ref::<SharedStream>().map(|s| s.clone()) else { return Ok(()) };
    let mut events: Vec<(String, (i32, i32))> = Vec::new();
    with(lua, |world| {
        crate::convert::try_mut(&state, "world_stream")?.pump(world, &mut events);
        Ok(())
    })?;
    if events.is_empty() {
        return Ok(());
    }
    let config = state.borrow().config.clone();
    let Some(config) = config else { return Ok(()) };
    for (event, cell) in events {
        let value = Value::Table(cell_value(lua, &config, cell)?);
        crate::runtime::emit(lua, &event, mlua::MultiValue::from_vec(vec![value]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::particles::{self, ParticleSpec};

    #[test]
    fn teleport_replaces_inflight_cells_and_ignores_old_replies_on_return() {
        use std::fs;

        struct MapDir(PathBuf);
        impl Drop for MapDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        // Two distant islands, each with a centre and one neighbour to fill both in-flight slots.
        let stamp = spark_core::clock::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("spark-teleport-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let map = MapDir(root);
        let folder = map.0.join("world");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("world.toml"), "[world]\ncell_size = 20\n").unwrap();
        let write_scene = |id: &str, name: &str| {
            let scene = format!(
                "[scene]\nformat_version = 2\n[[node]]\nid = '{id}'\nname = '{name}'\n\
                 [node.mesh]\nprimitive = 'plane'\nwidth = 20\ndepth = 20\n"
            );
            fs::write(folder.join(format!("{id}.scene")), scene).unwrap();
        };
        write_scene("persistent", "Base");
        for cell in ["cell_0_0", "cell_0_1", "cell_6_6", "cell_6_5"] {
            write_scene(cell, "Ground");
        }

        // Drive the real mailbox by hand: hold one read across both teleports without sleeps.
        let mut world = World::new();
        world.assets.root = map.0.clone();
        let (worker, _wake) = Worker::mailbox();
        let jobs = Arc::clone(&worker.jobs);
        let mut stream = WorldStream { worker: Some(worker), ..Default::default() };
        stream.start(&mut world, "world".into(), 1, 1, None).unwrap();
        let grid = stream.config.as_ref().unwrap().grid;
        let mut events = Vec::new();
        let a = (0, 0);
        let b = (6, 6);
        world.scene.camera.position = grid.origin(a);
        stream.pump(&mut world, &mut events);
        let old = jobs.lock().unwrap().pop_front().unwrap();
        assert_eq!(old.job.cell, a);
        let stale = load_cell(&old.job, &|| false).unwrap();
        // An answer already sent but not polled also belongs to the old area.
        let neighbour = jobs.lock().unwrap().pop_front().unwrap();
        assert!(neighbour.reply.try_send(Err("late read".into())).is_ok());
        for cell in [b, a].into_iter().cycle().take(32) {
            world.scene.camera.position = grid.origin(cell);
            stream.pump(&mut world, &mut events);
            let pending = jobs.lock().unwrap();
            assert_eq!(pending.len(), MAX_INFLIGHT);
            assert_eq!(pending.front().unwrap().job.cell, cell);
            assert_eq!(world.stream.cells_loading, MAX_INFLIGHT);
        }
        assert!(old.cancelled.load(Ordering::Relaxed));
        assert!(matches!(old.reply.try_send(Ok(Box::new(stale))), Err(TrySendError::Disconnected(_))));
        assert_eq!(world.stream.errors, 0);
        assert!(events.is_empty());
        // Both replies land together. The new centre must win and budget=1 must hold.
        let batch = std::mem::take(&mut *jobs.lock().unwrap());
        for task in batch {
            task.run();
        }
        stream.pump(&mut world, &mut events);
        assert_eq!(events, vec![("cell_loaded".to_string(), a)]);
        assert!(world.scene.find("Ground").is_some());
        assert!(world.scene.find("Base").is_some());
        assert_eq!(stream.ready.len(), 1);
        stream.pump(&mut world, &mut events);
        assert_eq!(world.stream.loads, 2);
        assert_eq!(world.stream.max_cells_per_frame, 1);
        assert_eq!(world.stream.errors, 0);

        // A sparse landscape contains an unlimited number of missing coordinates.
        // Teleport far outside the authored map; neither the cache nor I/O per frame
        // should grow with distance travelled. Failed authored cells remain separate.
        stream.start(&mut world, "world".into(), 5, 1, None).unwrap();
        for jump in 1..=16 {
            world.scene.camera.position = grid.origin((1000 * jump, -1000));
            stream.pump(&mut world, &mut events);
            assert_eq!(stream.empty.len(), MAX_LOOKUPS_PER_FRAME);
            assert_eq!(world.stream.cells_pending, 121 - MAX_LOOKUPS_PER_FRAME);
        }
        let plan = Arc::clone(&stream.plan.as_ref().unwrap().ordered);
        stream.pump(&mut world, &mut events);
        assert!(Arc::ptr_eq(&plan, &stream.plan.as_ref().unwrap().ordered));
        assert_eq!(stream.empty.len(), 121);
        assert_eq!(world.stream.cells_pending, 0);
        stream.stop(&mut world);
        assert!(stream.empty.is_empty() && stream.plan.is_none());
        assert!(stream.requested.is_empty());
        assert!(jobs.lock().unwrap().iter().all(|task| task.cancelled.load(Ordering::Relaxed)));
        assert!(Arc::ptr_eq(&stream.worker.as_ref().unwrap().jobs, &jobs));
    }

    #[test]
    fn streamed_model_keeps_imported_lods_across_scene_save_and_reload() {
        use spark_core::{MeshSource, animation, doc, model_import};
        use std::fs;

        // A 4x4 grid (32 triangles), used by both parts of the deck. A deterministic reducer avoids a CLI dependency.
        const MODEL: &[u8] = br#"{
            "asset":{"version":"2.0"},"buffers":[{"uri":"deck.bin","byteLength":396}],
            "bufferViews":[{"buffer":0,"byteLength":300},{"buffer":0,"byteOffset":300,"byteLength":96}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":25,"type":"VEC3","min":[0,0,0],"max":[4,0,4]},
                         {"bufferView":1,"componentType":5121,"count":96,"type":"SCALAR"}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1},{"attributes":{"POSITION":0},"indices":1}]}],
            "nodes":[{"name":"Deck","mesh":0}],"scene":0,"scenes":[{"nodes":[0]}]
        }"#;
        let stamp = spark_core::clock::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("spark-cell-lod-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("art")).unwrap();
        let mut geometry = Vec::new();
        for index in 0..25 {
            geometry.extend([(index % 5) as f32, 0.0, (index / 5) as f32].into_iter().flat_map(f32::to_le_bytes));
        }
        for i in (0u8..20).filter(|i| i % 5 != 4) {
            geometry.extend([i, i + 5, i + 1, i + 1, i + 5, i + 6]);
        }
        let model = root.join("art/deck.gltf");
        let buffer = root.join("art/deck.bin");
        fs::write(&model, MODEL).unwrap();
        fs::write(&buffer, &geometry).unwrap();
        let job = Job { root: root.clone(), cell: (0, 0), path: "cell_0_0.scene".into() };
        fs::write(
            root.join(&job.path),
            "[scene]\nformat_version = 2\n[[node]]\nid = 'base'\nname = 'Anchor'\n[node.mesh]\nasset = 'art/deck.gltf'\nnode = 'Deck'\n",
        )
        .unwrap();
        let load = || load_cell(&job, &|| false).unwrap();
        assert_eq!(load().models[0].1.import_info().lod_levels, 0, "missing cache falls back to the source");

        let cache = model_import::cache_path(&root, &model).unwrap();
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let baked = model_import::compile(&model, MODEL, Some(|mesh, count, _| mesh.indices[..count].to_vec())).unwrap();
        fs::write(cache, baked).unwrap();
        let payload = load();
        assert_eq!(payload.models[0].1.import_info().lod_levels, 4);
        let mut world = World::new();
        world.assets.root = root.clone();
        instantiate_cell(&mut world, job.cell, payload).unwrap();
        // A later spawn must reuse the prepared model first installed by the streaming worker.
        let id = world.assets.load_model("art/deck.gltf").unwrap();
        animation::spawn_model(&mut world, id, None).unwrap();
        let text = spark_scene::to_string(&doc::capture(&mut world)).unwrap();
        let file = spark_scene::parse(&text).unwrap().file;
        let mut other = World::new();
        other.assets.root = root.clone();
        instantiate(&file, &mut other).unwrap();
        for (name, part) in [("Deck", 0), ("Deck.1", 1)] {
            let node = other.scene.find(name).unwrap();
            let lod = &other.scene[node].lod;
            assert_eq!(lod.len(), 2);
            assert!(matches!(other.assets.mesh_source(lod[1].1), MeshSource::AssetLod { primitive, level: 1, .. } if *primitive == part));
        }
        geometry[12..16].copy_from_slice(&0.75f32.to_le_bytes());
        fs::write(buffer, geometry).unwrap();
        assert_eq!(load().models[0].1.import_info().lod_levels, 0, "edited buffer invalidates the cache");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn destroying_a_parent_can_rescue_a_child_and_stopping_a_cell_skips_its_update() {
        use spark_core::Game;
        use std::fs;

        let stamp = spark_core::clock::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("spark-script-teardown-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("main.luau"),
            r#"
            function start()
                local carrier = group({name = "Carrier"})
                group({name = "First", parent = carrier}):attach_script("actor.luau")
                carrier:attach_script("actor.luau")
                group({name = "Kid", parent = carrier}):attach_script("actor.luau")
                group({name = "Cell"}):attach_script("actor.luau")
                local old = group({name = "Old"})
                old:attach_script("actor.luau")
                group({name = "OldChild", parent = old})
            end
            function update()
                local carrier = find("Carrier")
                if carrier then
                    carrier:destroy()
                    world.stop()
                end
            end
        "#,
        )
        .unwrap();
        fs::write(
            dir.join("actor.luau"),
            r#"
            local Actor = {}
            function Actor:start()
                self.originalName = self.object.name
                group({name = "start " .. self.originalName})
            end
            function Actor:update()
                group({name = "update " .. self.object.name})
            end
            function Actor:on_destroy()
                group({name = "destroy " .. self.originalName})
                if self.originalName == "Carrier" then
                    find("Kid"):set_parent(nil)
                    assert(not pcall(function() find("First").parent = nil end))
                elseif self.originalName == "Cell" then
                    assert(not self.object:exists())
                elseif self.originalName == "Old" then
                    assert(not pcall(function() find("OldChild").parent = nil end))
                end
            end
            return Actor
        "#,
        )
        .unwrap();
        let mut game = crate::ScriptGame::new(dir.join("main.luau"));
        let mut world = World::new();
        game.start(&mut world);
        // Seed the loaded cell without racing a worker. The script calls the real world.stop in global update.
        let root = world.scene.find("Cell").unwrap();
        game.run(&mut world, |lua| {
            shared(lua)?.borrow_mut().loaded.insert((0, 0), LoadedCell { root });
            Ok(())
        });
        game.update(&mut world, 0.016);
        game.late_update(&mut world, 0.016);
        game.update(&mut world, 0.016);
        assert!(game.error().is_none(), "{:?}", game.error());
        assert!(world.script_failures().is_empty(), "{:?}", world.script_failures());
        let count = |name: &str| world.scene.objects().filter(|(_, o)| o.name == name).count();
        assert_eq!((count("start Kid"), count("update Kid"), count("destroy Kid")), (1, 2, 0));
        assert_eq!((count("First"), count("destroy First")), (0, 1));
        assert_eq!((count("Cell"), count("update Cell"), count("destroy Cell")), (0, 0, 1));
        game.run(&mut world, |lua| {
            lua.load(r#"scene.restore("[scene]\nformat_version = 2\n[[node]]\nid = 'fresh'\nname = 'Fresh'\n")"#).exec()
        });
        assert!(game.error().is_none(), "{:?}", game.error());
        assert!(world.script_failures().is_empty(), "{:?}", world.script_failures());
        assert!(world.scene.find("Fresh").is_some());
        assert!(world.scene.find("OldChild").is_none());
        assert!(world.scene.find("destroy Kid").is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopping_with_a_fresh_burst_keeps_its_image_until_the_tail_expires() {
        let mut world = World::new();
        let texture = world.assets.add_texture(ImageData::solid(spark_core::Color::RED));
        let uid = world.assets.texture_uid(texture);
        let root = world.spawn_empty();
        let emitter = world.spawn_empty();
        world.scene.set_parent(emitter, Some(root)).unwrap();
        particles::attach(&mut world, emitter, ParticleSpec { texture: Some(texture), life: [0.2; 2], ..Default::default() });
        let mut stream = WorldStream::default();
        stream.loaded.insert((0, 0), LoadedCell { root });
        stream.owned.textures.insert(texture, uid);
        // The script bursts and stops in cell_loaded before a draw object exists.
        assert!(particles::burst(&mut world, emitter, 1));
        stream.stop(&mut world);
        assert_eq!(world.assets.texture_uid(texture), uid);
        particles::update(&mut world, 0.1);
        stream.pump(&mut world, &mut Vec::new());
        assert_eq!(world.assets.texture_uid(texture), uid);
        particles::update(&mut world, 0.2);
        stream.pump(&mut world, &mut Vec::new());
        assert_ne!(world.assets.texture_uid(texture), uid);
        assert!(stream.fading.is_empty());
    }
}

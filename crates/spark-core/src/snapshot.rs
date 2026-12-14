//! Snapshots of the simulation state: capture a frame, save it, put it back, and hash it.
//!
//! A [`Snapshot`] is the state of a [`World`] at one frame (RND-TIMETRAVEL). [`SnapshotRing`] keeps the last N of
//! them so a game can rewind; [`World::restore`] puts one back, and [`World::state_hash`] is the canonical hash of
//! the state, byte-identical to the CLI's `spark state-diff` hash of the same world (see `spark_core`'s
//! `state_text`: it reproduces `spark-cli`'s `replay::state_text` line for line).
//!
//! # What a snapshot holds
//!
//! - the scene: every slot with its generation (so an [`ObjectId`] taken before the snapshot resolves again and one
//!   taken after it does not), each object's name, transform, bounds, visibility, tags, script (path and props), node
//!   id, parent link, child order, root order, mesh and LOD list, material, body, 2D body, light, particle emitter spec, animator
//!   state machine, camera component, interpolation state and the transient flag; the free list; the script order
//!   (`scripted`, `script_seq`, `script_epoch`) and the camera node order; and the scene camera, sun, ambient,
//!   background, fog and sky;
//! - the world: [`Time`] (every field, including `frame` and `elapsed`), the 3D and 2D physics settings a game can
//!   set (enabled, gravity), and the widgets of the last two frames (what [`Ui::last_widgets`] reports, which the
//!   state hash reads).
//!
//! # What a snapshot does not hold
//!
//! None of this is simulation state, or none of it can be put back through a public API:
//!
//! - the Luau heap, its globals and the running object scripts (`spark-script` owns them: restoring does not rewind
//!   a script, and props are the values the script component started with, not what a script wrote at runtime);
//! - the audio backend and mixer, GPU resources, mesh/texture bytes and every other asset, the canvas of the current
//!   frame, the renderer's `in_view` (recomputed from the restored scene), the window settings, the input device
//!   state, the phase log of the running frame, the debug overlay and the quit/restart flags;
//! - the physics *runtime*: joints, layer pairs, layer bits, the collision backend and the bounded recent-collision
//!   event tail (an event tail of the last [`crate::physics::RECENT_COLLISIONS`] rows, not state);
//! - the particle emitters' runtime (their alive particles, random number state, fractional spawn debt and drawn
//!   mesh): [`crate::particles`] owns those privately. The emitter *spec*, including its `seed`, is in the object, so
//!   a restored world starts the same emitters again and the seed makes the same particles in every run; the drawn
//!   meshes are engine-made transient objects and are rebuilt on the next update;
//! - the animation runtime (`crate::animation::Animator`: which clip a spawned model plays and its weights); the
//!   authored animator component of an object is captured, the playing model instance is not;
//! - the level bookkeeping ([`World::level`]: the loaded scene files and their generation) and the reset counter
//!   ([`World::resets`]): they are recorded in the payload for tools, but `World` owns them privately with no setter,
//!   so `restore` leaves both alone;
//! - trail components, their samples and transient ribbons. Standalone lines belong to the receiving script:
//!   their handles and current points survive, and their ribbons are rebuilt on the next update;
//! - the prefab table and the node id generator's position. Node ids themselves are restored, and a fresh id still
//!   cannot equal a live one (the generator checks).
//!
//! Authored terrain checkpoints store the component and the current sculpted grid, not the
//! original image or transient handles. Restore regenerates the chunks and collider without
//! touching the source file. Script-created terrains stay live in the receiving world; they
//! aren't serialized and their scripts and grid edits don't rewind.
//!
//! # File layout
//!
//! 8 magic bytes (SPKSNAP and a NUL), the format as a little-endian u32, then the payload
//! as bincode 2 with serde and the standard configuration. The v1 payload is unchanged.
//! Version 2 adds authored terrain, v3 sparse animation layers and v4 independent fabric
//! colors/maps. Version 5 adds per-map sheen UV transforms. Write the oldest applicable version. All tables share one decode budget,
//! so a corrupt file cannot make the reader
//! allocate wildly, and every failure is a coded [`SnapshotError`] (never a panic): a snapshot from another engine
//! build is `SPK-1404`, an unreadable, truncated, oversized or corrupt one is `SPK-1405`. The codes live in one
//! helper so they can be swapped for dedicated ones later.

mod terrain;

use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::Path;

use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use spark_reflect::Value;
use spark_types::material::wire::SheenTable;

use crate::anim_graph::{AnimMachine, AnimMarker, BlendSample, BlendSpace, EventArg, MachineState, MachineTransition, StateLayer};
use crate::assets::{CubemapId, MeshId, TextureId};
use crate::camera::{Camera, CameraNode};
use crate::color::Color;
use crate::material::{Material, TextureTransform};
use crate::mesh::Aabb;
use crate::node_id::NodeId;
use crate::physics::{Body, BodyKind, ColliderPart, Shape};
use crate::physics2d::{Body2d, ColliderPart2d, Shape2d};
use crate::scene::{Fog, Interp, Light, LightKind, Object, ObjectId, ScriptComponent, Sky, Sun, Transform};
use crate::ui::{Rect, WidgetInfo, WidgetStyle};
use crate::world::World;

/// Schema name of a snapshot (the `spark.snapshot` family of formats).
pub const SCHEMA: &str = "spark.snapshot";

/// Only scenes with transformed fabric maps need v5. Preserve v1 through v4 otherwise.
pub const VERSION: u32 = 5;
const SHEEN_VERSION: u32 = 4;
const LAYERS_VERSION: u32 = 3;
const TERRAIN_VERSION: u32 = 2;
const LEGACY_VERSION: u32 = 1;

/// Snapshots a [`SnapshotRing::new`] of 0 keeps.
pub const DEFAULT_RING_CAPACITY: usize = 8;

/// Most snapshots a ring keeps (a larger capacity is clamped to it).
pub const MAX_RING_CAPACITY: usize = 64;

/// The eight bytes every snapshot file starts with.
const MAGIC: [u8; 8] = *b"SPKSNAP\0";

/// Magic, then the format version: [`ONE`] `u32` little-endian.
const HEADER_LEN: usize = MAGIC.len() + 4;

/// Largest snapshot accepted or written: 8 MiB. A corrupt header that claims more is refused before any read.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// A v2 file can name many empty slots quite cheaply. Bound expansion into full-size scene
/// objects before planning a restore. Legacy files keep their original acceptance rules.
const MAX_V2_SLOTS: usize = 65_536;

/// A restore advances the process-wide ObjectId allocator. Never let a file push it to the brink of
/// exhaustion: leave at least this many fresh handles for this and other scenes in the process.
const GENERATION_HEADROOM: u32 = 1 << 20;

/// Deepest script prop value a snapshot keeps; deeper values are stored as `none` (a script prop this deep does not
/// exist in practice, and a corrupt file must not recurse without a bound).
const MAX_VALUE_DEPTH: usize = 128;

/// Most nodes of one captured script prop value.
const MAX_VALUE_NODES: usize = 100_000;

/// The registered code of a snapshot taken by another engine build (`SPK-1404`). One place: swap both here.
const CODE_OTHER_BUILD: &str = "SPK-1404";

/// The registered code of an unreadable, truncated, oversized or corrupt snapshot (`SPK-1405`). One place.
const CODE_CORRUPT: &str = "SPK-1405";

/// Why a snapshot could not be read, saved or restored. `code` is the registered stable string the CLI and an agent
/// match on, and `message` starts with it: both are coded errors, never a panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotError {
    /// The registered code (`SPK-1404` for a snapshot of another build, `SPK-1405` for an unreadable or corrupt
    /// one).
    pub code: &'static str,
    /// Human message, starting with `code`.
    pub message: String,
}

impl SnapshotError {
    /// The snapshot was written by another engine build (format version or engine version): SPK-1404.
    fn other_build(message: impl Into<String>) -> Self {
        Self { code: CODE_OTHER_BUILD, message: format!("{CODE_OTHER_BUILD}: {}", message.into()) }
    }

    /// The bytes are not a snapshot this build can read: SPK-1405. Unreadable, truncated, oversized, bad magic,
    /// corrupt payload and IO errors all come through here.
    fn corrupt(message: impl Into<String>) -> Self {
        Self { code: CODE_CORRUPT, message: format!("{CODE_CORRUPT}: {}", message.into()) }
    }

    /// The registered code (the same string as `self.code`).
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// The human message, starting with the code.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SnapshotError {}

/// One captured state of a [`World`]: a frame, the engine build that wrote it and the payload itself.
#[derive(Debug, Clone)]
pub struct Snapshot {
    frame: u64,
    engine_version: String,
    objects: usize,
    payload: Payload,
    // Capture is infallible for API compatibility. A broken or over-budget terrain must not
    // silently become a terrain-free checkpoint, replace a file or evict a valid ring entry.
    terrains: Result<terrain::TerrainTable, SnapshotError>,
    // Local lifetimes, not simulation state. Neither wire data nor equality includes these leases.
    cloth: crate::assets::ClothCheckpoint,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.frame == other.frame
            && self.engine_version == other.engine_version
            && self.objects == other.objects
            && self.payload == other.payload
            && self.terrains == other.terrains
    }
}

impl Snapshot {
    /// The frame the snapshot was taken at ([`Time::frame`]).
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// The engine version that captured it.
    pub fn engine_version(&self) -> &str {
        &self.engine_version
    }

    /// The objects it holds (the scene's live, non-transient objects).
    pub fn objects(&self) -> usize {
        self.objects
    }

    /// The raw wire size including the header. Counting a ring's frames does not allocate a second payload.
    pub fn bytes(&self) -> usize {
        self.encoded_len().unwrap_or_default()
    }

    fn write_payload(&self, writer: impl bincode::enc::write::Writer) -> Result<u32, SnapshotError> {
        let terrains = self.terrains.as_ref().map_err(Clone::clone)?;
        let config = bincode::config::standard();
        // The v1 payload is a positional binary record. Keep it intact and write only the nonempty
        // overlays as a sparse side table, in deterministic slot and state order.
        let mut layers = Vec::new();
        let mut transforms = Vec::new();
        for (slot, entry) in self.payload.scene.slots.iter().enumerate() {
            let Some(object) = &entry.object else { continue };
            let uv = object.material.sheen_uv();
            if uv != [TextureTransform::IDENTITY; 2] {
                transforms.push((slot, uv));
            }
            if let Some(machine) = &object.animator {
                for (state, spec) in machine.states.iter().enumerate() {
                    if !spec.layers.is_empty() {
                        layers.push((slot, state, spec.layers.as_slice()));
                    }
                }
            }
        }
        let sheen = SheenTable::capture(
            self.payload.scene.slots.iter().enumerate().filter_map(|(slot, entry)| Some((slot, &entry.object.as_ref()?.material))),
        );
        let terrain = (!terrains.is_empty()).then_some(terrains);
        if !transforms.is_empty() {
            bincode::serde::encode_into_writer((&self.payload, terrain, layers, sheen, transforms), writer, config).map(|()| VERSION)
        } else if !sheen.is_empty() {
            bincode::serde::encode_into_writer((&self.payload, terrain, layers, sheen), writer, config).map(|()| SHEEN_VERSION)
        } else if !layers.is_empty() {
            bincode::serde::encode_into_writer((&self.payload, terrain, layers), writer, config).map(|()| LAYERS_VERSION)
        } else if terrains.is_empty() {
            bincode::serde::encode_into_writer(&self.payload, writer, config).map(|()| LEGACY_VERSION)
        } else {
            bincode::serde::encode_into_writer((&self.payload, terrains), writer, config).map(|()| TERRAIN_VERSION)
        }
        .map_err(|e| SnapshotError::corrupt(format!("cannot encode snapshot: {e}")))
    }

    fn encoded_len(&self) -> Result<usize, SnapshotError> {
        let mut size = bincode::enc::write::SizeWriter::default();
        self.write_payload(&mut size)?;
        Ok(HEADER_LEN + size.bytes_written)
    }

    /// The raw wire form, including snapshots too large for a file. Use [`Self::save`] for a loadable checkpoint.
    /// Returns an empty buffer on encoding failure; try_to_bytes reports the reason.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.try_to_bytes().unwrap_or_default()
    }

    /// The raw wire form with an explicit error when the world cannot be captured.
    pub fn try_to_bytes(&self) -> Result<Vec<u8>, SnapshotError> {
        let bytes = self.encode(usize::MAX)?;
        self.cloth.mark_exported();
        Ok(bytes)
    }

    fn encode(&self, limit: usize) -> Result<Vec<u8>, SnapshotError> {
        let len = self.encoded_len()?;
        if len > limit {
            return Err(SnapshotError::corrupt(format!(
                "snapshot of {len} bytes exceeds the {} MiB limit including the header",
                MAX_BYTES / (1024 * 1024)
            )));
        }
        let mut out = vec![0; len];
        out[..MAGIC.len()].copy_from_slice(&MAGIC);
        let version = self.write_payload(bincode::enc::write::SliceWriter::new(&mut out[HEADER_LEN..]))?;
        out[MAGIC.len()..HEADER_LEN].copy_from_slice(&version.to_le_bytes());
        Ok(out)
    }

    /// Reads a snapshot: magic, format version, engine version, then the size-limited payload. Every failure is a
    /// coded error.
    pub fn from_bytes(bytes: &[u8]) -> Result<Snapshot, SnapshotError> {
        if bytes.len() > MAX_BYTES {
            return Err(SnapshotError::corrupt(format!(
                "{} MiB is more than the {} MiB a snapshot can be",
                bytes.len() / (1024 * 1024),
                MAX_BYTES / (1024 * 1024)
            )));
        }
        if bytes.len() < HEADER_LEN {
            return Err(SnapshotError::corrupt(format!(
                "{} bytes is too short for a {SCHEMA} file (8 magic bytes and a version)",
                bytes.len()
            )));
        }
        if bytes[..MAGIC.len()] != MAGIC {
            return Err(SnapshotError::corrupt(format!("not a {SCHEMA} file: the magic bytes are not SPKSNAP")));
        }
        let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let body = &bytes[HEADER_LEN..];
        let config = bincode::config::standard().with_limit::<MAX_BYTES>();
        type Layers = Vec<(usize, usize, Vec<StateLayer>)>;
        type Transforms = Vec<(usize, [TextureTransform; 2])>;
        type FabricPayload = (Payload, Option<terrain::TerrainTable>, Layers, SheenTable);
        let decoded = match version {
            LEGACY_VERSION => bincode::serde::decode_from_slice::<Payload, _>(body, config)
                .map(|(payload, read)| ((payload, None, Vec::new(), SheenTable::default(), Vec::new()), read)),
            TERRAIN_VERSION => bincode::serde::borrow_decode_from_slice::<(Payload, terrain::TerrainTable), _>(body, config)
                .map(|((payload, terrains), read)| ((payload, Some(terrains), Vec::new(), SheenTable::default(), Vec::new()), read)),
            LAYERS_VERSION => bincode::serde::borrow_decode_from_slice::<(Payload, Option<terrain::TerrainTable>, Layers), _>(body, config)
                .map(|((payload, terrains, overlays), read)| ((payload, terrains, overlays, SheenTable::default(), Vec::new()), read)),
            SHEEN_VERSION => bincode::serde::borrow_decode_from_slice::<FabricPayload, _>(body, config)
                .map(|((payload, terrains, overlays, sheen), read)| ((payload, terrains, overlays, sheen, Vec::new()), read)),
            VERSION => bincode::serde::borrow_decode_from_slice::<(FabricPayload, Transforms), _>(body, config)
                .map(|(((payload, terrains, overlays, sheen), transforms), read)| ((payload, terrains, overlays, sheen, transforms), read)),
            _ => {
                return Err(SnapshotError::other_build(format!(
                    "a snapshot from a different Spark build: format version {version}, this build supports {LEGACY_VERSION} through {VERSION}; save a new snapshot"
                )));
            }
        };
        let ((mut payload, terrains, overlays, sheen, transforms), read) = decoded.map_err(|error| match error {
            bincode::error::DecodeError::LimitExceeded => {
                SnapshotError::corrupt(format!("decoded snapshot exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)))
            }
            _ => SnapshotError::corrupt("not a snapshot / corrupt: the payload does not decode"),
        })?;
        if read != bytes.len() - HEADER_LEN {
            return Err(SnapshotError::corrupt("trailing bytes after the snapshot payload"));
        }
        let this_build = env!("CARGO_PKG_VERSION");
        if payload.engine_version != this_build {
            return Err(SnapshotError::other_build(format!(
                "a snapshot from a different Spark build: it was taken by Spark {}, this build is {this_build}; save a new snapshot",
                payload.engine_version
            )));
        }
        let terrains = terrains.unwrap_or_default();
        if version == VERSION {
            if transforms.is_empty() {
                return Err(SnapshotError::corrupt("empty fabric UV table"));
            }
            let mut last = None;
            for (slot, uv) in transforms {
                if last.is_some_and(|prev| prev >= slot) || uv == [TextureTransform::IDENTITY; 2] || !uv.iter().all(|t| t.is_finite()) {
                    return Err(SnapshotError::corrupt("invalid or unordered fabric UV transforms"));
                }
                last = Some(slot);
                let object = payload
                    .scene
                    .slots
                    .get_mut(slot)
                    .and_then(|e| e.object.as_mut())
                    .ok_or_else(|| SnapshotError::corrupt("missing fabric UV owner"))?;
                [object.material.sheen_color_uv, object.material.sheen_roughness_uv] = uv;
            }
        }
        // A map may have been cleared while its authored UV mapping remains in the material.
        if version == SHEEN_VERSION || !sheen.is_empty() {
            sheen
                .restore(
                    payload
                        .scene
                        .slots
                        .iter_mut()
                        .enumerate()
                        .filter_map(|(slot, entry)| Some((slot, &mut entry.object.as_mut()?.material))),
                )
                .map_err(SnapshotError::corrupt)?;
        }
        if version >= LAYERS_VERSION {
            if (version == LAYERS_VERSION && overlays.is_empty()) || payload.scene.slots.len() > MAX_V2_SLOTS {
                return Err(SnapshotError::corrupt("invalid animation overlay table"));
            }
            let mut last = None;
            for (slot, state, layers) in overlays {
                if layers.is_empty() || last.is_some_and(|prev| prev >= (slot, state)) {
                    return Err(SnapshotError::corrupt("empty or unordered animation layers"));
                }
                last = Some((slot, state));
                let spec = payload
                    .scene
                    .slots
                    .get_mut(slot)
                    .and_then(|s| s.object.as_mut())
                    .and_then(|o| o.animator.as_mut())
                    .and_then(|machine| machine.states.get_mut(state))
                    .ok_or_else(|| SnapshotError::corrupt("animation layer refers to a missing owner or state"))?;
                spec.layers = layers;
            }
            for slot in &payload.scene.slots {
                if let Some(machine) = slot.object.as_ref().and_then(|o| o.animator.as_ref())
                    && machine.states.iter().any(|state| !state.layers.is_empty())
                {
                    anim_from_snap(machine).check().map_err(SnapshotError::corrupt)?;
                }
            }
        }
        if !terrains.is_empty() {
            // Validate references and the whole hierarchy before save can publish the file.
            terrains.plan(&payload)?;
        }
        let objects = payload.scene.slots.iter().filter(|slot| slot.object.is_some()).count();
        Ok(Snapshot {
            frame: payload.time.frame,
            engine_version: payload.engine_version.clone(),
            objects,
            payload,
            terrains: Ok(terrains),
            cloth: Default::default(),
        })
    }

    /// Atomically replaces `path` with a loadable snapshot and returns the number of bytes written.
    pub fn save(&self, path: &Path) -> Result<usize, SnapshotError> {
        let bytes = self.encode(MAX_BYTES)?;
        // The decoder charges variable-length integers at their full type size: even a file that fits on disk
        // can exceed its decode budget. Validate with the real reader before replacing the previous checkpoint.
        Self::from_bytes(&bytes)?;
        crate::file_tx::write_atomic(path, &bytes)
            .map_err(|error| SnapshotError::corrupt(format!("cannot write '{}': {error}", path.display())))?;
        self.cloth.mark_exported();
        Ok(bytes.len())
    }

    /// Reads the snapshot in `path`. Too small a file is a corrupt snapshot, not an empty one.
    pub fn load(path: &Path) -> Result<Snapshot, SnapshotError> {
        let metadata = std::fs::symlink_metadata(path)
            .map_err(|error| SnapshotError::corrupt(format!("cannot read '{}': {error}", path.display())))?;
        if !metadata.is_file() {
            return Err(SnapshotError::corrupt(format!("cannot read '{}': not a regular file", path.display())));
        }
        let size = metadata.len();
        if size > MAX_BYTES as u64 {
            return Err(SnapshotError::corrupt(format!(
                "'{}' is {} MiB, more than the {} MiB a snapshot can be",
                path.display(),
                size / (1024 * 1024),
                MAX_BYTES / (1024 * 1024)
            )));
        }
        // The file may grow between metadata and read. Bound the read itself as well.
        let mut bytes = Vec::with_capacity(size as usize);
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
            .map_err(|error| SnapshotError::corrupt(format!("cannot read '{}': {error}", path.display())))?;
        Snapshot::from_bytes(&bytes)
    }
}

/// The last snapshots of a run, oldest first. Capturing one more than the capacity evicts the oldest.
#[derive(Debug, Clone, Default)]
pub struct SnapshotRing {
    capacity: usize,
    snapshots: VecDeque<Snapshot>,
}

impl SnapshotRing {
    /// A ring of `capacity` snapshots: 0 means [`DEFAULT_RING_CAPACITY`] and more than [`MAX_RING_CAPACITY`] is
    /// clamped to it.
    pub fn new(capacity: usize) -> Self {
        let capacity = match capacity {
            0 => DEFAULT_RING_CAPACITY,
            n => n.min(MAX_RING_CAPACITY),
        };
        Self { capacity, snapshots: VecDeque::new() }
    }

    /// How many snapshots it holds at most.
    pub fn capacity(&self) -> usize {
        self.effective_capacity()
    }

    fn effective_capacity(&self) -> usize {
        if self.capacity == 0 { DEFAULT_RING_CAPACITY } else { self.capacity }
    }

    /// How many snapshots it holds now.
    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    /// True with no snapshot in it.
    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }

    /// Captures the world, evicts the oldest snapshot first when the ring is full, and returns how many bytes the
    /// new snapshot takes. Zero means capture failed; no good entry is evicted.
    pub fn capture(&mut self, world: &World) -> usize {
        let snapshot = world.snapshot();
        let bytes = snapshot.bytes();
        if bytes == 0 || (bytes > MAX_BYTES && snapshot.terrains.as_ref().is_ok_and(|t| !t.is_empty())) {
            return 0;
        }
        while self.snapshots.len() >= self.effective_capacity() {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back(snapshot);
        bytes
    }

    /// The frames it holds, oldest first.
    pub fn frames(&self) -> Vec<u64> {
        self.snapshots.iter().map(Snapshot::frame).collect()
    }

    /// The size of every snapshot it holds, oldest first.
    pub fn bytes(&self) -> Vec<usize> {
        self.snapshots.iter().map(Snapshot::bytes).collect()
    }

    /// The snapshot at `index` (0 = oldest).
    pub fn get(&self, index: usize) -> Option<&Snapshot> {
        self.snapshots.get(index)
    }

    /// The newest snapshot.
    pub fn latest(&self) -> Option<&Snapshot> {
        self.snapshots.back()
    }

    /// Restores the snapshot at `index` (0 = oldest) into the world.
    pub fn restore(&self, world: &mut World, index: usize) -> Result<(), SnapshotError> {
        let snapshot = self
            .snapshots
            .get(index)
            .ok_or_else(|| SnapshotError::corrupt(format!("no snapshot at index {index}: the ring holds {}", self.snapshots.len())))?;
        world.restore(snapshot)
    }

    /// What it holds, for a log line: `3/8 snapshots: frames [10, 11, 12], 0.62 MiB`.
    pub fn describe(&self) -> String {
        let frames = self.frames();
        let mib = self.bytes().iter().sum::<usize>() as f64 / (1024.0 * 1024.0);
        format!("{}/{} snapshots: frames {:?}, {mib:.2} MiB", self.snapshots.len(), self.effective_capacity(), frames)
    }
}

impl World {
    /// The state of this world now, ready to be saved or put back with [`World::restore`].
    pub fn snapshot(&self) -> Snapshot {
        let mut cloth = crate::assets::ClothCheckpoint::default();
        let payload = capture(self, &mut cloth);
        let objects = payload.scene.slots.iter().filter(|slot| slot.object.is_some()).count();
        let terrains = terrain::TerrainTable::capture(self, payload.scene.slots.len());
        Snapshot { frame: self.time.frame, engine_version: env!("CARGO_PKG_VERSION").to_string(), objects, payload, terrains, cloth }
    }

    /// Puts a snapshot back: the scene (objects at their old slots and generations, node ids, scripts, camera and
    /// environment), the clock, the physics settings and the widgets. Assets, input, render settings, the audio
    /// backend and the object scripts' own state are left alone; see the module doc for the full list.
    ///
    /// Idempotent: restoring the same snapshot twice is the same state, and it works on a world whose scene is not
    /// empty (the objects made after the snapshot go away). A snapshot that cannot be decoded into a consistent
    /// scene is a coded error and changes nothing.
    pub fn restore(&mut self, snapshot: &Snapshot) -> Result<(), SnapshotError> {
        let terrains = snapshot.terrains.as_ref().map_err(Clone::clone)?;
        let plan = terrains.plan(&snapshot.payload)?;
        if !self.terrain_rewind_fits(terrains.len(), plan.root_seq) {
            return Err(SnapshotError::corrupt("not enough handles for restored terrain helpers"));
        }
        apply_restore(self, &snapshot.payload, plan, terrains);
        Ok(())
    }

    /// The canonical text of the state: the `spark.state/1` lines `spark state-diff` hashes.
    pub fn state_text(&self) -> String {
        state_text(self)
    }

    /// The canonical hash of the state: SHA-256 of [`World::state_text`], as `sha256:<hex>`.
    pub fn state_hash(&self) -> String {
        let mut hash = crate::sha256::Sha256::new();
        hash.update(self.state_text().as_bytes());
        format!("sha256:{}", crate::sha256::hex(&hash.finalize()))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The canonical state text
// ---------------------------------------------------------------------------------------------------------------

/// The lines of the canonical state text, in the order `spark-cli`'s `replay::state_text` writes them for the same
/// world's inspect dump.
fn state_text(world: &World) -> String {
    let scene = &world.scene;
    let mut out = String::with_capacity(4096);
    out.push_str("spark.state/1\n");
    push_line(&mut out, "camera.position", &vec3_q(scene.camera.position));
    push_line(&mut out, "camera.forward", &vec3_q(scene.camera.forward()));
    // The dump prints the lens with fewer decimals than the number rule keeps (fov 2, ortho 3): quantize here the
    // way the dump does, so the hash does not see the digits the dump throws away.
    push_line(&mut out, "camera.fov", &num_q(quantize_small(scene.camera.fov, 2)));
    push_line(&mut out, "camera.ortho", &scene.camera.ortho.map_or_else(|| "-".to_string(), |value| num_q(quantize_small(value, 3))));
    let rows = scene.state_rows();
    let mut objects: Vec<String> = Vec::new();
    for (id, object) in scene.objects() {
        let row = rows.get(id.index() as usize).copied();
        objects.push(object_line(object, row));
    }
    objects.sort();
    push_line(&mut out, "objects", &objects.len().to_string());
    for line in &objects {
        out.push_str(line);
        out.push('\n');
    }
    push_line(&mut out, "time.frame", &world.time.frame.to_string());
    push_line(&mut out, "time.elapsed", &num_q64(world.time.elapsed));
    push_line(&mut out, "time.fixed_dt", &num_q(world.time.fixed_dt));
    push_line(&mut out, "time.scale", &num_q(world.time.scale));
    let physics = world.physics();
    push_line(&mut out, "physics.enabled", bool_q(physics.enabled));
    push_line(&mut out, "physics.gravity", &vec3_q(physics.gravity));
    let bodies = scene.objects().filter(|(_, object)| object.body.is_some()).count();
    push_line(&mut out, "physics.bodies", &bodies.to_string());
    push_line(&mut out, "physics2d.enabled", bool_q(world.physics2d.enabled));
    push_line(&mut out, "physics2d.gravity", &vec2_q(world.physics2d.gravity));
    let bodies2d = scene.objects().filter(|(_, object)| object.body2d.is_some()).count();
    push_line(&mut out, "physics2d.bodies", &bodies2d.to_string());
    let mut widgets: Vec<String> = Vec::new();
    for widget in world.ui.last_widgets() {
        widgets.push(format!(
            "ui\t{}\t{}\t{},{},{},{}\t{}",
            text_q(&widget.name),
            text_q(widget.kind),
            num_q(widget.rect.x),
            num_q(widget.rect.y),
            num_q(widget.rect.w),
            num_q(widget.rect.h),
            text_q(&widget.text)
        ));
    }
    widgets.sort();
    push_line(&mut out, "ui", &widgets.len().to_string());
    for line in &widgets {
        out.push_str(line);
        out.push('\n');
    }
    push_line(&mut out, "resources.meshes", &world.assets.mesh_count().to_string());
    push_line(&mut out, "resources.textures", &world.assets.texture_count().to_string());
    push_line(&mut out, "resources.cubemaps", &world.assets.cubemap_count().to_string());
    push_line(&mut out, "resources.shaders", &world.assets.shader_count().to_string());
    out
}

fn push_line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('\t');
    out.push_str(value);
    out.push('\n');
}

/// A value quantized to `decimals` first, the way the dump prints a number with fewer decimals than the hash
/// keeps.
fn quantize_small(value: f32, decimals: i32) -> f32 {
    let scale = 10f64.powi(decimals);
    ((f64::from(value) * scale).round() / scale) as f32
}

/// One object line, in the field order `replay::object_line` writes: identity, position, world position,
/// rotation in degrees, scale, effective visibility, in view, light, world bounds, body, 2D body, sorted tags,
/// script path. The world values come from [`Scene::state_rows`], which is the dump's own transform pass.
fn object_line(object: &Object, row: Option<(Vec3, Aabb, bool, Option<bool>)>) -> String {
    let identity = match object.node_id() {
        Some(node) => format!("node:{node}"),
        None if object.name.is_empty() => "name:".to_string(),
        None => format!("name:{}", object.name),
    };
    let body = match &object.body {
        Some(body) => format!("{},{}", body.kind.name(), vec3_q(body.velocity)),
        None => "-".to_string(),
    };
    let body2d = match &object.body2d {
        Some(body) => format!("{},{},{},{}", body.kind.name(), num_q(body.velocity.x), num_q(body.velocity.y), num_q(0.0)),
        None => "-".to_string(),
    };
    let (world_position, world_bounds, visible, in_view) = row.unwrap_or((Vec3::ZERO, Aabb::EMPTY, false, None));
    let bounds =
        if world_bounds.is_empty() { "-".to_string() } else { format!("{}-{}", vec3_q(world_bounds.min), vec3_q(world_bounds.max)) };
    let in_view = in_view.map_or_else(|| "-".to_string(), |view| bool_q(view).to_string());
    let mut tags: Vec<String> = object.tags().iter().map(|tag| text_q(tag)).collect();
    tags.sort();
    let script = object.script().map_or_else(String::new, |script| text_q(&script.path));
    let euler = object.euler();
    let rotation = Vec3::new(euler.x.to_degrees(), euler.y.to_degrees(), euler.z.to_degrees());
    format!(
        "object\t{identity}\t{}\t{}\t{}\t{}\t{}\t{in_view}\t{}\t{bounds}\t{body}\t{body2d}\t{}\t{script}",
        vec3_q(object.transform.position),
        vec3_q(world_position),
        vec3_q(rotation),
        vec3_q(object.transform.scale),
        bool_q(visible),
        bool_q(object.light.is_some()),
        tags.join(","),
    )
}

/// `true` / `false`, as the dump's JSON booleans print through the number rule.
fn bool_q(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// One number, quantized to the four decimals the dump prints and printed canonically: `-0` folds to `0`, a
/// non-finite value is `null` in the dump and therefore `-` here.
fn num_q(value: f32) -> String {
    num_q64(f64::from(value))
}

fn num_q64(value: f64) -> String {
    if !value.is_finite() {
        return "-".to_string();
    }
    let rounded = (value * 10_000.0).round() / 10_000.0;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{rounded:.4}")
}

fn vec3_q(value: Vec3) -> String {
    format!("{},{},{}", num_q(value.x), num_q(value.y), num_q(value.z))
}

fn vec2_q(value: Vec2) -> String {
    format!("{},{}", num_q(value.x), num_q(value.y))
}

/// A string with a backslash, a newline, a carriage return and a tab escaped, exactly as the hash defines it.
fn text_q(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// The payload
// ---------------------------------------------------------------------------------------------------------------

/// Everything a snapshot carries, in the wire order bincode writes: the engine version (checked on read), the
/// clock, the scene with its slots and environment, the physics settings and the widgets of the last two frames.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Payload {
    engine_version: String,
    time: TimeSnap,
    scene: SceneSnap,
    physics: PhysicsSnap,
    physics2d: Physics2dSnap,
    /// The widgets the snapshot frame itself drew (`Ui::visible_widgets`).
    ui_drawn: Vec<WidgetSnap>,
    /// The widgets of the frame before it (`Ui::last_widgets`: what the state hash reads).
    ui: Vec<WidgetSnap>,
    /// The loaded scene files ([`World::level`]). Recorded for tools; `restore` cannot put them back.
    level_files: Vec<String>,
    /// The level generation ([`World::level`]). Recorded for tools; `restore` cannot put it back.
    level_generation: u64,
    /// [`World::resets`]. Recorded for tools; `restore` cannot put it back.
    resets: u64,
}

/// [`Time`], every field.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct TimeSnap {
    dt: f32,
    unscaled_dt: f32,
    elapsed: f64,
    unscaled_elapsed: f64,
    frame: u64,
    fps: f32,
    scale: f32,
    fixed_dt: f32,
    max_fixed_steps: u32,
    fixed_accumulator: f32,
    max_frame_time: f32,
    resume_scale: f32,
}

/// The scene: its slots (with the generation each one holds), the free list, the ordering tables and the
/// environment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SceneSnap {
    slots: Vec<SlotSnap>,
    free: Vec<u32>,
    /// `(sequence number, ObjectId bits)`, in script order.
    scripted: Vec<(u64, u64)>,
    script_seq: u64,
    script_epoch: u64,
    camera_nodes: Vec<u64>,
    root_seq: u64,
    camera: CameraSnap,
    sun: SunSnap,
    ambient: Color,
    background: Color,
    fog: Option<FogSnap>,
    sky: Option<SkySnap>,
}

/// One scene slot: the generation it holds and the object in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SlotSnap {
    generation: u32,
    // A vacant slot can take only two bytes on disk. Keep it small in memory too.
    object: Option<Box<ObjectSnap>>,
}

/// One object, component by component.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ObjectSnap {
    name: String,
    position: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
    mesh: Option<u32>,
    lod: Vec<(f32, u32)>,
    #[serde(with = "spark_types::material::wire")]
    material: Material,
    visible: bool,
    body: Option<BodySnap>,
    body2d: Option<Body2dSnap>,
    light: Option<LightSnap>,
    emitter: Option<ParticleSnap>,
    animator: Option<AnimSnap>,
    script: Option<ScriptSnap>,
    camera: Option<CameraNodeSnap>,
    tags: Vec<String>,
    node_id: Option<String>,
    parent: Option<u64>,
    children: Vec<u64>,
    root_seq: u64,
    local_bounds: Aabb,
    interp: Option<InterpSnap>,
    transient: bool,
}

/// The script component: its path and the values of its props (the ones it started with).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ScriptSnap {
    path: String,
    props: Vec<(String, ValueSnap)>,
}

/// A script prop value as a flat tree: node 0 is the value and every child points forward, so decoding never
/// recurses and a corrupt file cannot overflow the stack.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
struct ValueSnap {
    nodes: Vec<ValueNode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum ValueNode {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Color([f32; 4]),
    Enum { variant: String, fields: Vec<(String, u32)> },
    List(Vec<u32>),
    Map(Vec<(String, u32)>),
    NodeRef(String),
    Asset(String),
    None,
}

/// [`Interp`]: the pose before and after the last fixed step.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct InterpSnap {
    prev_position: [f32; 3],
    prev_rotation: [f32; 4],
    position: [f32; 3],
    rotation: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct CameraSnap {
    position: [f32; 3],
    rotation: [f32; 4],
    fov: f32,
    near: f32,
    far: f32,
    ortho: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct SunSnap {
    direction: [f32; 3],
    color: Color,
    intensity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct FogSnap {
    color: Color,
    near: f32,
    far: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct SkySnap {
    top: Color,
    bottom: Color,
    cubemap: Option<u32>,
    blend: f32,
    lighting: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct PhysicsSnap {
    gravity: [f32; 3],
    enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Physics2dSnap {
    gravity: [f32; 2],
    enabled: bool,
}

/// [`BodyKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum KindSnap {
    Dynamic,
    Static,
    Kinematic,
}

impl KindSnap {
    fn of(kind: BodyKind) -> Self {
        match kind {
            BodyKind::Dynamic => KindSnap::Dynamic,
            BodyKind::Static => KindSnap::Static,
            BodyKind::Kinematic => KindSnap::Kinematic,
        }
    }

    fn back(self) -> BodyKind {
        match self {
            KindSnap::Dynamic => BodyKind::Dynamic,
            KindSnap::Static => BodyKind::Static,
            KindSnap::Kinematic => BodyKind::Kinematic,
        }
    }
}

/// [`Shape`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum ShapeSnap {
    Auto,
    Box { size: [f32; 3] },
    Sphere { radius: f32 },
    Capsule { radius: f32, height: f32 },
    Cylinder { radius: f32, height: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct ColliderSnap {
    shape: ShapeSnap,
    position: [f32; 3],
    rotation: [f32; 4],
}

/// The whole rigid body, including the velocities a physics step writes back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct BodySnap {
    kind: KindSnap,
    shape: ShapeSnap,
    colliders: Vec<ColliderSnap>,
    mass: Option<f32>,
    friction: f32,
    bounciness: f32,
    layer: String,
    sensor: bool,
    lock_rotation: bool,
    gravity_scale: f32,
    linear_damping: f32,
    angular_damping: f32,
    ccd: bool,
    velocity: [f32; 3],
    angular_velocity: [f32; 3],
    impulse: [f32; 3],
    torque_impulse: [f32; 3],
    force: [f32; 3],
}

/// [`Shape2d`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Shape2dSnap {
    Box { size: [f32; 2] },
    Circle { radius: f32 },
    Capsule { radius: f32, height: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Collider2dSnap {
    shape: Shape2dSnap,
    position: [f32; 2],
    rotation: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Body2dSnap {
    kind: KindSnap,
    shape: Shape2dSnap,
    colliders: Vec<Collider2dSnap>,
    mass: Option<f32>,
    friction: f32,
    bounciness: f32,
    layer: String,
    sensor: bool,
    lock_rotation: bool,
    gravity_scale: f32,
    linear_damping: f32,
    angular_damping: f32,
    ccd: bool,
    velocity: [f32; 2],
    angular_velocity: f32,
    impulse: [f32; 2],
    torque_impulse: f32,
    force: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum LightKindSnap {
    Point,
    Spot { angle: f32, softness: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct LightSnap {
    kind: LightKindSnap,
    color: Color,
    intensity: f32,
    range: f32,
    shadows: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum EmitSnap {
    Point,
    Sphere { radius: f32 },
    Box { size: [f32; 3] },
}

/// [`ParticleSpec`]: the emitter component, including the seed that makes its particles reproducible.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct ParticleSnap {
    rate: f32,
    life: [f32; 2],
    speed: [f32; 2],
    direction: [f32; 3],
    spread: f32,
    shape: EmitSnap,
    gravity: [f32; 3],
    drag: f32,
    size: [f32; 2],
    color: [Color; 2],
    spin: [f32; 2],
    blend: crate::material::BlendMode,
    texture: Option<u32>,
    grid: [u32; 2],
    local: bool,
    max: u32,
    duration: Option<f32>,
    seed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct CameraNodeSnap {
    fov: f32,
    near: f32,
    far: f32,
    ortho: Option<f32>,
    active: bool,
}

/// [`AnimMachine`]: the authored animator component of an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimSnap {
    initial: String,
    states: Vec<AnimStateSnap>,
    transitions: Vec<AnimTransitionSnap>,
    triggers: Vec<String>,
    events: Vec<AnimMarkerSnap>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimStateSnap {
    name: String,
    clip: Option<String>,
    blend: Option<AnimBlendSnap>,
    speed: f32,
    looping: bool,
    /// Separate v3 table; older payloads have no trailing state fields.
    #[serde(skip)]
    layers: Vec<StateLayer>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimBlendSnap {
    x: String,
    y: Option<String>,
    samples: Vec<AnimSampleSnap>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimSampleSnap {
    x: f32,
    y: f32,
    clip: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimTransitionSnap {
    from: Option<String>,
    to: String,
    when: Vec<String>,
    after: Option<f32>,
    fade: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimMarkerSnap {
    clip: String,
    time: f32,
    name: String,
    payload: Vec<AnimArgSnap>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AnimArgSnap {
    name: String,
    number: Option<f32>,
    text: Option<String>,
    flag: Option<bool>,
    vector: Option<[f32; 3]>,
}

/// A widget as it was drawn, with the style it resolved to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct WidgetSnap {
    id: u64,
    name: String,
    kind: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text: String,
    label: Option<String>,
    range: Option<(f32, f32, f32)>,
    style: WidgetStyleSnap,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct WidgetStyleSnap {
    name: String,
    background: Color,
    border: Color,
    text: Color,
    text_size: f32,
    pad: f32,
    gap: f32,
}

// ---------------------------------------------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------------------------------------------

fn capture(world: &World, cloth: &mut crate::assets::ClothCheckpoint) -> Payload {
    let slots = world.scene.take_slots();
    let mut out_slots = Vec::with_capacity(slots.slots.len());
    let mut out_free = slots.free.clone();
    for (index, (generation, object)) in slots.slots.iter().enumerate() {
        let captured = match object {
            // The engine's own particle meshes are transient: they are rebuilt from the emitter components.
            Some(object) if !object.transient => {
                cloth.retain(&world.assets, object);
                Some(Box::new(object_snap(object)))
            }
            Some(_) => {
                out_free.push(index as u32);
                None
            }
            None => None,
        };
        out_slots.push(SlotSnap { generation: *generation, object: captured });
    }
    let scene = SceneSnap {
        slots: out_slots,
        free: out_free,
        scripted: slots.scripted.iter().map(|(seq, id)| (*seq, id.to_bits())).collect(),
        script_seq: slots.script_seq,
        script_epoch: slots.script_epoch,
        camera_nodes: slots.camera_nodes.iter().map(|id| id.to_bits()).collect(),
        root_seq: slots.root_seq,
        camera: camera_snap(&world.scene.camera),
        sun: SunSnap {
            direction: world.scene.sun.direction.to_array(),
            color: world.scene.sun.color,
            intensity: world.scene.sun.intensity,
        },
        ambient: world.scene.ambient,
        background: world.scene.background,
        fog: world.scene.fog.map(|fog| FogSnap { color: fog.color, near: fog.near, far: fog.far }),
        sky: world.scene.sky.map(|sky| SkySnap {
            top: sky.top,
            bottom: sky.bottom,
            cubemap: sky.cubemap.map(|cubemap| cubemap.0),
            blend: sky.blend,
            lighting: sky.lighting,
        }),
    };
    let physics = world.physics();
    Payload {
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        time: time_snap(&world.time),
        scene,
        physics: PhysicsSnap { gravity: physics.gravity.to_array(), enabled: physics.enabled },
        physics2d: Physics2dSnap { gravity: world.physics2d.gravity.to_array(), enabled: world.physics2d.enabled },
        ui_drawn: world.ui.visible_widgets().iter().map(widget_snap).collect(),
        ui: world.ui.last_widgets().iter().map(widget_snap).collect(),
        level_files: world.level().files.clone(),
        level_generation: world.level().generation,
        resets: world.resets(),
    }
}

fn time_snap(time: &crate::time::Time) -> TimeSnap {
    TimeSnap {
        dt: time.dt,
        unscaled_dt: time.unscaled_dt,
        elapsed: time.elapsed,
        unscaled_elapsed: time.unscaled_elapsed,
        frame: time.frame,
        fps: time.fps,
        scale: time.scale,
        fixed_dt: time.fixed_dt,
        max_fixed_steps: time.max_fixed_steps,
        fixed_accumulator: time.fixed_accumulator,
        max_frame_time: time.max_frame_time,
        resume_scale: time.resume_scale,
    }
}

fn time_from_snap(snap: &TimeSnap) -> crate::time::Time {
    crate::time::Time {
        dt: snap.dt,
        unscaled_dt: snap.unscaled_dt,
        elapsed: snap.elapsed,
        unscaled_elapsed: snap.unscaled_elapsed,
        frame: snap.frame,
        fps: snap.fps,
        scale: snap.scale,
        fixed_dt: snap.fixed_dt,
        max_fixed_steps: snap.max_fixed_steps,
        fixed_accumulator: snap.fixed_accumulator,
        max_frame_time: snap.max_frame_time,
        resume_scale: snap.resume_scale,
    }
}

fn camera_snap(camera: &Camera) -> CameraSnap {
    CameraSnap {
        position: camera.position.to_array(),
        rotation: camera.rotation.to_array(),
        fov: camera.fov,
        near: camera.near,
        far: camera.far,
        ortho: camera.ortho,
    }
}

fn camera_from_snap(snap: &CameraSnap) -> Camera {
    Camera {
        position: Vec3::from_array(snap.position),
        rotation: Quat::from_array(snap.rotation),
        fov: snap.fov,
        near: snap.near,
        far: snap.far,
        ortho: snap.ortho,
    }
}

fn object_snap(object: &Object) -> ObjectSnap {
    ObjectSnap {
        name: object.name.clone(),
        position: object.transform.position.to_array(),
        rotation: object.transform.rotation.to_array(),
        scale: object.transform.scale.to_array(),
        mesh: object.mesh.map(|mesh| mesh.0),
        lod: object.lod.iter().map(|(distance, mesh)| (*distance, mesh.0)).collect(),
        material: object.material,
        visible: object.visible,
        body: object.body.as_ref().map(body_snap),
        body2d: object.body2d.as_ref().map(body2d_snap),
        light: object.light.as_ref().map(light_snap),
        emitter: object.emitter.as_ref().map(particle_snap),
        animator: object.animator.as_ref().map(anim_snap),
        script: object.script.as_ref().map(|script| ScriptSnap {
            path: script.path.clone(),
            props: script.props.iter().map(|(key, value)| (key.clone(), value_snap(value))).collect(),
        }),
        camera: object.camera.as_ref().map(camera_node_snap),
        tags: object.tags.clone(),
        node_id: object.node_id.as_ref().map(|node| node.as_str().to_string()),
        parent: object.parent.map(|parent| parent.to_bits()),
        children: object.children.iter().map(|child| child.to_bits()).collect(),
        root_seq: object.root_seq,
        local_bounds: object.local_bounds,
        interp: object.interp.map(|interp| InterpSnap {
            prev_position: interp.prev_position.to_array(),
            prev_rotation: interp.prev_rotation.to_array(),
            position: interp.position.to_array(),
            rotation: interp.rotation.to_array(),
        }),
        transient: object.transient,
    }
}

fn object_from_snap(snap: &ObjectSnap) -> Result<Object, SnapshotError> {
    let mut object = Object::empty();
    object.name = snap.name.clone();
    object.transform = Transform {
        position: Vec3::from_array(snap.position),
        rotation: Quat::from_array(snap.rotation),
        scale: Vec3::from_array(snap.scale),
    };
    object.mesh = snap.mesh.map(MeshId);
    object.lod = snap.lod.iter().map(|(distance, mesh)| (*distance, MeshId(*mesh))).collect();
    object.material = snap.material;
    object.visible = snap.visible;
    object.body = snap.body.as_ref().map(body_from_snap);
    object.body2d = snap.body2d.as_ref().map(body2d_from_snap);
    object.light = snap.light.as_ref().map(light_from_snap);
    object.emitter = snap.emitter.as_ref().map(particle_from_snap);
    object.animator = snap.animator.as_ref().map(anim_from_snap);
    object.script = match &snap.script {
        Some(script) => Some(ScriptComponent {
            path: script.path.clone(),
            props: script
                .props
                .iter()
                .map(|(key, value)| Ok((key.clone(), value_from_snap(value)?)))
                .collect::<Result<Vec<_>, SnapshotError>>()?,
        }),
        None => None,
    };
    object.camera = snap.camera.as_ref().map(camera_node_from_snap);
    object.tags = snap.tags.clone();
    // The node id is bound by `World::bind_node` once the slots are in; the parent and child links are resolved
    // below, against the whole slot set (see `plan_restore`).
    object.node_id = None;
    object.parent = snap.parent.map(ObjectId::from_bits);
    object.children.clear();
    object.root_seq = snap.root_seq;
    object.local_bounds = snap.local_bounds;
    object.interp = snap.interp.map(|interp| Interp {
        prev_position: Vec3::from_array(interp.prev_position),
        prev_rotation: Quat::from_array(interp.prev_rotation),
        position: Vec3::from_array(interp.position),
        rotation: Quat::from_array(interp.rotation),
    });
    object.transient = snap.transient;
    Ok(object)
}

fn body_snap(body: &Body) -> BodySnap {
    BodySnap {
        kind: KindSnap::of(body.kind),
        shape: shape_snap(body.shape),
        colliders: body
            .colliders
            .iter()
            .map(|part| ColliderSnap {
                shape: shape_snap(part.shape),
                position: part.position.to_array(),
                rotation: part.rotation.to_array(),
            })
            .collect(),
        mass: body.mass,
        friction: body.friction,
        bounciness: body.bounciness,
        layer: body.layer.clone(),
        sensor: body.sensor,
        lock_rotation: body.lock_rotation,
        gravity_scale: body.gravity_scale,
        linear_damping: body.linear_damping,
        angular_damping: body.angular_damping,
        ccd: body.ccd,
        velocity: body.velocity.to_array(),
        angular_velocity: body.angular_velocity.to_array(),
        impulse: body.impulse.to_array(),
        torque_impulse: body.torque_impulse.to_array(),
        force: body.force.to_array(),
    }
}

fn body_from_snap(snap: &BodySnap) -> Body {
    Body {
        kind: snap.kind.back(),
        shape: shape_from_snap(snap.shape),
        colliders: snap
            .colliders
            .iter()
            .map(|part| ColliderPart {
                shape: shape_from_snap(part.shape),
                position: Vec3::from_array(part.position),
                rotation: Quat::from_array(part.rotation),
            })
            .collect(),
        mass: snap.mass,
        friction: snap.friction,
        bounciness: snap.bounciness,
        layer: snap.layer.clone(),
        sensor: snap.sensor,
        lock_rotation: snap.lock_rotation,
        gravity_scale: snap.gravity_scale,
        linear_damping: snap.linear_damping,
        angular_damping: snap.angular_damping,
        ccd: snap.ccd,
        velocity: Vec3::from_array(snap.velocity),
        angular_velocity: Vec3::from_array(snap.angular_velocity),
        impulse: Vec3::from_array(snap.impulse),
        torque_impulse: Vec3::from_array(snap.torque_impulse),
        force: Vec3::from_array(snap.force),
        // Written by the next physics step from the volume the body is in; a snapshot does not restore a wet body.
        in_water: 0.0,
    }
}

fn shape_snap(shape: Shape) -> ShapeSnap {
    match shape {
        Shape::Auto => ShapeSnap::Auto,
        Shape::Box { size } => ShapeSnap::Box { size: size.to_array() },
        Shape::Sphere { radius } => ShapeSnap::Sphere { radius },
        Shape::Capsule { radius, height } => ShapeSnap::Capsule { radius, height },
        Shape::Cylinder { radius, height } => ShapeSnap::Cylinder { radius, height },
    }
}

fn shape_from_snap(snap: ShapeSnap) -> Shape {
    match snap {
        ShapeSnap::Auto => Shape::Auto,
        ShapeSnap::Box { size } => Shape::Box { size: Vec3::from_array(size) },
        ShapeSnap::Sphere { radius } => Shape::Sphere { radius },
        ShapeSnap::Capsule { radius, height } => Shape::Capsule { radius, height },
        ShapeSnap::Cylinder { radius, height } => Shape::Cylinder { radius, height },
    }
}

fn body2d_snap(body: &Body2d) -> Body2dSnap {
    Body2dSnap {
        kind: KindSnap::of(body.kind),
        shape: shape2d_snap(body.shape),
        colliders: body
            .colliders
            .iter()
            .map(|part| Collider2dSnap { shape: shape2d_snap(part.shape), position: part.position.to_array(), rotation: part.rotation })
            .collect(),
        mass: body.mass,
        friction: body.friction,
        bounciness: body.bounciness,
        layer: body.layer.clone(),
        sensor: body.sensor,
        lock_rotation: body.lock_rotation,
        gravity_scale: body.gravity_scale,
        linear_damping: body.linear_damping,
        angular_damping: body.angular_damping,
        ccd: body.ccd,
        velocity: body.velocity.to_array(),
        angular_velocity: body.angular_velocity,
        impulse: body.impulse.to_array(),
        torque_impulse: body.torque_impulse,
        force: body.force.to_array(),
    }
}

fn body2d_from_snap(snap: &Body2dSnap) -> Body2d {
    Body2d {
        kind: snap.kind.back(),
        shape: shape2d_from_snap(snap.shape),
        colliders: snap
            .colliders
            .iter()
            .map(|part| ColliderPart2d {
                shape: shape2d_from_snap(part.shape),
                position: Vec2::from_array(part.position),
                rotation: part.rotation,
            })
            .collect(),
        mass: snap.mass,
        friction: snap.friction,
        bounciness: snap.bounciness,
        layer: snap.layer.clone(),
        sensor: snap.sensor,
        lock_rotation: snap.lock_rotation,
        gravity_scale: snap.gravity_scale,
        linear_damping: snap.linear_damping,
        angular_damping: snap.angular_damping,
        ccd: snap.ccd,
        velocity: Vec2::from_array(snap.velocity),
        angular_velocity: snap.angular_velocity,
        impulse: Vec2::from_array(snap.impulse),
        torque_impulse: snap.torque_impulse,
        force: Vec2::from_array(snap.force),
    }
}

fn shape2d_snap(shape: Shape2d) -> Shape2dSnap {
    match shape {
        Shape2d::Box { size } => Shape2dSnap::Box { size: size.to_array() },
        Shape2d::Circle { radius } => Shape2dSnap::Circle { radius },
        Shape2d::Capsule { radius, height } => Shape2dSnap::Capsule { radius, height },
    }
}

fn shape2d_from_snap(snap: Shape2dSnap) -> Shape2d {
    match snap {
        Shape2dSnap::Box { size } => Shape2d::Box { size: Vec2::from_array(size) },
        Shape2dSnap::Circle { radius } => Shape2d::Circle { radius },
        Shape2dSnap::Capsule { radius, height } => Shape2d::Capsule { radius, height },
    }
}

fn light_snap(light: &Light) -> LightSnap {
    LightSnap {
        kind: match light.kind {
            LightKind::Point => LightKindSnap::Point,
            LightKind::Spot { angle, softness } => LightKindSnap::Spot { angle, softness },
        },
        color: light.color,
        intensity: light.intensity,
        range: light.range,
        shadows: light.shadows,
    }
}

fn light_from_snap(snap: &LightSnap) -> Light {
    Light {
        kind: match snap.kind {
            LightKindSnap::Point => LightKind::Point,
            LightKindSnap::Spot { angle, softness } => LightKind::Spot { angle, softness },
        },
        color: snap.color,
        intensity: snap.intensity,
        range: snap.range,
        shadows: snap.shadows,
    }
}

fn particle_snap(spec: &crate::particles::ParticleSpec) -> ParticleSnap {
    ParticleSnap {
        rate: spec.rate,
        life: spec.life,
        speed: spec.speed,
        direction: spec.direction.to_array(),
        spread: spec.spread,
        shape: match spec.shape {
            crate::particles::EmitShape::Point => EmitSnap::Point,
            crate::particles::EmitShape::Sphere { radius } => EmitSnap::Sphere { radius },
            crate::particles::EmitShape::Box { size } => EmitSnap::Box { size: size.to_array() },
        },
        gravity: spec.gravity.to_array(),
        drag: spec.drag,
        size: spec.size,
        color: spec.color,
        spin: spec.spin,
        blend: spec.blend,
        texture: spec.texture.map(|texture| texture.0),
        grid: spec.grid,
        local: spec.local,
        max: spec.max,
        duration: spec.duration,
        seed: spec.seed,
    }
}

fn particle_from_snap(snap: &ParticleSnap) -> crate::particles::ParticleSpec {
    crate::particles::ParticleSpec {
        rate: snap.rate,
        life: snap.life,
        speed: snap.speed,
        direction: Vec3::from_array(snap.direction),
        spread: snap.spread,
        shape: match snap.shape {
            EmitSnap::Point => crate::particles::EmitShape::Point,
            EmitSnap::Sphere { radius } => crate::particles::EmitShape::Sphere { radius },
            EmitSnap::Box { size } => crate::particles::EmitShape::Box { size: Vec3::from_array(size) },
        },
        gravity: Vec3::from_array(snap.gravity),
        drag: snap.drag,
        size: snap.size,
        color: snap.color,
        spin: snap.spin,
        blend: snap.blend,
        texture: snap.texture.map(TextureId),
        grid: snap.grid,
        local: snap.local,
        max: snap.max,
        duration: snap.duration,
        seed: snap.seed,
    }
}

fn camera_node_snap(node: &CameraNode) -> CameraNodeSnap {
    CameraNodeSnap { fov: node.fov, near: node.near, far: node.far, ortho: node.ortho, active: node.active }
}

fn camera_node_from_snap(snap: &CameraNodeSnap) -> CameraNode {
    CameraNode { fov: snap.fov, near: snap.near, far: snap.far, ortho: snap.ortho, active: snap.active }
}

fn anim_snap(machine: &AnimMachine) -> AnimSnap {
    AnimSnap {
        initial: machine.initial.clone(),
        states: machine
            .states
            .iter()
            .map(|state| AnimStateSnap {
                name: state.name.clone(),
                clip: state.clip.clone(),
                blend: state.blend_space.as_ref().map(|blend| AnimBlendSnap {
                    x: blend.x.clone(),
                    y: blend.y.clone(),
                    samples: blend
                        .samples
                        .iter()
                        .map(|sample| AnimSampleSnap { x: sample.x, y: sample.y, clip: sample.clip.clone() })
                        .collect(),
                }),
                speed: state.speed,
                looping: state.looping,
                layers: state.layers.clone(),
            })
            .collect(),
        transitions: machine
            .transitions
            .iter()
            .map(|transition| AnimTransitionSnap {
                from: transition.from.clone(),
                to: transition.to.clone(),
                when: transition.when.clone(),
                after: transition.after,
                fade: transition.fade,
            })
            .collect(),
        triggers: machine.triggers.clone(),
        events: machine
            .events
            .iter()
            .map(|marker| AnimMarkerSnap {
                clip: marker.clip.clone(),
                time: marker.time,
                name: marker.name.clone(),
                payload: marker
                    .payload
                    .iter()
                    .map(|arg| AnimArgSnap {
                        name: arg.name.clone(),
                        number: arg.number,
                        text: arg.text.clone(),
                        flag: arg.flag,
                        vector: arg.vector.map(|vector| vector.to_array()),
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn anim_from_snap(snap: &AnimSnap) -> AnimMachine {
    AnimMachine {
        initial: snap.initial.clone(),
        states: snap
            .states
            .iter()
            .map(|state| MachineState {
                name: state.name.clone(),
                clip: state.clip.clone(),
                blend_space: state.blend.as_ref().map(|blend| BlendSpace {
                    x: blend.x.clone(),
                    y: blend.y.clone(),
                    samples: blend
                        .samples
                        .iter()
                        .map(|sample| BlendSample { x: sample.x, y: sample.y, clip: sample.clip.clone() })
                        .collect(),
                }),
                speed: state.speed,
                looping: state.looping,
                layers: state.layers.clone(),
            })
            .collect(),
        transitions: snap
            .transitions
            .iter()
            .map(|transition| MachineTransition {
                from: transition.from.clone(),
                to: transition.to.clone(),
                when: transition.when.clone(),
                after: transition.after,
                fade: transition.fade,
            })
            .collect(),
        triggers: snap.triggers.clone(),
        events: snap
            .events
            .iter()
            .map(|marker| AnimMarker {
                clip: marker.clip.clone(),
                time: marker.time,
                name: marker.name.clone(),
                payload: marker
                    .payload
                    .iter()
                    .map(|arg| EventArg {
                        name: arg.name.clone(),
                        number: arg.number,
                        text: arg.text.clone(),
                        flag: arg.flag,
                        vector: arg.vector.map(Vec3::from_array),
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn widget_snap(widget: &WidgetInfo) -> WidgetSnap {
    WidgetSnap {
        id: widget.id,
        name: widget.name.clone(),
        kind: widget.kind.to_string(),
        x: widget.rect.x,
        y: widget.rect.y,
        w: widget.rect.w,
        h: widget.rect.h,
        text: widget.text.clone(),
        label: widget.accessible_label.clone(),
        range: widget.range,
        style: WidgetStyleSnap {
            name: widget.style.name.clone(),
            background: widget.style.background,
            border: widget.style.border,
            text: widget.style.text,
            text_size: widget.style.text_size,
            pad: widget.style.pad,
            gap: widget.style.gap,
        },
    }
}

/// A recorded widget back. The engine only records the six kinds it draws, so a kind no draw call produced cannot
/// come back (see `crate::ui::widget_kind`) and the widget is dropped.
fn widget_from_snap(snap: &WidgetSnap) -> Option<WidgetInfo> {
    let kind = crate::ui::widget_kind(&snap.kind)?;
    Some(WidgetInfo {
        id: snap.id,
        name: snap.name.clone(),
        kind,
        rect: Rect::new(snap.x, snap.y, snap.w, snap.h),
        text: snap.text.clone(),
        accessible_label: snap.label.clone(),
        range: snap.range,
        style: WidgetStyle {
            name: snap.style.name.clone(),
            background: snap.style.background,
            border: snap.style.border,
            text: snap.style.text,
            text_size: snap.style.text_size,
            pad: snap.style.pad,
            gap: snap.style.gap,
        },
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Script prop values
// ---------------------------------------------------------------------------------------------------------------

fn value_snap(value: &Value) -> ValueSnap {
    let mut nodes = Vec::new();
    push_value(value, &mut nodes, 0);
    ValueSnap { nodes }
}

fn push_value(value: &Value, nodes: &mut Vec<ValueNode>, depth: usize) -> u32 {
    let index = nodes.len() as u32;
    if depth > MAX_VALUE_DEPTH || nodes.len() >= MAX_VALUE_NODES {
        nodes.push(ValueNode::None);
        return index;
    }
    nodes.push(ValueNode::None);
    let node = match value {
        Value::Bool(flag) => ValueNode::Bool(*flag),
        Value::Int(number) => ValueNode::Int(*number),
        Value::Float(number) => ValueNode::Float(*number),
        Value::Str(text) => ValueNode::Str(text.clone()),
        Value::Vec2(vector) => ValueNode::Vec2(*vector),
        Value::Vec3(vector) => ValueNode::Vec3(*vector),
        Value::Vec4(vector) => ValueNode::Vec4(*vector),
        Value::Color(color) => ValueNode::Color(*color),
        Value::Enum { variant, fields } => ValueNode::Enum {
            variant: variant.clone(),
            fields: fields.iter().map(|(key, value)| (key.clone(), push_value(value, nodes, depth + 1))).collect(),
        },
        Value::List(items) => ValueNode::List(items.iter().map(|item| push_value(item, nodes, depth + 1)).collect()),
        Value::Map(pairs) => ValueNode::Map(pairs.iter().map(|(key, value)| (key.clone(), push_value(value, nodes, depth + 1))).collect()),
        Value::NodeRef(node) => ValueNode::NodeRef(node.clone()),
        Value::Asset(path) => ValueNode::Asset(path.clone()),
        Value::None => ValueNode::None,
    };
    nodes[index as usize] = node;
    index
}

fn value_from_snap(snap: &ValueSnap) -> Result<Value, SnapshotError> {
    if snap.nodes.is_empty() {
        return Err(SnapshotError::corrupt("a script prop is empty"));
    }
    // push_value stores a tree in pre-order. Never let a forged DAG repeatedly expand an
    // earlier subtree during restore (v2 also preflights this step while loading).
    let mut next = 0;
    let value = value_at(snap, 0, 0, &mut next)?;
    if next != snap.nodes.len() {
        return Err(SnapshotError::corrupt("unreachable script prop nodes"));
    }
    Ok(value)
}

fn value_at(snap: &ValueSnap, index: u32, depth: usize, next: &mut usize) -> Result<Value, SnapshotError> {
    if index as usize != *next || *next >= MAX_VALUE_NODES {
        return Err(SnapshotError::corrupt("a script prop is not a bounded tree"));
    }
    *next += 1;
    if depth > MAX_VALUE_DEPTH {
        return Err(SnapshotError::corrupt("a script prop is nested deeper than a snapshot can read"));
    }
    let node = snap
        .nodes
        .get(index as usize)
        .ok_or_else(|| SnapshotError::corrupt(format!("a script prop points at node {index}, which is not in the snapshot")))?;
    Ok(match node {
        ValueNode::Bool(flag) => Value::Bool(*flag),
        ValueNode::Int(number) => Value::Int(*number),
        ValueNode::Float(number) => Value::Float(*number),
        ValueNode::Str(text) => Value::Str(text.clone()),
        ValueNode::Vec2(vector) => Value::Vec2(*vector),
        ValueNode::Vec3(vector) => Value::Vec3(*vector),
        ValueNode::Vec4(vector) => Value::Vec4(*vector),
        ValueNode::Color(color) => Value::Color(*color),
        ValueNode::Enum { variant, fields } => Value::Enum {
            variant: variant.clone(),
            fields: fields
                .iter()
                .map(|(key, child)| Ok((key.clone(), value_at(snap, *child, depth + 1, next)?)))
                .collect::<Result<Vec<_>, SnapshotError>>()?,
        },
        ValueNode::List(items) => {
            Value::List(items.iter().map(|item| value_at(snap, *item, depth + 1, next)).collect::<Result<Vec<_>, SnapshotError>>()?)
        }
        ValueNode::Map(pairs) => Value::Map(
            pairs
                .iter()
                .map(|(key, child)| Ok((key.clone(), value_at(snap, *child, depth + 1, next)?)))
                .collect::<Result<Vec<_>, SnapshotError>>()?,
        ),
        ValueNode::NodeRef(node) => Value::NodeRef(node.clone()),
        ValueNode::Asset(path) => Value::Asset(path.clone()),
        ValueNode::None => Value::None,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------------------------------------------

/// Everything a restore installs that can fail to build, so a corrupt snapshot leaves the world untouched.
struct RestorePlan {
    slots: Vec<(u32, Option<Object>)>,
    free: Vec<u32>,
    scripted: Vec<(u64, ObjectId)>,
    script_seq: u64,
    script_epoch: u64,
    camera_nodes: Vec<ObjectId>,
    root_seq: u64,
    nodes: Vec<(ObjectId, NodeId)>,
}

/// The slot index an id resolves to, if the snapshot holds that object at that generation.
fn resolve(slots: &[(u32, Option<Object>)], id: ObjectId) -> Option<usize> {
    let index = id.index() as usize;
    let (generation, object) = slots.get(index)?;
    (object.is_some() && *generation == id.generation()).then_some(index)
}

/// v1 stores both directions. Child order is attachment order, not slot order. An omitted transient
/// (e.g. a terrain mesh) leaves an empty slot of the same generation in the original free list.
fn restore_hierarchy(scene: &SceneSnap, slots: &mut [(u32, Option<Object>)], free: &[bool]) -> Result<(), SnapshotError> {
    let lookup = |id: ObjectId| {
        let index = id.index() as usize;
        scene
            .slots
            .get(index)
            .filter(|slot| slot.generation == id.generation() && (slot.object.is_some() || free[index]))
            .map(|slot| slot.object.as_ref())
            .ok_or_else(|| SnapshotError::corrupt(format!("invalid hierarchy reference {:#x}", id.to_bits())))
    };
    let mut listed = vec![false; slots.len()];
    for (index, ((_, object), slot)) in slots.iter_mut().zip(&scene.slots).enumerate() {
        let (Some(object), Some(snap)) = (object, &slot.object) else { continue };
        if let Some(parent) = object.parent
            && lookup(parent)?.is_none()
        {
            object.parent = None;
        }
        let id = ObjectId::from_raw(index as u32, slot.generation);
        for &bits in &snap.children {
            let child = ObjectId::from_bits(bits);
            let child_snap = lookup(child)?;
            if std::mem::replace(&mut listed[child.index() as usize], true) {
                return Err(SnapshotError::corrupt(format!("child {bits:#x} is listed more than once")));
            }
            let Some(child_snap) = child_snap else { continue };
            if child_snap.parent != Some(id.to_bits()) {
                return Err(SnapshotError::corrupt(format!("child {bits:#x} does not name object {index} as its parent")));
            }
            object.children.push(child);
        }
    }

    // Every non-root must occur exactly once. With those backlinks checked, anything unreachable
    // from a root belongs to a cycle or hangs off one. This remains linear even for deep scene trees.
    let mut stack = Vec::new();
    let mut remaining = 0usize;
    for (index, (_, object)) in slots.iter().enumerate() {
        let Some(object) = object else { continue };
        remaining += 1;
        if object.parent.is_none() {
            stack.push(index);
        } else if !listed[index] {
            return Err(SnapshotError::corrupt(format!("object {index} is missing from its parent's children")));
        }
    }
    while let Some(index) = stack.pop() {
        if let Some(object) = &slots[index].1 {
            remaining -= 1;
            stack.extend(object.children.iter().map(|child| child.index() as usize));
        }
    }
    if remaining != 0 {
        return Err(SnapshotError::corrupt("the parent links form a cycle"));
    }
    Ok(())
}

fn plan_restore(payload: &Payload) -> Result<RestorePlan, SnapshotError> {
    let scene = &payload.scene;
    let mut slots: Vec<(u32, Option<Object>)> = Vec::with_capacity(scene.slots.len());
    let mut nodes: Vec<(ObjectId, NodeId)> = Vec::new();
    let mut node_ids = HashSet::new();
    for (index, slot) in scene.slots.iter().enumerate() {
        if slot.generation >= u32::MAX - GENERATION_HEADROOM {
            return Err(SnapshotError::corrupt(format!("slot {index} would exhaust object generations")));
        }
        let object = match &slot.object {
            Some(snap) => {
                if let Some(name) = &snap.node_id {
                    let node = NodeId::new(name)
                        .or_else(|_| NodeId::path(name))
                        .map_err(|error| SnapshotError::corrupt(format!("object {index} has an invalid node id: {error}")))?;
                    if !node_ids.insert(name.as_str()) {
                        return Err(SnapshotError::corrupt(format!("object {index} has a duplicate node id")));
                    }
                    let id = ObjectId::from_raw(index as u32, slot.generation);
                    nodes.push((id, node));
                }
                Some(object_from_snap(snap)?)
            }
            None => None,
        };
        slots.push((slot.generation, object));
    }
    // Free slots: the captured order first, then whatever it did not name, so the next object takes a slot.
    let mut queued = vec![false; slots.len()];
    let mut free: Vec<u32> = Vec::with_capacity(slots.len());
    let is_free = |index: usize| scene.slots.get(index).is_some_and(|slot| slot.object.is_none());
    for index in &scene.free {
        let index = *index as usize;
        if is_free(index) && !queued[index] {
            queued[index] = true;
            free.push(index as u32);
        }
    }
    restore_hierarchy(scene, &mut slots, &queued)?;
    for (index, queued) in queued.iter_mut().enumerate() {
        if is_free(index) && !*queued {
            *queued = true;
            free.push(index as u32);
        }
    }
    let mut scripted = Vec::with_capacity(scene.scripted.len());
    for (seq, bits) in &scene.scripted {
        let id = ObjectId::from_bits(*bits);
        if resolve(&slots, id).is_some() {
            scripted.push((*seq, id));
        }
    }
    let camera_nodes: Vec<ObjectId> =
        scene.camera_nodes.iter().map(|bits| ObjectId::from_bits(*bits)).filter(|id| resolve(&slots, *id).is_some()).collect();
    Ok(RestorePlan {
        slots,
        free,
        scripted,
        script_seq: scene.script_seq,
        script_epoch: scene.script_epoch,
        camera_nodes,
        root_seq: scene.root_seq,
        nodes,
    })
}

fn apply_restore(world: &mut World, payload: &Payload, plan: RestorePlan, terrains: &terrain::TerrainTable) {
    // A validated rewind can restore identical object ids and level counters. Invalidate renderer
    // history only on success, without changing script handles, canonical state or the wire format.
    world.reflection_probes.invalidate_captures();
    let old_scene = (!world.terrains.is_empty()).then(|| std::mem::take(&mut world.scene));
    world.scene.put_slots(crate::scene::SceneSlots {
        slots: plan.slots,
        free: plan.free,
        scripted: plan.scripted,
        script_seq: plan.script_seq,
        script_epoch: plan.script_epoch,
        camera_nodes: plan.camera_nodes,
        root_seq: plan.root_seq,
    });
    crate::particles::after_restore(world);
    crate::trail::after_restore(world);
    world.path_followers.retain_live(&world.scene);
    if let Some(old) = old_scene {
        world.rebind_terrain_helpers(&old);
    }
    let scene = &payload.scene;
    world.scene.camera = camera_from_snap(&scene.camera);
    world.scene.sun = Sun { direction: Vec3::from_array(scene.sun.direction), color: scene.sun.color, intensity: scene.sun.intensity };
    world.scene.ambient = scene.ambient;
    world.scene.background = scene.background;
    world.scene.fog = scene.fog.map(|fog| Fog { color: fog.color, near: fog.near, far: fog.far });
    world.scene.sky = scene.sky.map(|sky| Sky {
        top: sky.top,
        bottom: sky.bottom,
        cubemap: sky.cubemap.map(CubemapId),
        blend: sky.blend,
        lighting: sky.lighting,
    });
    world.time = time_from_snap(&payload.time);
    let physics = world.physics_mut();
    physics.clear();
    physics.gravity = Vec3::from_array(payload.physics.gravity);
    physics.enabled = payload.physics.enabled;
    world.physics2d.clear();
    world.physics2d.gravity = Vec2::from_array(payload.physics2d.gravity);
    world.physics2d.enabled = payload.physics2d.enabled;
    world.ui.restore_widgets(
        payload.ui_drawn.iter().filter_map(widget_from_snap).collect(),
        payload.ui.iter().filter_map(widget_from_snap).collect(),
    );
    world.nodes.clear();
    for (id, node) in plan.nodes {
        world.bind_node(id, node);
    }
    terrains.mount(world);
    // The emitters start again from the components (and their seeds): the drawn transient meshes come back with
    // the next update.
    crate::particles::sync(world);
}

// ---------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{Game, run_frame_fixed};

    #[test]
    fn invalid_terrain_preserves_the_world_file_and_ring_and_v1_can_rewind_over_a_live_terrain() {
        let mut world = World::new();
        let mut ring = SnapshotRing::new(1);
        assert!(ring.capture(&world) > 0);
        let path = std::env::temp_dir().join(format!("spark-snapshot-terrain-{}.spk", std::process::id()));
        ring.latest().unwrap().save(&path).unwrap();
        let owner = world.spawn_empty();
        let node = world.node_id(owner).unwrap();
        world.apply(&crate::Command::AddComponent { node, component: "terrain".into(), value: None }).unwrap();
        let terrain = world.terrain_for_object(owner).unwrap();
        let collider = world.terrains.get(terrain).unwrap().collider_object().unwrap();
        let valid = world.snapshot();
        assert_eq!(valid.to_bytes()[8..12], TERRAIN_VERSION.to_le_bytes());
        // A direct Rust edit bypassed the command path and no longer matches the mounted grid.
        world.scene[owner].terrain_spec.as_mut().unwrap().width += 1.0;
        let snapshot = world.snapshot();
        assert_eq!(ring.capture(&world), 0);
        assert!(snapshot.try_to_bytes().unwrap_err().message().contains("authored terrain"));
        assert_eq!(snapshot.save(&path).unwrap_err().code(), CODE_CORRUPT);
        assert_eq!(Snapshot::load(&path).unwrap(), *ring.latest().unwrap());
        std::fs::remove_file(path).unwrap();
        assert!(World::new().restore(&snapshot).is_err());
        let mut bad = valid.clone();
        bad.payload.scene.slots[owner.index() as usize].object.as_mut().unwrap().scale[1] = 0.0;
        assert_eq!(world.restore(&bad).unwrap_err().code(), CODE_CORRUPT);
        assert_eq!(world.terrain_for_object(owner), Some(terrain));
        assert!(world.scene.contains(collider));
        assert_eq!(world.snapshot(), snapshot);

        ring.restore(&mut world, 0).unwrap();
        assert!(world.terrains.is_empty() && world.scene.is_empty());
        assert!(world.terrain_for_object(owner).is_none());
        assert_eq!(world.assets.mesh_bytes(), 0);
        world.restore(&valid).unwrap();
        assert_ne!(world.terrain_for_object(owner), Some(terrain));
        assert!(!world.scene.contains(collider));
        assert_eq!(world.terrains.len(), 1);
        assert_eq!(world.scene.objects().count(), 1);
        assert_eq!(world.scene.iter().count(), 3);
    }

    #[test]
    fn incoming_ordinary_slot_is_not_retired_as_an_old_terrain_helper() {
        let mut world = World::new();
        let owner = world.spawn_empty();
        let node = world.node_id(owner).unwrap();
        world.apply(&crate::Command::AddComponent { node, component: "terrain".into(), value: None }).unwrap();
        let terrain = world.terrains.get(world.terrain_for_object(owner).unwrap()).unwrap();
        let collider = terrain.collider_object().unwrap();
        let chunk = terrain.chunk_objects().next().unwrap();
        let mesh = world.scene[chunk].mesh.unwrap();
        let texture = terrain.albedo_atlas();
        let uids = (world.assets.mesh_uid(mesh), world.assets.texture_uid(texture));

        // Imported snapshots have a different process generation allocator. A real object
        // can occupy precisely the old helper's slot/generation, and borrow its mesh/atlas.
        let mut source = World::new();
        let _ = source.spawn_empty();
        let object = source.spawn_empty();
        assert_eq!(object.index(), collider.index());
        source.scene[object].mesh = Some(mesh);
        source.scene[object].material.texture = Some(texture);
        let node = source.node_id(object).unwrap();
        let mut incoming = source.snapshot();
        incoming.payload.scene.slots[object.index() as usize].generation = collider.generation();
        world.restore(&incoming).unwrap();
        assert!(world.terrains.is_empty());
        assert_eq!(world.find_node(&node), Some(collider));
        assert!(!world.scene[collider].is_transient());
        assert_eq!((world.assets.mesh_uid(mesh), world.assets.texture_uid(texture)), uids);
        assert!(!world.assets.mesh(mesh).unwrap().vertices.is_empty());
    }

    #[test]
    fn snapshot_v1_wire_format_matches_bincode_2_0_1() {
        // Captured with the original codec from tests/fixtures/games/beginner/01-hello, after three headless frames.
        // Read the payload directly so a later engine version can still check the codec.
        let legacy = include_bytes!("../../../tests/fixtures/snapshot-v1.spk");
        let body = &legacy[HEADER_LEN..];
        let (payload, consumed): (Payload, usize) =
            bincode::serde::decode_from_slice(body, bincode::config::standard().with_limit::<MAX_BYTES>()).unwrap();
        assert_eq!(consumed, body.len());
        assert_eq!(payload.engine_version, "1.0.0");
        assert_eq!(payload.time.frame, 3);
        plan_restore(&payload).unwrap();
        assert_eq!(bincode::serde::encode_to_vec(&payload, bincode::config::standard()).unwrap(), body);
        if payload.engine_version == env!("CARGO_PKG_VERSION") {
            let snapshot = Snapshot::from_bytes(legacy).unwrap();
            assert_eq!(snapshot.to_bytes(), legacy);
            World::new().restore(&snapshot).unwrap();
        }
        let plain = World::new().snapshot().to_bytes();
        assert_eq!(plain[8..12], LEGACY_VERSION.to_le_bytes());
    }

    #[test]
    fn restore_reserves_foreign_generations_including_free_slots_only_on_success() {
        let mut world = World::new();
        let live = world.spawn_empty();
        let old = world.snapshot();
        let free = world.spawn_empty();
        assert!(world.destroy_object(free));
        let mut snapshot = world.snapshot();
        // Simulate a file from a process that had already allocated many more handles.
        let imported = free.generation() + 100_000;
        snapshot.payload.scene.slots[live.index() as usize].generation = imported;
        snapshot.payload.scene.slots[free.index() as usize].generation = imported + 1;
        world.restore(&Snapshot::from_bytes(&snapshot.to_bytes()).unwrap()).unwrap();
        let fresh = world.spawn_empty();
        assert_eq!(fresh.index(), free.index());
        assert!(fresh.generation() > imported + 1);
        assert!(world.destroy_object(ObjectId::from_raw(live.index(), imported)));
        assert!(world.spawn_empty().generation() > fresh.generation());

        let before = world.snapshot();
        snapshot.payload.scene.slots[0].generation = u32::MAX - 2;
        assert_eq!(world.restore(&snapshot).unwrap_err().code(), CODE_CORRUPT);
        let rejected = u32::MAX - 2 * GENERATION_HEADROOM;
        snapshot.payload.scene.slots[0].generation = rejected;
        snapshot.payload.scene.slots[0].object.as_mut().unwrap().node_id = Some("invalid!".into());
        assert_eq!(world.restore(&snapshot).unwrap_err().code(), CODE_CORRUPT);
        assert_eq!(world.snapshot(), before);
        world.restore(&old).unwrap();
        let next = World::new().spawn_empty().generation();
        assert!(next > fresh.generation() && next < rejected, "a rewind cannot lower the counter and a failed restore cannot raise it");
    }

    #[test]
    fn restore_keeps_attachment_order_and_omits_transient_links() {
        let mut world = World::new();
        let root = world.spawn_empty();
        let first = world.spawn_empty();
        let helper = world.spawn_empty();
        let last = world.spawn_empty();
        let detached = world.spawn_empty();
        for id in [last, helper, first] {
            world.scene.set_parent(id, Some(root)).unwrap();
        }
        world.scene.set_parent(detached, Some(helper)).unwrap();
        world.scene[helper].transient = true;
        let mut snapshot = Snapshot::from_bytes(&world.snapshot().to_bytes()).unwrap();
        world.restore(&snapshot).unwrap();
        assert_eq!(world.scene.children(root), [last, first]);
        assert!(!world.scene.contains(helper));
        assert_eq!(world.scene[detached].parent(), None);
        snapshot.payload.scene.slots[helper.index() as usize].generation += 1;
        assert_eq!(world.restore(&snapshot).unwrap_err().code(), CODE_CORRUPT);
    }

    #[test]
    fn restore_rejects_duplicate_node_ids_and_inconsistent_edges_before_installing_slots() {
        let mut source = World::new();
        let parent = source.spawn_empty();
        let child = source.spawn_empty();
        source.scene.set_parent(child, Some(parent)).unwrap();
        source.node_id(parent).unwrap();
        source.node_id(child).unwrap();
        let mut target = World::new();
        let sentinel = target.spawn_empty();
        let node = target.node_id(sentinel).unwrap();
        let before = target.snapshot();
        let mut reject = |edit: &dyn Fn(&mut ObjectSnap, &mut ObjectSnap)| {
            let mut snapshot = source.snapshot();
            let [a, b] = snapshot.payload.scene.slots.as_mut_slice() else { unreachable!() };
            edit(a.object.as_mut().unwrap(), b.object.as_mut().unwrap());
            assert_eq!(target.restore(&snapshot).unwrap_err().code(), CODE_CORRUPT);
            assert_eq!(target.snapshot(), before);
            assert_eq!(target.find_node(&node), Some(sentinel));
        };
        reject(&|a, b| b.node_id.clone_from(&a.node_id));
        reject(&|a, _| a.children.push(child.to_bits()));
        reject(&|a, _| a.children.clear());
        reject(&|_, b| b.parent = None);
        reject(&|a, b| {
            a.parent = Some(child.to_bits());
            b.children.push(parent.to_bits());
        });
    }

    /// A deterministic game: it moves what is in the scene by `dt` and records one widget whose text is the frame.
    /// No wall clock, no random numbers, no physics backend, no scripts.
    struct Mover {
        frames: u64,
    }

    impl Game for Mover {
        fn update(&mut self, world: &mut World, dt: f32) {
            self.frames += 1;
            let ids: Vec<ObjectId> = world.scene.objects().map(|(id, _)| id).collect();
            for (i, id) in ids.iter().enumerate() {
                let step = dt * (i as f32 + 1.0) * 0.5;
                if let Some(object) = world.scene.get_mut(*id) {
                    object.transform.position.x += step;
                    object.transform.rotation = Quat::from_rotation_y(step) * object.transform.rotation;
                }
            }
            let text = world.time.frame.to_string();
            world.ui.note_widget(1, "score".into(), "button", Rect::new(1.0, 2.0, 30.0, 12.0), &text);
        }
    }

    /// The animator component of the test scene: one clip state, one blend space, a transition and a marker.
    fn machine() -> AnimMachine {
        AnimMachine {
            initial: "idle".into(),
            states: vec![
                MachineState {
                    name: "idle".into(),
                    clip: Some("Idle".into()),
                    blend_space: None,
                    speed: 1.0,
                    looping: true,
                    layers: vec![],
                },
                MachineState {
                    name: "run".into(),
                    clip: None,
                    blend_space: Some(BlendSpace {
                        x: "speed".into(),
                        y: None,
                        samples: vec![
                            BlendSample { x: 0.0, y: 0.0, clip: "Walk".into() },
                            BlendSample { x: 1.0, y: 0.0, clip: "Run".into() },
                        ],
                    }),
                    speed: 1.5,
                    looping: true,
                    layers: vec![],
                },
            ],
            transitions: vec![MachineTransition {
                from: Some("idle".into()),
                to: "run".into(),
                when: vec!["speed > 0.5".into()],
                after: Some(0.25),
                fade: 0.2,
            }],
            triggers: vec!["jump".into()],
            events: vec![AnimMarker {
                clip: "Run".into(),
                time: 0.4,
                name: "footstep".into(),
                payload: vec![EventArg { name: "loud".into(), flag: Some(true), ..EventArg::default() }],
            }],
        }
    }

    #[test]
    fn animation_overlays_extend_snapshots_without_rewriting_unlayered_scenes() {
        let mut world = World::new();
        let owner = world.spawn_empty();
        world.scene[owner].animator = Some(machine());
        let legacy = world.snapshot().to_bytes();
        assert_eq!(legacy[8..12], LEGACY_VERSION.to_le_bytes());
        let mut authored = machine();
        authored.states[1].layers.push(StateLayer {
            name: "carry".into(),
            clip: "Carry".into(),
            mask: vec!["spine".into()],
            weight: 0.6,
            additive: true,
            order: -2,
            ..Default::default()
        });
        world.scene[owner].animator = Some(authored.clone());
        let bytes = world.snapshot().to_bytes();
        assert_eq!(bytes[8..12], LAYERS_VERSION.to_le_bytes());
        let checkpoint = Snapshot::from_bytes(&bytes).unwrap();
        assert_eq!(checkpoint.to_bytes(), bytes);
        world.restore(&checkpoint).unwrap();
        assert_eq!(world.scene[owner].animator.as_ref(), Some(&authored));
        world.restore(&Snapshot::from_bytes(&legacy).unwrap()).unwrap();
        assert_eq!(world.scene[owner].animator, Some(machine()));
        let mut invalid = checkpoint;
        let object = invalid.payload.scene.slots[owner.index() as usize].object.as_mut().unwrap();
        object.animator.as_mut().unwrap().states[1].layers[0].weight = 2.0;
        assert_eq!(Snapshot::from_bytes(&invalid.to_bytes()).unwrap_err().code(), "SPK-1405");
    }

    #[test]
    fn sheen_checkpoint_preserves_material_handles_and_mixed_animation_layers() {
        let mut world = World::new();
        let plain = world.spawn_empty();
        let owner = world.spawn_empty();
        let color = world.assets.add_texture(crate::ImageData::solid(Color::RED));
        let rough = world.assets.add_texture(crate::ImageData::solid(Color::BLUE));
        let scalar = Material::color(Color::GREEN).with_sheen(0.65, 0.2);
        world.scene[plain].material = scalar;
        assert_eq!(world.snapshot().to_bytes()[8..12], LEGACY_VERSION.to_le_bytes());
        let fabric = scalar.with_sheen_color(Color::rgb(0.8, 0.3, 0.7), 0.72).with_sheen_maps(Some(color), Some(rough));
        world.scene[owner].material = fabric;
        let in_use = crate::doc::textures_in_use(&world.scene);
        assert!(in_use.contains(&color) && in_use.contains(&rough));
        for layered in [false, true] {
            if layered {
                let mut authored = machine();
                authored.states[1].layers.push(StateLayer {
                    name: "carry".into(),
                    clip: "Carry".into(),
                    mask: vec!["spine".into()],
                    weight: 0.6,
                    ..Default::default()
                });
                world.scene[owner].animator = Some(authored);
            }
            let bytes = world.snapshot().to_bytes();
            assert_eq!(bytes[8..12], 4u32.to_le_bytes());
            let snapshot = Snapshot::from_bytes(&bytes).unwrap();
            assert_eq!(snapshot.to_bytes(), bytes);
            world.scene[owner].material = scalar;
            world.restore(&snapshot).unwrap();
            assert_eq!(world.scene[owner].material, fabric);
            assert_eq!(world.scene[plain].material, scalar);
            assert_eq!(world.scene[owner].animator.is_some(), layered);
        }
        let m = &mut world.scene[owner].material;
        m.sheen_color_uv.offset = Vec2::new(0.125, -0.5);
        m.sheen_color_uv.rotation = 0.9;
        m.sheen_roughness_uv.scale = Vec2::new(-1.0, 0.25);
        let mapped = *m;
        let bytes = world.snapshot().to_bytes();
        assert_eq!(bytes[8..12], 5u32.to_le_bytes());
        let checkpoint = Snapshot::from_bytes(&bytes).unwrap();
        assert_eq!(checkpoint.to_bytes(), bytes);
        world.scene[owner].material = scalar;
        world.restore(&checkpoint).unwrap();
        assert_eq!(world.scene[owner].material, mapped);
        assert!(world.scene[owner].animator.is_some());
        world.scene[owner].material.sheen_color_uv.rotation = f32::INFINITY;
        assert_eq!(Snapshot::from_bytes(&world.snapshot().to_bytes()).unwrap_err().code(), "SPK-1405");
        world.scene[owner].material = fabric;
        world.scene[owner].material.sheen_color = Some(Color::rgb(f32::NAN, 1.0, 1.0));
        assert_eq!(Snapshot::from_bytes(&world.snapshot().to_bytes()).unwrap_err().code(), "SPK-1405");
    }

    /// Everything a snapshot carries, in one scene: a parented child, tags, a script with props, a camera node, a
    /// 3D body, a 2D body, a light, an animator, bounds (so the hash has an `in_view` answer) and node ids.
    fn sample_world() -> World {
        let mut world = World::new();
        world.time.fixed_dt = 1.0 / 60.0;
        world.scene.camera.position = Vec3::new(0.0, 2.0, 6.0);
        world.scene.camera.fov = 70.0;
        world.scene.fog = Some(Fog { color: Color::GRAY, near: 5.0, far: 40.0 });
        world.scene.sky = Some(Sky::gradient(Color::SKY, Color::BLACK));
        world.scene.sun.intensity = 0.75;
        world.scene.ambient = Color::rgb(0.3, 0.3, 0.35);
        world.physics_mut().gravity = Vec3::new(0.0, -5.0, 0.0);
        world.physics2d.gravity = Vec2::new(0.0, 4.0);

        let hero = world.scene.add(Object::empty());
        {
            let object = &mut world.scene[hero];
            object.name = "hero".into();
            object.transform.position = Vec3::new(1.0, 0.5, -2.0);
            object.transform.rotation = Quat::from_rotation_y(0.25);
            object.transform.scale = Vec3::new(1.0, 1.5, 1.0);
            object.local_bounds = Aabb { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) };
            object.add_tag("player").unwrap();
            object.add_tag("hero").unwrap();
            object.body = Some(Body::dynamic());
            object.light = Some(Light::spot(Color::WHITE, 2.0, 9.0, 0.5, 0.25));
        }
        let script = ScriptComponent {
            path: "src/hero.luau".into(),
            props: vec![("speed".into(), Value::Float(2.5)), ("skin".into(), Value::Str("red".into()))],
        };
        assert!(world.scene.set_script(hero, Some(script)));
        assert!(world.scene.set_camera_node(hero, Some(CameraNode { fov: 65.0, ..CameraNode::default() })));
        assert!(world.node_id(hero).is_some(), "the hash identifies an object by its node id");

        let child = world.scene.add(Object::empty());
        world.scene[child].name = "hat".into();
        world.scene[child].local_bounds = Aabb { min: Vec3::splat(-0.2), max: Vec3::splat(0.2) };
        world.scene.set_parent(child, Some(hero)).unwrap();

        let bot = world.scene.add(Object::empty());
        world.scene[bot].name = "bot".into();
        world.scene[bot].animator = Some(machine());
        world.scene[bot].local_bounds = Aabb { min: Vec3::splat(-0.4), max: Vec3::splat(0.4) };
        assert!(world.node_id(bot).is_some());

        let flat = world.scene.add(Object::empty());
        world.scene[flat].name = "flat".into();
        world.scene[flat].body2d = Some(Body2d::new(BodyKind::Dynamic));
        world
    }

    /// The acceptance of the slice: ten frames, the hash, twenty-five more, restore, twenty-five again.
    #[test]
    fn a_restored_world_has_the_captured_state_hash() {
        let mut world = sample_world();
        let mut game = Mover { frames: 0 };
        let dt = 1.0 / 60.0;
        for _ in 0..10 {
            run_frame_fixed(&mut game, &mut world, dt, dt);
        }
        let hash = world.state_hash();
        let text = world.state_text();
        let ids: Vec<u64> = world.scene.objects().map(|(id, _)| id.to_bits()).collect();
        let count = world.scene.objects().count();
        let snapshot = world.snapshot();
        assert_eq!(snapshot.frame(), 10);
        assert_eq!(snapshot.objects(), count);
        assert_eq!(snapshot.engine_version(), env!("CARGO_PKG_VERSION"));
        assert!(snapshot.bytes() > HEADER_LEN);

        for _ in 0..25 {
            run_frame_fixed(&mut game, &mut world, dt, dt);
        }
        let ahead = world.state_hash();
        assert_ne!(ahead, hash, "the run moved on");

        world.restore(&snapshot).unwrap();
        assert_eq!(world.state_text(), text, "the state text is back byte for byte");
        assert_eq!(world.state_hash(), hash, "the snapshot's own hash");
        assert_eq!(world.scene.objects().count(), count, "the objects are back");
        assert_eq!(world.scene.objects().map(|(id, _)| id.to_bits()).collect::<Vec<_>>(), ids, "the same slots and generations");
        let bot = world.scene.find("bot").expect("the animated object is back");
        assert_eq!(world.scene[bot].animator.clone(), Some(machine()), "the animator component is back");

        for _ in 0..25 {
            run_frame_fixed(&mut game, &mut world, dt, dt);
        }
        assert_eq!(world.state_hash(), ahead, "the same 25 frames from the same state");
        assert_eq!(game.frames, 60);
    }

    #[test]
    fn the_ring_evicts_the_oldest_first_and_reports_what_it_holds() {
        let mut world = sample_world();
        let mut ring = SnapshotRing::new(3);
        assert!(ring.is_empty() && ring.len().eq(&0) && ring.capacity() == 3);
        for _ in 0..5 {
            world.time.frame += 1;
            world.time.elapsed += 0.25;
            assert!(ring.capture(&world) > HEADER_LEN, "a capture reports its bytes");
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.frames(), vec![3, 4, 5], "the oldest snapshots were evicted first");
        assert_eq!(ring.get(0).map(Snapshot::frame), Some(3), "index 0 is the oldest");
        assert_eq!(ring.latest().map(Snapshot::frame), Some(5));
        assert_eq!(ring.bytes().len(), 3);
        assert!(ring.bytes().iter().all(|bytes| *bytes > HEADER_LEN));
        let described = ring.describe();
        assert!(described.starts_with("3/3 snapshots: frames [3, 4, 5], "), "{described}");
        assert!(described.ends_with(" MiB"), "{described}");
        ring.restore(&mut world, 2).unwrap();
        assert_eq!(world.time.frame, 5, "the newest snapshot went back");
        assert_eq!(ring.restore(&mut world, 3).unwrap_err().code(), "SPK-1405");
        assert_eq!(SnapshotRing::new(0).capacity(), DEFAULT_RING_CAPACITY);
        assert_eq!(SnapshotRing::new(999).capacity(), MAX_RING_CAPACITY);
        assert_eq!(SnapshotRing::default().capacity(), DEFAULT_RING_CAPACITY);
    }

    #[test]
    fn oversized_snapshots_leave_the_previous_checkpoint_loadable() {
        let stamp = crate::clock::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("spark-snapshot-{}-{stamp}.spk", std::process::id()));
        let mut snapshot = sample_world().snapshot();
        let original = snapshot.to_bytes();
        assert_eq!(snapshot.save(&path).unwrap(), original.len());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(Snapshot::load(&path).unwrap(), snapshot);

        let first = |snapshot: &mut Snapshot, len| {
            snapshot.payload.scene.slots.iter_mut().find_map(|s| s.object.as_mut()).unwrap().name = "x".repeat(len);
        };
        first(&mut snapshot, MAX_BYTES);
        // Keep the length prefix constant. Even a single excess byte in the complete file must be refused.
        let name_len = MAX_BYTES - (snapshot.bytes() - MAX_BYTES);
        first(&mut snapshot, name_len + 1);
        assert_eq!(snapshot.bytes(), MAX_BYTES + 1);
        let error = snapshot.save(&path).unwrap_err();
        assert_eq!(error.code(), "SPK-1405");
        assert!(error.message.contains("8 MiB"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), original);

        first(&mut snapshot, name_len);
        assert_eq!(snapshot.bytes(), MAX_BYTES);
        let error = snapshot.save(&path).unwrap_err();
        assert!(error.message.contains("decoded snapshot"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        first(&mut snapshot, 42);
        snapshot.save(&path).unwrap();
        assert_eq!(Snapshot::load(&path).unwrap(), snapshot);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_snapshot_from_another_version_or_a_corrupt_file_is_a_coded_error() {
        let world = sample_world();
        let snapshot = world.snapshot();
        let bytes = snapshot.to_bytes();
        assert!(bytes.len() > HEADER_LEN);
        assert_eq!(snapshot.bytes(), bytes.len());
        assert_eq!(Snapshot::from_bytes(&bytes).unwrap(), snapshot, "the file form round-trips");

        let junk: Vec<u8> = (0..48u16).map(|i| (i as u8).wrapping_mul(37).wrapping_add(11)).collect();
        let header: Vec<u8> = bytes[..HEADER_LEN].to_vec();
        let cut: Vec<u8> = bytes[..bytes.len() - 3].to_vec();
        let mut trailing = bytes.clone();
        trailing.push(0);
        let cases: [(&str, &[u8]); 5] = [
            ("random bytes", &junk),
            ("header only", &header),
            ("truncated payload", &cut),
            ("trailing byte", &trailing),
            ("empty file", &[]),
        ];
        for (what, input) in cases {
            let error = Snapshot::from_bytes(input).expect_err(what);
            assert_eq!(error.code(), "SPK-1405", "{what}: {error}");
            assert!(error.to_string().starts_with("SPK-1405: "), "{what}: {error}");
        }
        let oversized = vec![0u8; MAX_BYTES + 1];
        assert_eq!(Snapshot::from_bytes(&oversized).unwrap_err().code(), "SPK-1405");

        let mut other_format = bytes.clone();
        other_format[8..12].copy_from_slice(&(VERSION + 1).to_le_bytes());
        let error = Snapshot::from_bytes(&other_format).expect_err("another format version");
        assert_eq!(error.code(), "SPK-1404", "{error}");
        assert!(error.message.contains(&format!("format version {}", VERSION + 1)), "{error}");

        let mut other_build = world.snapshot();
        other_build.payload.engine_version = "0.0.1-other".into();
        let error = Snapshot::from_bytes(&other_build.to_bytes()).expect_err("another engine version");
        assert_eq!(error.code(), "SPK-1404", "{error}");
        assert!(error.message.contains("0.0.1-other"), "{error}");

        let missing = std::env::temp_dir().join("spark-snapshot-that-does-not-exist.spksnap");
        assert_eq!(Snapshot::load(&missing).unwrap_err().code(), "SPK-1405");
    }

    #[test]
    fn restoring_twice_is_the_same_state_and_drops_objects_added_later() {
        let mut world = sample_world();
        let snapshot = world.snapshot();
        let hash = world.state_hash();
        let extra = world.spawn_empty();
        world.spawn_empty();
        world.scene[extra].name = "extra".into();
        world.time.frame += 9;
        world.time.elapsed += 1.5;
        world.restore(&snapshot).unwrap();
        assert_eq!(world.state_hash(), hash, "the snapshot is back");
        assert!(!world.scene.contains(extra), "an object made after the snapshot is gone");
        world.spawn_empty();
        world.time.frame += 3;
        world.restore(&snapshot).unwrap();
        assert_eq!(world.state_hash(), hash, "restoring twice is the same state");
        assert_eq!(world.scene.objects().count(), snapshot.objects());
    }
}

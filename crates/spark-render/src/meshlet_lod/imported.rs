//! Native static glTF meshlets. Keep the importer's whole-mesh choice, then split that
//! level into small independent patches. Each alternative indexes the same vertex buffer;
//! it is usable only if the patch's complete oriented boundary is unchanged.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Weak};

use spark_core::{Assets, MeshData, MeshId, MeshSource, Object};

use super::{MeshletStats, Tile};

#[cfg(not(target_arch = "wasm32"))]
mod patches;
/// The optimizer is a C++ library, and a web build has no C++ compiler: meshes are drawn whole there.
#[cfg(target_arch = "wasm32")]
mod patches {
    pub(super) fn prepare(_: &spark_core::MeshData) -> Option<super::Prepared> {
        None
    }
}

use patches::prepare;

/// Triangles of one patch.
const TRIANGLES: usize = 128;
// Bound the one interactive work item separately from the index atlas (MAX_PATTERN_BYTES).
const SNAPSHOT_BYTES: usize = 16 << 20;

/// Require a matching baked LOD chain. A plain import, a runtime deformation (no baked
/// levels), and a manually substituted mesh are not an invitation to simplify geometry.
pub(super) fn eligible(assets: &Assets, object: &Object, mesh: MeshId) -> bool {
    let Some(base) = object.mesh else { return false };
    let MeshSource::Asset { asset, node, primitive } = assets.mesh_source(base) else { return false };
    let baked = |id| {
        matches!(assets.mesh_source(id), MeshSource::AssetLod { asset: a, node: n, primitive: p, .. }
            if (a, n, p) == (asset, node, primitive))
    };
    object.cloth.is_none() && !object.lod.is_empty() && object.lod.iter().all(|&(_, id)| baked(id)) && (mesh == base || baked(mesh))
}

struct Prepared {
    tiles: Vec<Tile>,
    indices: Vec<u32>,
}

struct Job {
    mesh: MeshData,
    reply: SyncSender<Option<Prepared>>,
    // Fields drop in order. Admit another snapshot only after its predecessor is freed.
    _lease: Arc<()>,
}

fn worker() -> Option<SyncSender<Job>> {
    let (sender, jobs) = mpsc::sync_channel::<Job>(1);
    std::thread::Builder::new()
        .name("spark-meshlets".into())
        .spawn(move || {
            while let Ok(job) = jobs.recv() {
                let _ = job.reply.try_send(prepare(&job.mesh));
            }
        })
        .ok()?;
    Some(sender)
}

struct Pending {
    id: MeshId,
    uid: u64,
    version: u64,
    result: Receiver<Option<Prepared>>,
}

struct Resident {
    id: MeshId,
    version: u64,
    words: std::ops::Range<usize>,
    tiles: Vec<Tile>,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<u64, Resident>,
    mesh_edits: u64,
    sender: Option<SyncSender<Job>>,
    pending: Option<Pending>,
    // A previous level's worker may still own its input after we discard its reply.
    // Never own the mesh here: switching off LOD must release all completed work.
    snapshot: Weak<()>,
}

impl Cache {
    pub(super) fn next_generation(&self) -> Self {
        Self { snapshot: self.snapshot.clone(), ..Default::default() }
    }

    fn insert(&mut self, id: MeshId, uid: u64, version: u64, prepared: Option<Prepared>, atlas: &mut Vec<u32>) {
        let start = atlas.len();
        let mut tiles = Vec::new();
        if let Some(item) = prepared {
            tiles = item.tiles;
            for tile in &mut tiles {
                tile.draw[2] += atlas.len() as u32;
            }
            atlas.extend(item.indices);
        }
        self.entries.insert(uid, Resident { id, version, words: start..atlas.len(), tiles });
    }

    /// Reusing a model slot changes its UID without changing the level or asset generation.
    /// Drop retired ranges before testing the budget. The terrain prefix and any preceding
    /// live ranges stay put. Return the number of words still identical to the GPU copy.
    pub(super) fn retire(&mut self, assets: &Assets, atlas: &mut Vec<u32>) -> usize {
        if self.mesh_edits == assets.mesh_edits() {
            return atlas.len();
        }
        self.mesh_edits = assets.mesh_edits();
        let mut first = atlas.len();
        self.entries.retain(|&uid, entry| {
            let live = assets.mesh_uid(entry.id) == uid;
            if !entry.words.is_empty() && (!live || assets.mesh_version(entry.id) != entry.version) {
                first = first.min(entry.words.start);
                // A mutated source no longer qualifies as static. Keep a negative lookup
                // only until its UID retires, not the old patches or their allocations.
                entry.words = 0..0;
                entry.tiles = Vec::new();
            }
            live
        });
        if first == atlas.len() {
            return first;
        }
        // A rejected import has no words and may share the next live range's start.
        // It must never enter the relocation order, even when equal keys sort backwards.
        let mut suffix: Vec<_> = self.entries.values_mut().filter(|e| !e.words.is_empty() && e.words.start > first).collect();
        suffix.sort_unstable_by_key(|e| e.words.start);
        let mut next = first;
        for entry in suffix {
            let shift = (entry.words.start - next) as u32;
            atlas.copy_within(entry.words.clone(), next);
            entry.words = next..next + entry.words.len();
            for tile in &mut entry.tiles {
                tile.draw[2] -= shift;
            }
            next = entry.words.end;
        }
        atlas.truncate(next);
        first
    }

    /// The caller discards the entire cache on world, level or asset-generation changes.
    /// Never wait for a stale snapshot, including during a screenshot. Leave an unfinished
    /// job in the single worker slot until it drains rather than cloning another snapshot.
    pub(super) fn poll(&mut self, assets: &Assets, atlas: &mut Vec<u32>, still: bool) {
        let Some(pending) = &self.pending else { return };
        let (id, uid, version) = (pending.id, pending.uid, pending.version);
        let same_mesh = assets.mesh_uid(id) == uid;
        let fresh = same_mesh && assets.mesh_version(id) == version;
        if same_mesh && !fresh {
            // An edit during preparation disqualifies the source just like an edit after it.
            self.entries.entry(uid).or_insert_with(|| Resident { id, version, words: 0..0, tiles: Vec::new() });
        }
        let result = if still && fresh {
            pending.result.recv().ok().flatten()
        } else {
            match pending.result.try_recv() {
                Ok(value) => value,
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) => return,
            }
        };
        self.pending = None;
        if fresh {
            self.insert(id, uid, version, result, atlas);
        }
    }

    /// At most one bounded snapshot is outstanding. Interactive frames never join or wait;
    /// screenshots can settle immediately without depending on worker timing.
    pub(super) fn get(
        &mut self,
        assets: &Assets,
        id: MeshId,
        atlas: &mut Vec<u32>,
        max_words: usize,
        still: bool,
        stats: &mut MeshletStats,
    ) -> Option<&[Tile]> {
        let mesh = assets.mesh(id)?;
        if mesh.triangle_count() < TRIANGLES * 2 {
            return None;
        }
        let (uid, version) = (assets.mesh_uid(id), assets.mesh_version(id));
        if !self.entries.contains_key(&uid) {
            // Reserve for both full and alternative indices before cloning the input. Only
            // one producer can append and no other work is admitted until it has finished.
            if size_of_val(mesh.vertices.as_slice()) + size_of_val(mesh.indices.as_slice()) > SNAPSHOT_BYTES
                || atlas.len() + 2 * mesh.indices.len() > max_words
            {
                stats.budget_fallbacks += 1;
                return None;
            }
            if still || cfg!(target_arch = "wasm32") {
                self.insert(id, uid, version, prepare(mesh), atlas);
            } else {
                if self.pending.is_none() && self.snapshot.strong_count() == 0 {
                    let (reply, result) = mpsc::sync_channel(1);
                    if self.sender.is_none() {
                        self.sender = worker();
                    }
                    if self.sender.as_ref().is_some_and(|s| {
                        let lease = Arc::new(());
                        self.snapshot = Arc::downgrade(&lease);
                        s.try_send(Job { mesh: mesh.clone(), reply, _lease: lease }).is_ok()
                    }) {
                        self.pending = Some(Pending { id, uid, version, result });
                    } else {
                        self.insert(id, uid, version, None, atlas);
                        return None;
                    }
                }
                stats.preparing += 1;
                return None;
            }
        }
        let entry = self.entries.get(&uid)?;
        (entry.version == version && !entry.tiles.is_empty()).then_some(&entry.tiles)
    }
}

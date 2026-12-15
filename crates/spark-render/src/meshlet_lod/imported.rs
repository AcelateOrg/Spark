//! Native static glTF meshlets. Keep the importer's whole-mesh choice, then split that
//! level into small independent patches. Each alternative indexes the same vertex buffer;
//! it is usable only if the patch's complete oriented boundary is unchanged.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Weak};

use meshopt::{SimplifyOptions, VertexDataAdapter};
use spark_core::{Aabb, Assets, MeshData, MeshId, MeshSource, Object, Vec3, Vertex};

use super::{MeshletStats, Tile};

const VERTICES: usize = 96;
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

/// An interior edge must occur twice in opposite directions. Reject collapsed alternatives
/// with holes, non-manifold edges or altered seams (including duplicated UV/normal vertices).
fn boundary(indices: &[u32]) -> Option<Vec<(u32, u32)>> {
    let mut edges = Vec::with_capacity(indices.len());
    for &[a, b, c] in indices.as_chunks::<3>().0 {
        for (u, v) in [(a, b), (b, c), (c, a)] {
            if u == v {
                return None;
            }
            edges.push((u.min(v), u.max(v), u < v));
        }
    }
    edges.sort_unstable();
    let mut border = Vec::new();
    for pair in edges.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
        match *pair {
            [(u, v, forward)] => border.push(if forward { (u, v) } else { (v, u) }),
            [(_, _, false), (_, _, true)] => {}
            _ => return None,
        }
    }
    Some(border)
}

fn simplify(vertices: &[Vertex], fine: &[u32]) -> Option<(Vec<u32>, f32)> {
    let data = VertexDataAdapter::new(bytemuck::cast_slice(vertices), size_of::<Vertex>(), 0).ok()?;
    // Normal, UV, tangent + handedness and RGBA are all relevant to the surface. Keep
    // vertex seams distinct and never substitute a moved or newly interpolated vertex.
    let weights = [0.5, 0.5, 0.5, 1.0, 1.0, 0.25, 0.25, 0.25, 1.0, 1.0, 1.0, 1.0, 1.0];
    const _: () = assert!(size_of::<Vertex>() == 16 * size_of::<f32>());
    let attributes = &bytemuck::cast_slice::<Vertex, f32>(vertices)[3..];
    let mut error = 0.0;
    let coarse = meshopt::simplify_with_attributes_and_locks(
        fine,
        &data,
        attributes,
        &weights,
        size_of::<Vertex>(),
        &[false; VERTICES],
        (fine.len() / 6) * 3,
        0.04,
        SimplifyOptions::LockBorder,
        Some(&mut error),
    );
    if coarse.is_empty() || coarse.len() >= fine.len() || !error.is_finite() || boundary(fine)? != boundary(&coarse)? {
        return None;
    }
    Some((coarse, error))
}

fn prepare(mesh: &MeshData) -> Option<Prepared> {
    // The native optimizer assumes valid addresses and finite inputs, even for caller-created
    // meshes. Check those assumptions before passing any data through the adapter.
    if !mesh.indices.len().is_multiple_of(3)
        || mesh.indices.iter().any(|&i| i as usize >= mesh.vertices.len())
        || bytemuck::cast_slice::<Vertex, f32>(&mesh.vertices).iter().any(|v| !v.is_finite() || v.abs() > 1e15)
    {
        return None;
    }
    let data = VertexDataAdapter::new(bytemuck::cast_slice(&mesh.vertices), size_of::<Vertex>(), 0).ok()?;
    let clusters = meshopt::build_meshlets(&mesh.indices, &data, VERTICES, TRIANGLES, 0.0);
    let mut tiles = Vec::with_capacity(clusters.len());
    let mut indices = Vec::with_capacity(mesh.indices.len());
    let mut total = 0;
    for cluster in clusters.iter() {
        let local: Vec<_> = cluster.vertices.iter().map(|&i| mesh.vertices[i as usize]).collect();
        let bounds = Aabb::from_points(local.iter().map(|v| Vec3::from_array(v.position)));
        let fine: Vec<_> = cluster.triangles.iter().map(|&i| u32::from(i)).collect();
        let offset = indices.len() as u32;
        let global = |&i: &u32| cluster.vertices[i as usize];
        indices.extend(fine.iter().map(global));
        total += fine.len();
        let mut coarse_count = 0;
        let mut error = 0.0;
        if let Some((coarse, relative)) = simplify(&local, &fine) {
            coarse_count = coarse.len();
            indices.extend(coarse.iter().map(global));
            // Even a mathematically planar patch keeps the fine level when it fills much
            // of the screen. A zero quadric error does not imply identical pixel shading.
            error = bounds.size().max_element() * relative.max(1.0 / 48.0);
        }
        tiles.push(Tile {
            min: bounds.min.extend(error).to_array(),
            max: bounds.max.extend(0.0).to_array(),
            draw: [0, 0, offset, 0], // row stride zero distinguishes explicit indices from a terrain grid
            grid: [fine.len() as u32, coarse_count as u32, 0, 0],
        });
    }
    (total == mesh.indices.len() && !tiles.is_empty()).then_some(Prepared { tiles, indices })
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
            if still {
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

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::{Color, Material, SurfaceOpts, World};

    fn panel() -> MeshData {
        MeshData::quad_with(8.0, 8.0, SurfaceOpts { cell: Some(0.25), tile: None })
    }

    fn oriented_faces(indices: &[u32]) -> Vec<[u32; 3]> {
        let mut faces: Vec<_> = indices.as_chunks::<3>().0.iter().map(|&[a, b, c]| [a, b, c].min([b, c, a]).min([c, a, b])).collect();
        faces.sort_unstable();
        faces
    }

    #[test]
    fn curved_patches_keep_every_fine_face_and_match_each_shared_edge_at_either_level() {
        let mut mesh = panel();
        for v in &mut mesh.vertices {
            v.position[2] = 0.1 * (v.position[0] * v.position[1]).sin();
        }
        let book = prepare(&mesh).unwrap();
        let mut all = Vec::new();
        let mut mixed = Vec::new();
        for (i, tile) in book.tiles.iter().enumerate() {
            let at = tile.draw[2] as usize;
            let (n, m) = (tile.grid[0] as usize, tile.grid[1] as usize);
            let fine = &book.indices[at..at + n];
            let coarse = &book.indices[at + n..at + n + m];
            assert!(n <= TRIANGLES * 3 && m < n && n.is_multiple_of(3) && m.is_multiple_of(3));
            let bounds = Aabb::from_points(fine.iter().map(|&v| Vec3::from_array(mesh.vertices[v as usize].position)));
            assert_eq!(bounds.min.to_array(), tile.min[..3]);
            assert_eq!(bounds.max.to_array(), tile.max[..3]);
            if !coarse.is_empty() {
                assert!(tile.min[3] > 0.0 && tile.min[3].is_finite());
                assert_eq!(boundary(fine).unwrap(), boundary(coarse).unwrap());
            }
            all.extend_from_slice(fine);
            mixed.extend_from_slice(if i.is_multiple_of(2) && m > 0 { coarse } else { fine });
        }
        assert_eq!(oriented_faces(&all), oriented_faces(&mesh.indices));
        assert!(mixed.len() < all.len());
        assert_eq!(boundary(&mixed).unwrap(), boundary(&mesh.indices).unwrap());
        mesh.indices[7] = u32::MAX;
        assert!(prepare(&mesh).is_none());
    }

    // Simulate a worker preempted immediately after receiving a job. No sleeps, timing
    // assertions or racing threads: the test itself owns both worker channels.
    #[test]
    fn level_switch_cannot_admit_a_second_interactive_meshlet_snapshot() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        renderer.set_gpu_culling(true);
        if !renderer.gpu_culling() {
            return crate::test_support::unavailable("a device with the meshlet culling path is required");
        }
        let mut world = World::new();
        world.render.meshlet_lod = true;
        let id = world.assets.add_mesh(panel());
        let (sender, jobs) = mpsc::sync_channel::<Job>(1);
        let request = |r: &mut crate::Renderer, world: &World| {
            let mut stats = MeshletStats::default();
            r.plan_meshlets(world, true, false, &mut stats);
            let m = &mut r.meshlets;
            // Redirect both a pre-existing worker and a replacement worker to our queue.
            // This does not touch the state that controls snapshot admission or freshness.
            m.imports.sender = Some(sender.clone());
            assert!(m.imports.get(&world.assets, id, &mut m.patterns, usize::MAX, false, &mut stats).is_none());
        };

        request(&mut renderer, &world);
        let held = jobs.try_recv().expect("first snapshot was not admitted");
        world.note_scene_loaded("another.scene", true);
        request(&mut renderer, &world);
        assert!(matches!(jobs.try_recv(), Err(TryRecvError::Empty)), "generation change admitted an overlapping snapshot");

        // Same mesh id/uid/version deliberately survives the scene switch. A stale negative
        // result must not poison the new level or permanently block the worker slot.
        assert!(held.reply.try_send(None).is_err(), "stale receiver survived the level change");
        drop(held);
        request(&mut renderer, &world);
        let held = jobs.try_recv().expect("new level must be eligible once the old snapshot drains");

        // Off/on drops the cache too. A still frame can borrow the current mesh directly;
        // it must neither clone another snapshot nor wait for a retired worker.
        world.render.meshlet_lod = false;
        renderer.plan_meshlets(&world, true, false, &mut MeshletStats::default());
        world.render.meshlet_lod = true;
        request(&mut renderer, &world);
        assert!(matches!(jobs.try_recv(), Err(TryRecvError::Empty)));
        let m = &mut renderer.meshlets;
        assert!(m.imports.get(&world.assets, id, &mut m.patterns, usize::MAX, true, &mut MeshletStats::default()).is_some());
        assert!(held.reply.try_send(None).is_err());
    }

    #[test]
    fn retired_imports_move_only_the_live_suffix_and_discard_late_results() {
        let mut assets = Assets::new();
        let mut cache = Cache::default();
        let mut atlas = super::super::patterns();
        let mut ids = Vec::new();
        let rejected = assets.add_mesh(panel());
        for i in 0..4 {
            let id = assets.add_mesh(panel());
            if i == 3 {
                cache.insert(rejected, assets.mesh_uid(rejected), assets.mesh_version(rejected), None, &mut atlas);
            }
            cache.insert(id, assets.mesh_uid(id), assets.mesh_version(id), prepare(assets.mesh(id).unwrap()), &mut atlas);
            ids.push(id);
        }
        let [a, b, c, d] = ids[..] else { unreachable!() };
        let resident = |id| &cache.entries[&assets.mesh_uid(id)];
        let prefix = resident(a).words.end;
        // Give the surviving last mesh recognizable data and record its local patch addresses.
        let tail = resident(d).words.clone();
        let offsets: Vec<_> = resident(d).tiles.iter().map(|t| t.draw[2] as usize - tail.start).collect();
        atlas[tail.start..tail.end].reverse();
        let expected = [&atlas[..prefix], &atlas[tail]].concat();
        let (sender, result) = mpsc::sync_channel(1);
        let pending = assets.add_mesh(panel());
        cache.pending = Some(Pending { id: pending, uid: assets.mesh_uid(pending), version: assets.mesh_version(pending), result });
        assert!(assets.free_mesh(b) && assets.free_mesh(pending));
        let next = assets.add_mesh(panel());
        assert_eq!(next, pending);
        assets.update_mesh_vertices(c, panel().vertices);

        assert_eq!(cache.retire(&assets, &mut atlas), prefix);
        assert_eq!(atlas, expected);
        let moved = &cache.entries[&assets.mesh_uid(d)];
        assert_eq!(moved.words, prefix..expected.len());
        assert!(moved.tiles.iter().zip(offsets).all(|(t, local)| t.draw[2] as usize == prefix + local));
        assert!(cache.entries[&assets.mesh_uid(c)].tiles.is_empty(), "edits must not use a previous immutable snapshot");
        assert!(sender.send(prepare(assets.mesh(next).unwrap())).is_ok());
        cache.poll(&assets, &mut atlas, true);
        assert_eq!(atlas, expected, "a late result cannot repopulate the retired slot");
        assert_eq!(cache.entries.len(), 4);
        assert!(cache.entries[&assets.mesh_uid(rejected)].tiles.is_empty());
        assert_eq!(cache.retire(&assets, &mut atlas), expected.len());
    }

    #[test]
    fn repeated_asset_slot_reuse_keeps_index_budget_and_refreshes_same_size_gpu_ranges() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut r) = crate::test_support::gpu_renderer(96, 96) else { return };
        if !r.gpu_culling() {
            return;
        }
        r.set_occlusion(false);
        // Space for terrain + one panel, never two. A stale allocation must not force fallback.
        r.instance_binding_limit = 80 << 10;
        let mut world = World::new();
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        world.scene.background = Color::RED;
        world.scene.camera.position = Vec3::new(0.0, 0.0, 5.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(12.0);
        let mut reference = None;
        for shift in [0, 37, 143, 17] {
            let mark = world.assets.mark();
            // The same surface, but with a different permutation of equally many vertices.
            let mut geometry = panel();
            let n = geometry.vertices.len();
            geometry.vertices.rotate_left(shift);
            for i in &mut geometry.indices {
                *i = ((*i as usize + n - shift) % n) as u32;
            }
            let mesh = world
                .assets
                .add_mesh_with_source(geometry, MeshSource::Asset { asset: "slot.glb".into(), node: "board".into(), primitive: 0 });
            let level = world.assets.add_mesh_with_source(
                MeshData::quad(8.0, 8.0),
                MeshSource::AssetLod { asset: "slot.glb".into(), node: "board".into(), primitive: 0, level: 0 },
            );
            let id = world.spawn(mesh, Material::unlit(Color::GREEN));
            world.scene[id].lod.push((96.0, level));
            let original = reference.get_or_insert_with(|| r.screenshot(&world).unwrap());
            world.render.meshlet_lod = true;
            assert!(r.screenshot(&world).unwrap() == *original, "stale indices after reuse: {shift}");
            let cold = r.last_stats().meshlets;
            assert_eq!((cold.imports, cold.budget_fallbacks), (1, 0));
            assert!(cold.pattern_upload_bytes > 0);
            assert!(r.screenshot(&world).unwrap() == *original);
            assert_eq!(r.last_stats().meshlets.pattern_upload_bytes, 0);
            assert!(world.destroy_object(id));
            world.assets.rollback(mark);
            if shift == 37 {
                r.screenshot(&world).unwrap(); // also exercise a frame without a single drawable
            }
        }
    }

    #[test]
    fn gltf_meshlets_settle_without_a_frame_wait_and_zoom_restores_fine_detail() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut r) = crate::test_support::gpu_renderer(96, 96) else { return };
        r.set_occlusion(false);
        let mut world = World::new();
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        world.scene.background = Color::RED;
        world.scene.camera.position = Vec3::new(0.0, 0.0, 5.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(12.0);
        let mesh =
            world.assets.add_mesh_with_source(panel(), MeshSource::Asset { asset: "panel.glb".into(), node: "board".into(), primitive: 0 });
        let level = world.assets.add_mesh_with_source(
            MeshData::quad(8.0, 8.0),
            MeshSource::AssetLod { asset: "panel.glb".into(), node: "board".into(), primitive: 0, level: 0 },
        );
        let id = world.spawn(mesh, Material::unlit(Color::GREEN));
        world.scene[id].lod.push((96.0, level));
        let ordinary = r.screenshot(&world).unwrap();
        assert_ne!(ordinary.pixel(1, 1), ordinary.pixel(48, 48));
        assert_eq!(r.last_stats().meshlets.candidates, 0);
        world.render.meshlet_lod = true;
        r.draw_timed(&world).unwrap();
        let starting = r.last_stats().meshlets;
        assert_eq!(starting.imports, 0, "queue on the first interactive frame, draw the normal mesh");
        if !r.gpu_culling() {
            assert!(r.screenshot(&world).unwrap() == ordinary);
            return;
        }
        assert_eq!(starting.preparing, 1);
        assert!(r.screenshot(&world).unwrap() == ordinary, "the rendered silhouette must be unchanged");
        let cold = r.last_stats().meshlets;
        assert_eq!((cold.imports, cold.preparing, cold.chunks), (1, 0, 0));
        assert!(cold.pattern_upload_bytes > 0 && cold.tile_upload_bytes > 0);
        for _ in 0..4 {
            r.screenshot(&world).unwrap();
            if r.last_stats().meshlets.gpu_visible != 0 {
                break;
            }
        }
        let far = r.last_stats().meshlets;
        eprintln!("far imported: {far:?}");
        assert_eq!(far.gpu_visible, far.candidates);
        assert!(far.gpu_coarse > 0 && u64::from(far.gpu_triangles) < far.reference_triangles);
        assert_eq!((far.pattern_upload_bytes, far.tile_upload_bytes), (0, 0));
        // Zoom without changing eye distance. Culling and target error must be projection based.
        world.scene.camera.ortho = Some(1.0);
        for _ in 0..4 {
            assert!(r.screenshot(&world).unwrap().pixels.as_chunks::<4>().0.iter().all(|p| p[1] > p[0]), "a seam opened inside the panel");
            let stats = r.last_stats().meshlets;
            if stats.gpu_visible < stats.candidates && stats.gpu_coarse == 0 {
                break;
            }
        }
        let close = r.last_stats().meshlets;
        eprintln!("near imported: {close:?}");
        assert!(close.gpu_visible > 0 && close.gpu_visible < close.candidates);
        assert_eq!((close.gpu_coarse, close.pattern_upload_bytes), (0, 0));

        world.scene.camera.ortho = Some(12.0);
        let limit = r.instance_binding_limit;
        r.instance_binding_limit = 32 << 10;
        assert!(r.screenshot(&world).unwrap() == ordinary);
        assert_eq!(r.last_stats().meshlets.budget_fallbacks, 1);
        r.instance_binding_limit = limit;
        world.scene[id].lod.clear();
        assert!(r.screenshot(&world).unwrap() == ordinary);
        assert_eq!(r.last_stats().meshlets.imports, 0);
        world.scene[id].lod.push((96.0, level));
        world.assets.update_mesh_vertices(mesh, panel().vertices);
        assert!(r.screenshot(&world).unwrap() == ordinary);
        assert_eq!(r.last_stats().meshlets.imports, 0, "an edited source cannot reuse its old patches");
        world.render.meshlet_lod = false;
        assert!(r.screenshot(&world).unwrap() == ordinary);
        assert_eq!(r.last_stats().meshlets.buffer_bytes, 0);
    }
}

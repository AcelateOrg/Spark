//! Native static glTF meshlets. Keep the importer's whole-mesh choice, then split that
//! level into small independent patches. Each alternative indexes the same vertex buffer;
//! it is usable only if the patch's complete oriented boundary is unchanged.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};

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
    version: u64,
    tiles: Vec<Tile>,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<u64, Resident>,
    sender: Option<SyncSender<Job>>,
    pending: Option<Pending>,
}

impl Cache {
    fn insert(&mut self, uid: u64, version: u64, prepared: Option<Prepared>, atlas: &mut Vec<u32>) {
        let mut tiles = Vec::new();
        if let Some(item) = prepared {
            tiles = item.tiles;
            for tile in &mut tiles {
                tile.draw[2] += atlas.len() as u32;
            }
            atlas.extend(item.indices);
        }
        self.entries.insert(uid, Resident { version, tiles });
    }

    /// The caller discards the entire cache on world, level or asset-generation changes.
    /// A mutation or free-list reuse during the worker's snapshot must also invalidate it.
    pub(super) fn poll(&mut self, assets: &Assets, atlas: &mut Vec<u32>, still: bool) {
        let Some(pending) = &self.pending else { return };
        let result = if still {
            pending.result.recv().ok().flatten()
        } else {
            match pending.result.try_recv() {
                Ok(value) => value,
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) => return,
            }
        };
        let (id, uid, version) = (pending.id, pending.uid, pending.version);
        self.pending = None;
        if assets.mesh_uid(id) == uid && assets.mesh_version(id) == version {
            self.insert(uid, version, result, atlas);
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
                self.insert(uid, version, prepare(mesh), atlas);
            } else {
                if self.pending.is_none() {
                    let (reply, result) = mpsc::sync_channel(1);
                    if self.sender.is_none() {
                        self.sender = worker();
                    }
                    if self.sender.as_ref().is_some_and(|s| s.try_send(Job { mesh: mesh.clone(), reply }).is_ok()) {
                        self.pending = Some(Pending { id, uid, version, result });
                    } else {
                        self.insert(uid, version, None, atlas);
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

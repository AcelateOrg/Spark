//! Splits an imported mesh into patches with a coarser alternative each.

use meshopt::{SimplifyOptions, VertexDataAdapter};
use spark_core::{Aabb, MeshData, Vec3, Vertex};

use super::{Prepared, TRIANGLES, Tile};

const VERTICES: usize = 96;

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

pub(super) fn prepare(mesh: &MeshData) -> Option<Prepared> {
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

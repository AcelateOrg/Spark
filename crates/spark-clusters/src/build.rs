//! The hierarchy: clusters are grouped with their neighbours, every group is simplified to half with its border locked,
//! the result is cut into new clusters, and so on until little is left.

use std::collections::HashMap;

use meshopt::{SimplifyOptions, VertexDataAdapter};
use rayon::prelude::*;
use spark_types::glam::Vec3;
use spark_types::mesh::{Aabb, MeshData, Vertex};
use spark_types::virtual_mesh::{MAX_GROUP, MAX_TRIANGLES, MAX_VERTICES, NO_PARENT, NONE};

use crate::deviation::measure;
use crate::{Built, Options, Streams};

/// Clusters put into one group: enough that most edges lie inside it and can be simplified.
const GROUP: usize = 16;
const _: () = assert!(GROUP + GROUP / 3 < MAX_GROUP);
/// Share of the triangles a simplified group has to lose to be worth another level.
const WORTH: f32 = 0.85;
/// Share of the edge of a triangle that a wrong normal or UV on it may count as error: what is wrong about a triangle of
/// a few pixels can hardly be seen.
const SHADING: f32 = 0.25;
/// A surface that moved by less than this share of an edge kept its shape.
const CLOSE: f32 = 0.35;
/// Weights of normal, UV, tangent and color against the position. Tangents follow the normal and the UVs.
const WEIGHTS: [f32; 13] = [0.5, 0.5, 0.5, 0.1, 0.1, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.5];

pub(crate) struct Cluster {
    /// Corners as vertices of the original mesh.
    pub indices: Vec<u32>,
    pub bounds: [f32; 4],
    pub cone: u32,
    /// Sphere and size of the error of the group it was made from.
    pub lod: [f32; 4],
    pub error: f32,
    pub made_from: u32,
    pub level: u32,
}

pub(crate) struct Group {
    pub clusters: Vec<Cluster>,
    pub lod: [f32; 4],
    /// Error of its simplified version.
    pub error: f32,
    pub level: u32,
}

fn sphere(points: &[Vec3]) -> [f32; 4] {
    let center = Aabb::from_points(points.iter().copied()).center();
    let radius = points.iter().map(|p| p.distance(center)).fold(0.0, f32::max);
    center.extend(radius * 1.0001).to_array()
}

/// A sphere around spheres.
pub(crate) fn merge(spheres: impl Iterator<Item = [f32; 4]> + Clone) -> [f32; 4] {
    let part = |s: [f32; 4]| (Vec3::new(s[0], s[1], s[2]), s[3]);
    let around = spheres.clone().map(part).fold(Aabb::EMPTY, |b, (c, r)| b.union(&Aabb::new(c - r, c + r)));
    let center = around.center();
    let radius = spheres.map(part).map(|(c, r)| c.distance(center) + r).fold(0.0, f32::max);
    // The step up rounds: a parent must never come out smaller than its child.
    center.extend(radius * 1.00001).to_array()
}

/// The vertices a few triangles use, side by side: the optimizer's tables then have the size of the group.
struct Local {
    vertices: Vec<Vertex>,
    global: Vec<u32>,
    indices: Vec<u32>,
}

impl Local {
    fn new(mesh: &MeshData, indices: impl Iterator<Item = u32>) -> Self {
        let mut places = HashMap::new();
        let mut out = Self { vertices: Vec::new(), global: Vec::new(), indices: Vec::new() };
        for i in indices {
            let at = *places.entry(i).or_insert_with(|| {
                out.vertices.push(mesh.vertices[i as usize]);
                out.global.push(i);
                out.global.len() as u32 - 1
            });
            out.indices.push(at);
        }
        out
    }

    fn adapter(&self) -> Result<VertexDataAdapter<'_>, String> {
        VertexDataAdapter::new(bytemuck::cast_slice(&self.vertices), size_of::<Vertex>(), 0).map_err(|e| e.to_string())
    }

    /// Cuts triangles (local corners) into clusters.
    fn split(&self, indices: &[u32], from: &Origin) -> Result<Vec<Cluster>, String> {
        let data = self.adapter()?;
        let parts = meshopt::build_meshlets(indices, &data, MAX_VERTICES, MAX_TRIANGLES, 0.25);
        let clusters = parts.iter().map(|part| {
            let corners: Vec<u32> = part.triangles.iter().map(|&c| part.vertices[c as usize]).collect();
            let points: Vec<Vec3> = part.vertices.iter().map(|&v| Vec3::from_array(self.vertices[v as usize].position)).collect();
            let shape = meshopt::compute_cluster_bounds(&corners, &data);
            let bounds = sphere(&points);
            let [x, y, z] = shape.cone_axis_s8.map(|v| u32::from(v as u8));
            Cluster {
                indices: corners.iter().map(|&c| self.global[c as usize]).collect(),
                bounds,
                cone: x | y << 8 | z << 16 | u32::from(shape.cone_cutoff_s8 as u8) << 24,
                lod: from.lod.unwrap_or(bounds),
                error: from.error,
                made_from: NONE,
                level: from.level,
            }
        });
        Ok(clusters.collect())
    }
}

struct Origin {
    lod: Option<[f32; 4]>,
    error: f32,
    level: u32,
}

/// The first vertex at every place: vertices that differ only in UV or normal must be locked together.
fn places(mesh: &MeshData) -> Vec<u32> {
    let mut first: HashMap<[u32; 3], u32> = HashMap::with_capacity(mesh.vertices.len());
    // Adding zero turns -0 into 0.
    let key = |v: &Vertex| v.position.map(|x| (x + 0.0).to_bits());
    mesh.vertices.iter().enumerate().map(|(i, v)| *first.entry(key(v)).or_insert(i as u32)).collect()
}

struct Simple {
    indices: Vec<u32>,
    /// How far it is from the surface before.
    distance: f32,
    /// The error it can be seen by.
    seen: f32,
}

/// Simplifies a group to about half. The border stays; `None` when not enough comes off.
fn simplify(local: &Local, locks: &[bool]) -> Option<Simple> {
    let data = local.adapter().ok()?;
    let full = local.indices.len();
    let target = full / 6 * 3;
    let attributes = &bytemuck::cast_slice::<Vertex, f32>(&local.vertices)[3..];
    let points: Vec<Vec3> = local.vertices.iter().map(|v| Vec3::from_array(v.position)).collect();
    let enough = |indices: &[u32]| !indices.is_empty() && (indices.len() as f32) < full as f32 * WORTH;
    let mut best: Option<Simple> = None;
    // First as good as possible, then across the seams of UVs and normals. On the coarse levels normals and UVs are all
    // over the place, and the shape has to be told to come first.
    for (permissive, weight) in
        [(SimplifyOptions::None, 1.0), (SimplifyOptions::None, 0.1), (SimplifyOptions::Permissive, 1.0), (SimplifyOptions::Permissive, 0.1)]
    {
        let mut error = 0.0;
        let indices = meshopt::simplify_with_attributes_and_locks(
            &local.indices,
            &data,
            attributes,
            &WEIGHTS.map(|w| w * weight),
            size_of::<Vertex>(),
            locks,
            target,
            f32::MAX,
            SimplifyOptions::ErrorAbsolute | SimplifyOptions::Regularize | permissive,
            Some(&mut error),
        );
        if !enough(&indices) || !error.is_finite() {
            continue;
        }
        let (distance, edge) = measure(&points, &indices);
        if best.as_ref().is_none_or(|b| distance < b.distance) {
            best = Some(Simple { indices, distance, seen: distance.max((error / weight).min(edge * SHADING)) });
        }
        if distance < edge * CLOSE {
            break;
        }
    }
    if best.is_some() {
        return best;
    }
    // Then by brute force: loose leaves, grass. This one ignores normals and UVs altogether.
    let indices = meshopt::simplify_sloppy_with_locks(&local.indices, &data, locks, target, f32::MAX, None);
    enough(&indices).then(|| {
        let (distance, edge) = measure(&points, &indices);
        Simple { indices, distance, seen: distance.max(edge * SHADING) }
    })
}

/// Which clusters go together: neighbours that share many corners.
fn partition(mesh: &MeshData, places: &[u32], clusters: &[Cluster]) -> Result<Vec<Vec<usize>>, String> {
    if clusters.len() <= GROUP {
        return Ok(vec![(0..clusters.len()).collect()]);
    }
    let corners: Vec<u32> = clusters.iter().flat_map(|c| &c.indices).map(|&i| places[i as usize]).collect();
    let counts: Vec<u32> = clusters.iter().map(|c| c.indices.len() as u32).collect();
    let data = VertexDataAdapter::new(bytemuck::cast_slice(&mesh.vertices), size_of::<Vertex>(), 0).map_err(|e| e.to_string())?;
    let mut parts = vec![0; clusters.len()];
    let count = meshopt::partition_clusters_with_positions(&mut parts, &corners, &counts, &data, GROUP);
    let mut groups = vec![Vec::new(); count];
    for (cluster, &part) in parts.iter().enumerate() {
        groups[part as usize].push(cluster);
    }
    groups.retain(|g| !g.is_empty());
    Ok(groups)
}

/// Vertices on the border between groups, by place.
fn borders(places: &[u32], clusters: &[Cluster], groups: &[Vec<usize>]) -> Vec<bool> {
    let mut owner = vec![NONE; places.len()];
    let mut shared = vec![false; places.len()];
    for (g, group) in groups.iter().enumerate() {
        for &i in group.iter().flat_map(|&c| &clusters[c].indices) {
            let at = places[i as usize] as usize;
            shared[at] |= owner[at] != NONE && owner[at] != g as u32;
            owner[at] = g as u32;
        }
    }
    shared
}

enum Outcome {
    /// The group and the clusters of its simplified version.
    Simpler(Group, Vec<Cluster>),
    /// Not enough came off. These clusters try again with other neighbours.
    Stuck(Vec<Cluster>),
}

fn level(mesh: &MeshData, places: &[u32], shared: &[bool], members: Vec<Cluster>, level: u32) -> Result<Outcome, String> {
    if members.len() < 2 {
        return Ok(Outcome::Stuck(members));
    }
    let local = Local::new(mesh, members.iter().flat_map(|c| &c.indices).copied());
    let locks: Vec<bool> = local.global.iter().map(|&i| shared[places[i as usize] as usize]).collect();
    let Some(Simple { indices, seen, .. }) = simplify(&local, &locks) else { return Ok(Outcome::Stuck(members)) };
    // The steps grow from level to level, so the last one stands for all of them.
    let error = members.iter().map(|c| c.error).fold(seen, f32::max);
    let lod = merge(members.iter().map(|c| c.lod));
    let next = local.split(&indices, &Origin { lod: Some(lod), error, level: level + 1 })?;
    Ok(Outcome::Simpler(Group { clusters: members, lod, error, level }, next))
}

pub(crate) fn build(mesh: &MeshData, streams: Streams<'_>, options: Options, cancel: &dyn Fn() -> bool) -> Result<Built, String> {
    let places = places(mesh);
    // Triangles without an area only cost: nobody sees them.
    let solid = mesh.indices.as_chunks::<3>().0.iter().filter(|t| {
        let [a, b, c] = t.map(|i| places[i as usize]);
        a != b && b != c && a != c
    });
    let all: Vec<u32> = solid.flatten().copied().collect();
    if all.len() / 3 < crate::MIN_TRIANGLES {
        return Err("most triangles of the mesh have no area".into());
    }
    let whole = Local { vertices: mesh.vertices.clone(), global: (0..mesh.vertices.len() as u32).collect(), indices: Vec::new() };
    let mut pending = whole.split(&all, &Origin { lod: None, error: 0.0, level: 0 })?;
    drop(whole);
    let mut groups: Vec<Group> = Vec::new();
    let mut number = 0;
    while !pending.is_empty() {
        if cancel() {
            return Err("cancelled".into());
        }
        let parts = partition(mesh, &places, &pending)?;
        let shared = borders(&places, &pending, &parts);
        let mut slots: Vec<Option<Cluster>> = pending.into_iter().map(Some).collect();
        let work: Vec<Vec<Cluster>> = parts.into_iter().map(|part| part.into_iter().filter_map(|c| slots[c].take()).collect()).collect();
        let made: Vec<Outcome> =
            work.into_par_iter().map(|members| level(mesh, &places, &shared, members, number)).collect::<Result<_, _>>()?;
        number += 1;
        // Nothing got simpler: this is the coarse end.
        let last = made.iter().all(|one| matches!(one, Outcome::Stuck(_)));
        pending = Vec::new();
        for one in made {
            match one {
                Outcome::Simpler(group, mut next) => {
                    next.iter_mut().for_each(|c| c.made_from = groups.len() as u32);
                    groups.push(group);
                    pending.append(&mut next);
                }
                Outcome::Stuck(clusters) if last => {
                    let lod = merge(clusters.iter().map(|c| c.lod));
                    groups.push(Group { clusters, lod, error: NO_PARENT, level: number - 1 });
                }
                Outcome::Stuck(mut clusters) => pending.append(&mut clusters),
            }
        }
    }
    crate::pages::assemble(mesh, streams, options, groups)
}

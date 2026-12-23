//! Lays the finished groups out: a tree over them for the renderer to walk, pages from coarse to fine, and the stand-in.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use spark_types::glam::Vec3;
use spark_types::mesh::{Aabb, MeshData};
use spark_types::virtual_mesh::{
    CLUSTER_RECORDS, FANOUT, Group as Place, NO_PARENT, NONE, Node, PAGE_RECORDS, Page, PageSource, Record, VirtualMesh, VirtualTable,
    pack_vertex,
};

use crate::build::{Cluster, Group, merge};
use crate::{Built, Options, Streams};

/// Size of the coarse end that never leaves, in records, beside the groups that have nothing coarser.
const COARSE: usize = PAGE_RECORDS / 2;

/// Position along a curve that keeps neighbours together.
fn morton(p: Vec3, bounds: &Aabb) -> u32 {
    let spread = |v: f32| (0..10).fold(0u32, |out, bit| out | ((v * 1023.0) as u32 >> bit & 1) << (bit * 3));
    let q = ((p - bounds.min) / bounds.size().max(Vec3::splat(1e-20))).clamp(Vec3::ZERO, Vec3::ONE);
    spread(q.x) | spread(q.y) << 1 | spread(q.z) << 2
}

fn center(s: &[f32; 4]) -> Vec3 {
    Vec3::new(s[0], s[1], s[2])
}

/// The clusters of a group as records, places counted from the start of the page.
fn write(mesh: &MeshData, streams: Streams<'_>, group: &Group, page: &mut Vec<Record>) {
    let head = page.len();
    page.resize(head + group.clusters.len() * CLUSTER_RECORDS, [0; 4]);
    for (i, cluster) in group.clusters.iter().enumerate() {
        let mut local: HashMap<u32, u32> = HashMap::new();
        let mut vertices: Vec<u32> = Vec::new();
        let corners: Vec<u32> = cluster
            .indices
            .iter()
            .map(|&v| {
                *local.entry(v).or_insert_with(|| {
                    vertices.push(v);
                    vertices.len() as u32 - 1
                })
            })
            .collect();
        let first_vertex = page.len() as u32;
        page.extend(vertices.iter().flat_map(|&v| pack_vertex(&mesh.vertices[v as usize])));
        let first_extra = if streams.uv2.is_some() || streams.sheen.is_some() { page.len() as u32 } else { 0 };
        if first_extra != 0 {
            page.extend(vertices.iter().flat_map(|&v| {
                let uv = mesh.vertices[v as usize].uv;
                let [x, y] = streams.uv2.map_or(uv, |s| s[v as usize]);
                let sheen = streams.sheen.map_or([uv[0], uv[1], uv[0], uv[1]], |s| s[v as usize]);
                [[x.to_bits(), y.to_bits(), 0, 0], sheen.map(f32::to_bits)]
            }));
        }
        let first_triangle = page.len() as u32;
        let words: Vec<u32> = corners.as_chunks::<3>().0.iter().map(|[a, b, c]| a | b << 7 | c << 14).collect();
        page.extend(words.chunks(4).map(|four| std::array::from_fn(|k| four.get(k).copied().unwrap_or(0))));
        let counts = vertices.len() as u32 | (words.len() as u32) << 8 | cluster.level.min(255) << 16;
        let at = head + i * CLUSTER_RECORDS;
        page[at] = cluster.bounds.map(f32::to_bits);
        page[at + 1] = cluster.lod.map(f32::to_bits);
        page[at + 2] = [cluster.error.to_bits(), cluster.cone, first_vertex, first_triangle];
        page[at + 3] = [counts, cluster.made_from, first_extra, 0];
    }
}

/// How many records [`write`] will need, a little more at most.
fn size(group: &Group, extra: bool) -> usize {
    let per_vertex = if extra { 4 } else { 2 };
    let one = |c: &Cluster| {
        let distinct = c.indices.iter().collect::<BTreeSet<_>>().len();
        CLUSTER_RECORDS + distinct * per_vertex + (c.indices.len() / 3).div_ceil(4)
    };
    group.clusters.iter().map(one).sum()
}

/// Joins runs of nodes under new parents until one is left. Children always stand before their parent.
fn join(nodes: &mut Vec<Node>, mut row: Vec<(Node, u32)>) -> (Node, u32) {
    while row.len() > 1 {
        let parents = row.chunks(FANOUT).map(|children| {
            let first = nodes.len() as u32;
            nodes.extend(children.iter().map(|c| c.0));
            let node = Node {
                lod: merge(children.iter().map(|c| c.0.lod)),
                bounds: merge(children.iter().map(|c| c.0.bounds)),
                error: children.iter().map(|c| c.0.error).fold(0.0, f32::max),
                first,
                count: children.len() as u32,
                group: NONE,
            };
            (node, 1 + children.iter().map(|c| c.1).max().unwrap_or(0))
        });
        row = parents.collect();
    }
    row.pop().unwrap_or_default()
}

fn tree(groups: &[Group], order: &[usize]) -> (Vec<Node>, u32) {
    let mut nodes = Vec::new();
    // One tree for each level, so that whole levels drop out at once, then one over their roots.
    let mut levels: Vec<Vec<(Node, u32)>> = Vec::new();
    for &g in order {
        let group = &groups[g];
        let level = group.level as usize;
        levels.resize_with(levels.len().max(level + 1), Vec::new);
        let leaf = Node {
            lod: group.lod,
            bounds: merge(group.clusters.iter().map(|c| c.bounds)),
            error: group.error,
            first: 0,
            count: 0,
            group: g as u32,
        };
        levels[level].push((leaf, 1));
    }
    let roots = levels.into_iter().filter(|l| !l.is_empty()).map(|row| join(&mut nodes, row)).collect();
    let (root, depth) = join(&mut nodes, roots);
    nodes.push(root);
    (nodes, depth)
}

/// The finest cut with at most `limit` triangles.
fn cut(groups: &[Group], limit: usize) -> f32 {
    let count = |error: f32| -> usize {
        groups.iter().filter(|g| g.error > error).flat_map(|g| &g.clusters).filter(|c| c.error <= error).map(|c| c.indices.len() / 3).sum()
    };
    let mut errors: Vec<f32> = groups.iter().map(|g| g.error).filter(|&e| e < NO_PARENT).collect();
    errors.push(0.0);
    errors.sort_unstable_by(f32::total_cmp);
    let at = errors.partition_point(|&e| count(e) > limit);
    errors[at.min(errors.len() - 1)]
}

/// The clusters whose errors stay below `error`, as an ordinary mesh.
fn fallback(mesh: &MeshData, groups: &[Group], error: f32) -> (MeshData, Vec<u32>) {
    let mut places: HashMap<u32, u32> = HashMap::new();
    let mut kept = Vec::new();
    let mut out = MeshData { shape: mesh.shape, ..MeshData::default() };
    let clusters = groups.iter().filter(|g| g.error > error).flat_map(|g| &g.clusters).filter(|c| c.error <= error);
    for &i in clusters.flat_map(|c| &c.indices) {
        let at = *places.entry(i).or_insert_with(|| {
            kept.push(i);
            out.vertices.push(mesh.vertices[i as usize]);
            kept.len() as u32 - 1
        });
        out.indices.push(at);
    }
    (out, kept)
}

pub(crate) fn assemble(mesh: &MeshData, streams: Streams<'_>, options: Options, groups: Vec<Group>) -> Result<Built, String> {
    let bounds = mesh.bounds();
    let extra = streams.uv2.is_some() || streams.sheen.is_some();
    // Groups without a coarser version first, then from coarse to fine, neighbours side by side.
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_cached_key(|&g| {
        let group = &groups[g];
        (group.error < NO_PARENT, std::cmp::Reverse(group.level), morton(center(&group.lod), &bounds))
    });
    let mut pages: Vec<Page> = Vec::new();
    let mut data: Vec<Vec<Record>> = Vec::new();
    let mut table = vec![Place::default(); groups.len()];
    let mut always = 0;
    let mut open = (Page::default(), Vec::new());
    for &g in &order {
        let group = &groups[g];
        let needed = size(group, extra);
        let last = group.error >= NO_PARENT;
        let (page, records) = &mut open;
        if !records.is_empty() && (records.len() + needed > PAGE_RECORDS || (page.pinned && !last && always >= COARSE)) {
            pages.push(std::mem::take(page));
            data.push(std::mem::take(records));
        }
        page.pinned |= last || always < COARSE;
        table[g] = Place { page: pages.len() as u32, first: records.len() as u32, clusters: group.clusters.len() as u32 };
        write(mesh, streams, group, records);
        page.records = records.len() as u32;
        always += if page.pinned { needed } else { 0 };
    }
    pages.push(open.0);
    data.push(open.1);
    // A cluster made from a group is what stands in while the group is not loaded.
    let mut parents = vec![BTreeSet::new(); pages.len()];
    for (g, group) in groups.iter().enumerate() {
        for from in group.clusters.iter().map(|c| c.made_from).filter(|&f| f != NONE) {
            let (child, own) = (table[from as usize].page, table[g].page);
            if child != own {
                parents[child as usize].insert(own);
            }
        }
    }
    for (page, parents) in pages.iter_mut().zip(parents) {
        page.parents = parents.into_iter().collect();
    }
    let (nodes, depth) = tree(&groups, &order);
    let stand_in_error = cut(&groups, options.fallback);
    let (stand_in, kept) = fallback(mesh, &groups, stand_in_error);
    let table = VirtualTable {
        root: nodes.len() as u32 - 1,
        depth,
        bounds,
        triangles: mesh.triangle_count() as u64,
        clusters: groups.iter().map(|g| g.clusters.len() as u32).sum(),
        levels: groups.iter().map(|g| g.level + 1).max().unwrap_or(0),
        stand_in_error,
        extra,
        alpha: mesh.vertices.iter().any(|v| v.color[3] < 1.0),
        nodes,
        groups: table,
        pages,
    };
    table.check()?;
    Ok(Built { mesh: VirtualMesh { table: Arc::new(table), source: PageSource::Memory(data) }, fallback: stand_in, kept })
}

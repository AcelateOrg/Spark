//! Lays the triangles of a mesh out flat, so that every point of the surface has a texel of its own.
//!
//! Neighbours that face about the same way form a piece, each piece is pressed flat along its normal, and the pieces
//! are packed in rows. Pieces are cut at hard edges, where light changes anyway.

use std::collections::HashMap;

use glam::{Vec2, Vec3};

use super::Shape;
use crate::MeshData;

/// How far a triangle may turn away from the first one of its piece (cosine).
const SAME_SIDE: f32 = 0.72;
/// Empty texels around a piece, so that filtering never reaches the next one.
const GAP: f32 = 1.0;

pub(super) struct Flat {
    pub shape: Shape,
    /// Triangles over the vertices of the shape.
    pub indices: Vec<u32>,
    /// The original vertex of every one.
    pub from: Vec<u32>,
    /// Places in texels.
    pub uvs: Vec<Vec2>,
    pub size: [u32; 2],
}

struct Piece {
    triangles: Vec<u32>,
    axes: (Vec3, Vec3),
    low: Vec2,
    /// Texels, gap included.
    size: [u32; 2],
}

/// `points`: the vertices at the size they have in the world. `density`: texels per metre. The result is at most
/// `most` texels wide and high; for that the density drops if it has to.
pub(super) fn unwrap(mesh: &MeshData, points: &[Vec3], mut density: f32, most: u32) -> Option<Flat> {
    let triangles = mesh.indices.as_chunks::<3>().0;
    if triangles.is_empty() || triangles.iter().flatten().any(|&i| i as usize >= points.len()) {
        return None;
    }
    let mut pieces = pieces(points, triangles);
    loop {
        for piece in &mut pieces {
            measure(piece, points, triangles, density);
        }
        let (places, size) = pack(&pieces.iter().map(|p| p.size).collect::<Vec<_>>());
        if size[0] <= most && size[1] <= most {
            return Some(lay(points, triangles, &pieces, &places, size, density));
        }
        density *= (most as f32 / size[0].max(size[1]) as f32).min(0.9);
        if density < 1e-4 {
            return None;
        }
    }
}

fn pieces(points: &[Vec3], triangles: &[[u32; 3]]) -> Vec<Piece> {
    let normal = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|i| points[i as usize]);
        (b - a).cross(c - a)
    };
    // Vertices at one place count as one: smooth shapes often repeat them for their texture.
    let mut same: HashMap<[u32; 3], u32> = HashMap::new();
    let weld: Vec<u32> = points
        .iter()
        .map(|p| {
            let next = same.len() as u32;
            *same.entry((*p + Vec3::ZERO).to_array().map(f32::to_bits)).or_insert(next)
        })
        .collect();
    let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    let sides = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|i| weld[i as usize]);
        [(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b)))
    };
    for (i, t) in triangles.iter().enumerate() {
        for edge in sides(t) {
            edges.entry(edge).or_default().push(i as u32);
        }
    }
    let normals: Vec<Vec3> = triangles.iter().map(normal).collect();
    let mut order: Vec<u32> = (0..triangles.len() as u32).collect();
    order.sort_by(|&a, &b| normals[b as usize].length_squared().total_cmp(&normals[a as usize].length_squared()).then(a.cmp(&b)));
    let mut taken = vec![false; triangles.len()];
    let mut out = Vec::new();
    for first in order {
        if std::mem::replace(&mut taken[first as usize], true) {
            continue;
        }
        let facing = normals[first as usize].normalize_or(Vec3::Y);
        let mut list = vec![first];
        let mut at = 0;
        while at < list.len() {
            for edge in sides(&triangles[list[at] as usize]) {
                for &next in &edges[&edge] {
                    let n = normals[next as usize].normalize_or(facing);
                    if !taken[next as usize] && n.dot(facing) > SAME_SIDE {
                        taken[next as usize] = true;
                        list.push(next);
                    }
                }
            }
            at += 1;
        }
        // Along the longest side of the first triangle: a wall then lies straight and wastes nothing.
        let [a, b, c] = triangles[first as usize].map(|i| points[i as usize]);
        let side = [b - a, c - b, a - c].into_iter().min_by(|x, y| rank(*x, facing).total_cmp(&rank(*y, facing))).unwrap_or(Vec3::X);
        let x = (side - facing * side.dot(facing)).normalize_or(facing.any_orthonormal_vector());
        out.push(Piece { triangles: list, axes: (x, facing.cross(x)), low: Vec2::ZERO, size: [0; 2] });
    }
    out
}

/// Prefers a side along one of the world axes, then a long one. The diagonal of a rectangle is neither.
fn rank(side: Vec3, facing: Vec3) -> f32 {
    let flat = side - facing * side.dot(facing);
    let straight = flat.normalize_or_zero().abs().max_element() > 0.9999;
    if straight { -1e6 - flat.length() } else { -flat.length() }
}

fn measure(piece: &mut Piece, points: &[Vec3], triangles: &[[u32; 3]], density: f32) {
    let (mut low, mut high) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
    for &i in piece.triangles.iter().flat_map(|&t| &triangles[t as usize]) {
        let p = flat(piece.axes, points[i as usize]);
        (low, high) = (low.min(p), high.max(p));
    }
    piece.low = low;
    // The outline runs through the middle of the outer texels, so there is one more texel than there are steps.
    let texels = ((high - low) * density).ceil().max(Vec2::ZERO) + 1.0 + 2.0 * GAP;
    piece.size = [texels.x.min(1e6) as u32, texels.y.min(1e6) as u32];
}

fn flat(axes: (Vec3, Vec3), p: Vec3) -> Vec2 {
    Vec2::new(p.dot(axes.0), p.dot(axes.1))
}

/// Rows of rectangles, the high ones first. Returns the corner of each and the size of all.
pub(super) fn pack(sizes: &[[u32; 2]]) -> (Vec<[u32; 2]>, [u32; 2]) {
    let area: u64 = sizes.iter().map(|s| u64::from(s[0]) * u64::from(s[1])).sum();
    let width = sizes.iter().map(|s| s[0]).max().unwrap_or(0).max(((area as f64).sqrt() * 1.05).ceil() as u32);
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(sizes[i][1]), i));
    let mut out = vec![[0; 2]; sizes.len()];
    let (mut x, mut y, mut row, mut right) = (0, 0, 0, 0);
    for i in order {
        let [w, h] = sizes[i];
        if x + w > width {
            (x, y, row) = (0, y + row, 0);
        }
        out[i] = [x, y];
        (x, row) = (x + w, row.max(h));
        right = right.max(x);
    }
    (out, [right, y + row])
}

fn lay(points: &[Vec3], triangles: &[[u32; 3]], pieces: &[Piece], places: &[[u32; 2]], size: [u32; 2], density: f32) -> Flat {
    let mut owner: Vec<Option<u32>> = vec![None; points.len()];
    let whole = pieces.iter().enumerate().all(|(piece, p)| {
        p.triangles.iter().flat_map(|&t| &triangles[t as usize]).all(|&i| *owner[i as usize].get_or_insert(piece as u32) == piece as u32)
    });
    let place = |piece: usize, i: u32| {
        let p = &pieces[piece];
        let corner = Vec2::new(places[piece][0] as f32, places[piece][1] as f32);
        corner + GAP + 0.5 + (flat(p.axes, points[i as usize]) - p.low) * density
    };
    let (indices, from, uvs);
    if whole {
        indices = triangles.as_flattened().to_vec();
        from = (0..points.len() as u32).collect();
        uvs = owner.iter().enumerate().map(|(i, piece)| piece.map_or(Vec2::ZERO, |p| place(p as usize, i as u32))).collect();
    } else {
        let mut new: HashMap<(u32, u32), u32> = HashMap::new();
        let (mut list, mut old, mut at) = (vec![0; triangles.len() * 3], Vec::new(), Vec::new());
        for (piece, p) in pieces.iter().enumerate() {
            for &t in &p.triangles {
                for (corner, &i) in triangles[t as usize].iter().enumerate() {
                    list[t as usize * 3 + corner] = *new.entry((piece as u32, i)).or_insert_with(|| {
                        old.push(i);
                        at.push(place(piece, i));
                        old.len() as u32 - 1
                    });
                }
            }
        }
        (indices, from, uvs) = (list, old, at);
    }
    let whole_size = Vec2::new(size[0] as f32, size[1] as f32);
    let packed = uvs.iter().map(|uv: &Vec2| (*uv / whole_size * 65535.0).round().to_array().map(|v| v as u16)).collect();
    let split = (!whole).then(|| (from.clone(), indices.clone()));
    Flat { shape: Shape { split, uvs: packed }, indices, from, uvs, size }
}

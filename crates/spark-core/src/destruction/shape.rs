//! Splits a closed mesh into the cells of a 3D Voronoi diagram. Every cell keeps its part of the surface with the
//! normals, the texture coordinates and the material it had, and gets caps where the cell cut the inside open.

use std::collections::HashMap;

use glam::{Mat4, Vec2, Vec3};

use super::{Plane, plane_basis, rand01};
use crate::mesh::{Aabb, MeshData, ShapeHint, Vertex};

/// Slot of the triangles that were inside.
pub(super) const INSIDE: u32 = u32::MAX;
/// This share of the edges may have no neighbour before a mesh counts as open.
const OPEN_EDGES: f32 = 0.02;
/// Tests of a point against a triangle that placing the cells may cost.
const PLACE_BUDGET: usize = 20_000_000;
/// More loose parts than this in one cell stay one chunk: they are leaves or rivets, not pieces of a wall.
const MAX_PARTS: usize = 4;

/// A part of the object: its mesh, where it is in the object's space, and the slot of its material.
pub(super) struct Source<'a> {
    pub mesh: &'a MeshData,
    pub place: Mat4,
    pub slot: u32,
}

/// One piece: a mesh for every slot it has something of, centred on `centroid`.
#[derive(Clone, Debug)]
pub(super) struct Piece {
    pub centroid: Vec3,
    pub volume: f32,
    pub meshes: Vec<(u32, MeshData)>,
}

#[derive(Clone, Copy)]
struct Tri {
    v: [Vertex; 3],
    slot: u32,
}

fn at(v: &Vertex) -> Vec3 {
    Vec3::from_array(v.position)
}

pub(crate) fn mix(a: &Vertex, b: &Vertex, t: f32) -> Vertex {
    let two = |a: [f32; 2], b: [f32; 2]| Vec2::from_array(a).lerp(Vec2::from_array(b), t).to_array();
    let three = |a: [f32; 3], b: [f32; 3]| Vec3::from_array(a).lerp(Vec3::from_array(b), t);
    let four = |a: [f32; 4], b: [f32; 4]| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
    let mut tangent: [f32; 4] = four(a.tangent, b.tangent);
    tangent[3] = a.tangent[3];
    Vertex {
        position: three(a.position, b.position).to_array(),
        normal: three(a.normal, b.normal).normalize_or(Vec3::from_array(a.normal)).to_array(),
        uv: two(a.uv, b.uv),
        tangent,
        color: four(a.color, b.color),
    }
}

/// `None` when the surface is not closed or holds no volume.
pub(super) fn split(sources: &[Source], pieces: u32, seed: u64) -> Option<Vec<Piece>> {
    let mut tris = soup(sources);
    let bounds = Aabb::from_points(tris.iter().flat_map(|t| t.v.iter().map(at)));
    let eps = bounds.size().max_element() * 1e-5;
    if tris.len() < 4 || eps.is_nan() || eps <= 0.0 || !closed(&tris, eps) {
        return None;
    }
    let (volume, _) = measure(&tris);
    if volume.abs() < bounds.size().element_product() * 1e-5 {
        return None;
    }
    if volume < 0.0 {
        for t in &mut tris {
            t.v.swap(1, 2);
        }
    }
    let sites = place(&tris, bounds, pieces as usize, seed);
    let order: Vec<usize> = (0..sites.len()).collect();
    let cells = crate::tasks::map(&order, 1, |&i| {
        let site = sites[i];
        // Near cells cut most, so the far ones have little left to look at.
        let mut others: Vec<Vec3> = sites.iter().enumerate().filter(|&(j, _)| j != i).map(|(_, &s)| s).collect();
        others.sort_by(|a, b| a.distance_squared(site).total_cmp(&b.distance_squared(site)));
        let mut cell = std::borrow::Cow::Borrowed(&tris[..]);
        for other in others {
            let Some(normal) = (other - site).try_normalize() else { continue };
            let plane = Plane::new(normal, normal.dot((site + other) * 0.5));
            if cell.iter().any(|t| t.v.iter().any(|v| plane.signed_distance(at(v)) > eps)) {
                cell = cut(&cell, plane, bounds, eps).into();
            }
        }
        parts(cell.into_owned(), eps).iter().filter_map(|part| piece(part, volume.abs())).collect::<Vec<Piece>>()
    });
    let out: Vec<Piece> = cells.into_iter().flatten().collect();
    (!out.is_empty()).then_some(out)
}

/// All triangles in the object's space.
fn soup(sources: &[Source]) -> Vec<Tri> {
    let mut out = Vec::new();
    for source in sources {
        let turn = glam::Mat3::from_mat4(source.place);
        let normals = turn.inverse().transpose();
        let flipped = turn.determinant() < 0.0;
        let place = |v: &Vertex| {
            let tangent = turn * Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
            Vertex {
                position: source.place.transform_point3(at(v)).to_array(),
                normal: (normals * Vec3::from_array(v.normal)).normalize_or(Vec3::Y).to_array(),
                tangent: tangent.normalize_or_zero().extend(if flipped { -v.tangent[3] } else { v.tangent[3] }).to_array(),
                ..*v
            }
        };
        for t in source.mesh.indices.as_chunks::<3>().0 {
            let get = |i: u32| source.mesh.vertices.get(i as usize).map(place);
            let (Some(a), Some(b), Some(c)) = (get(t[0]), get(t[1]), get(t[2])) else { continue };
            let v = if flipped { [a, c, b] } else { [a, b, c] };
            if v.iter().all(|v| at(v).is_finite()) {
                out.push(Tri { v, slot: source.slot });
            }
        }
    }
    out
}

/// Whether the surface of a mesh is closed, but for a few edges.
pub fn is_closed(mesh: &MeshData) -> bool {
    let tris = soup(&[Source { mesh, place: Mat4::IDENTITY, slot: 0 }]);
    let eps = mesh.bounds().size().max_element() * 1e-5;
    tris.len() >= 4 && eps > 0.0 && closed(&tris, eps)
}

/// The number of every point when those within `size` of one another count as one, and how many are left.
pub fn weld(points: impl IntoIterator<Item = Vec3>, size: f32) -> (Vec<u32>, usize) {
    let mut weld = Weld::new(size.max(f32::MIN_POSITIVE));
    let ids = points.into_iter().map(|p| weld.add(p) as u32).collect();
    (ids, weld.count)
}

/// Gives points that lie on one another one number.
struct Weld {
    cells: HashMap<[i64; 3], Vec<(Vec3, usize)>>,
    size: f32,
    count: usize,
}

impl Weld {
    fn new(size: f32) -> Self {
        Self { cells: HashMap::new(), size, count: 0 }
    }

    fn add(&mut self, p: Vec3) -> usize {
        // Cells are much wider than the distance, so most points are near one cell only.
        let key = |p: Vec3| (p / (self.size * 8.0)).floor().to_array().map(|v| v as i64);
        let (low, high) = (key(p - self.size), key(p + self.size));
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let near = self.cells.get(&[x, y, z]);
                    let near = near.and_then(|c| c.iter().find(|(q, _)| q.distance_squared(p) <= self.size * self.size));
                    if let Some(&(_, id)) = near {
                        return id;
                    }
                }
            }
        }
        self.cells.entry(key(p)).or_default().push((p, self.count));
        self.count += 1;
        self.count - 1
    }
}

/// Every edge has a triangle on both sides, but for a few.
fn closed(tris: &[Tri], eps: f32) -> bool {
    let mut weld = Weld::new(eps * 4.0);
    let mut edges: HashMap<(usize, usize), i32> = HashMap::new();
    let mut total = 0;
    for t in tris {
        let ids = t.v.map(|v| weld.add(at(&v)));
        for (a, b) in [(ids[0], ids[1]), (ids[1], ids[2]), (ids[2], ids[0])] {
            if a != b {
                total += 1;
                *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            }
        }
    }
    let open: i32 = edges.values().map(|n| n.abs()).sum();
    total > 0 && open as f32 <= total as f32 * OPEN_EDGES
}

/// Volume and its centre.
fn measure(tris: &[Tri]) -> (f32, Vec3) {
    // Around a point of the mesh: far from the origin the small differences would drown.
    let Some(origin) = tris.first().map(|t| at(&t.v[0])) else { return (0.0, Vec3::ZERO) };
    let (mut sum, mut weighted) = (0.0f64, glam::DVec3::ZERO);
    for t in tris {
        let [a, b, c] = t.v.map(|v| (at(&v) - origin).as_dvec3());
        let part = a.dot(b.cross(c));
        sum += part;
        weighted += (a + b + c) * part;
    }
    let centre = if sum.abs() > 0.0 { weighted / (4.0 * sum) } else { glam::DVec3::ZERO };
    ((sum / 6.0) as f32, origin + centre.as_vec3())
}

/// Centres of the cells, inside the mesh as far as it can be found quickly.
fn place(tris: &[Tri], bounds: Aabb, count: usize, seed: u64) -> Vec<Vec3> {
    let mut rng = seed ^ super::SPLITMIX_GOLDEN;
    let mut tries = (PLACE_BUDGET / tris.len()).clamp(count, count * 200);
    let mut out: Vec<Vec3> = Vec::with_capacity(count);
    while out.len() < count {
        let p = bounds.min + Vec3::new(rand01(&mut rng), rand01(&mut rng), rand01(&mut rng)) * bounds.size();
        tries = tries.saturating_sub(1);
        if tries == 0 || inside(tris, p) {
            out.push(p);
        }
    }
    out
}

/// Counts the surfaces a ray up from the point goes through.
fn inside(tris: &[Tri], p: Vec3) -> bool {
    let mut winding = 0;
    for t in tris {
        let [a, b, c] = t.v.map(|v| at(&v) - p);
        let side = |a: Vec3, b: Vec3| a.x * b.z - a.z * b.x;
        let (u, v, w) = (side(b, c), side(c, a), side(a, b));
        let sum = u + v + w;
        // One rule for the two triangles of an edge the ray runs into: 0 counts as positive.
        let (up, down) = (u >= 0.0 && v >= 0.0 && w >= 0.0, u < 0.0 && v < 0.0 && w < 0.0);
        if (up || down) && sum != 0.0 && (a.y * u + b.y * v + c.y * w) / sum > 0.0 {
            winding += if down { 1 } else { -1 };
        }
    }
    winding != 0
}

/// Keeps what is behind the plane and closes the cut.
fn cut(tris: &[Tri], plane: Plane, bounds: Aabb, eps: f32) -> Vec<Tri> {
    let (u, v) = plane_basis(plane.normal);
    let flat = |p: Vec3| Vec2::new(p.dot(u), p.dot(v));
    let mut out = Vec::with_capacity(tris.len());
    let mut rim: Vec<[Vec2; 2]> = Vec::new();
    for t in tris {
        let d = t.v.map(|v| {
            let d = plane.signed_distance(at(&v));
            if d.abs() <= eps { 0.0 } else { d }
        });
        let level = d == [0.0; 3];
        if !level && d.iter().all(|&d| d >= 0.0) {
            continue;
        }
        if level && (at(&t.v[1]) - at(&t.v[0])).cross(at(&t.v[2]) - at(&t.v[0])).dot(plane.normal) < 0.0 {
            continue;
        }
        let mut kept: [(Vertex, bool); 4] = [(t.v[0], false); 4];
        let mut n = 0;
        for i in 0..3 {
            let j = (i + 1) % 3;
            if d[i] <= 0.0 {
                kept[n] = (t.v[i], d[i] == 0.0);
                n += 1;
            }
            if d[i] * d[j] < 0.0 {
                // From the same end for both triangles of the edge, so that both get the same point.
                let new =
                    if d[i] < 0.0 { mix(&t.v[i], &t.v[j], d[i] / (d[i] - d[j])) } else { mix(&t.v[j], &t.v[i], d[j] / (d[j] - d[i])) };
                kept[n] = (new, true);
                n += 1;
            }
        }
        for i in 0..n {
            let (a, b) = (&kept[i], &kept[(i + 1) % n]);
            if a.1 && b.1 {
                rim.push([flat(at(&b.0)), flat(at(&a.0))]);
            }
        }
        for i in 1..n.saturating_sub(1) {
            out.push(Tri { v: [kept[0].0, kept[i].0, kept[i + 1].0], slot: t.slot });
        }
    }
    let extent = bounds.size();
    let scale = Vec2::new(extent.dot(u.abs()).max(eps), extent.dot(v.abs()).max(eps));
    let middle = flat(bounds.center());
    for t in fill(&rim, eps) {
        let v = t.map(|p| {
            let uv = (p - middle) / scale + Vec2::splat(0.5);
            Vertex::new(u * p.x + v * p.y + plane.normal * plane.offset, plane.normal, uv.to_array())
        });
        out.push(Tri { v, slot: INSIDE });
    }
    out
}

/// The triangles of the area that edges go round to the left of. Strips between the heights of the corners, so holes,
/// several areas and small gaps do not matter.
fn fill(edges: &[[Vec2; 2]], eps: f32) -> Vec<[Vec2; 3]> {
    struct Edge {
        low: Vec2,
        high: Vec2,
        turn: i32,
    }
    impl Edge {
        fn x(&self, y: f32) -> f32 {
            if y <= self.low.y {
                self.low.x
            } else if y >= self.high.y {
                self.high.x
            } else {
                self.low.x + (self.high.x - self.low.x) * (y - self.low.y) / (self.high.y - self.low.y)
            }
        }
    }
    let mut list: Vec<Edge> = edges
        .iter()
        .filter(|[a, b]| (a.y - b.y).abs() > eps * 0.1)
        .map(|&[a, b]| if a.y < b.y { Edge { low: a, high: b, turn: -1 } } else { Edge { low: b, high: a, turn: 1 } })
        .collect();
    list.sort_by(|a, b| a.low.y.total_cmp(&b.low.y));
    let mut levels: Vec<f32> = list.iter().flat_map(|e| [e.low.y, e.high.y]).collect();
    levels.sort_by(f32::total_cmp);
    levels.dedup_by(|b, a| *b - *a < eps * 0.5);
    let mut out = Vec::new();
    // Strips between the same two edges are one: (left, right) -> the height it began at.
    let mut open: Vec<(usize, usize, f32)> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut close = |list: &[Edge], (l, r, from): (usize, usize, f32), to: f32| {
        let (a, b) = (Vec2::new(list[l].x(from), from), Vec2::new(list[r].x(from), from));
        let (c, d) = (Vec2::new(list[r].x(to), to), Vec2::new(list[l].x(to), to));
        if b.x - a.x > eps * 0.01 {
            out.push([a, b, c]);
        }
        if c.x - d.x > eps * 0.01 {
            out.push([a, c, d]);
        }
    };
    for pair in levels.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let middle = (from + to) * 0.5;
        while next < list.len() && list[next].low.y <= middle {
            active.push(next);
            next += 1;
        }
        active.retain(|&i| list[i].high.y > middle);
        let mut across: Vec<(f32, usize)> = active.iter().map(|&i| (list[i].x(middle), i)).collect();
        across.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
        let (mut winding, mut left) = (0, None);
        let mut strips: Vec<(usize, usize, f32)> = Vec::new();
        for (_, i) in across {
            let before = winding;
            winding += list[i].turn;
            if before <= 0 && winding > 0 {
                left = Some(i);
            } else if before > 0
                && winding <= 0
                && let Some(l) = left.take()
            {
                let begun = open.iter().find(|s| (s.0, s.1) == (l, i)).map_or(from, |s| s.2);
                strips.push((l, i, begun));
            }
        }
        for old in open.iter().filter(|s| !strips.iter().any(|n| (n.0, n.1) == (s.0, s.1))) {
            close(&list, *old, from);
        }
        open = strips;
    }
    if let Some(&end) = levels.last() {
        for old in open {
            close(&list, old, end);
        }
    }
    out
}

/// The parts of a cell that do not hang together: the two ends of a horseshoe.
fn parts(tris: Vec<Tri>, eps: f32) -> Vec<Vec<Tri>> {
    let mut weld = Weld::new(eps * 4.0);
    let ids: Vec<[usize; 3]> = tris.iter().map(|t| t.v.map(|v| weld.add(at(&v)))).collect();
    let mut group: Vec<usize> = (0..weld.count).collect();
    fn root(group: &mut [usize], mut i: usize) -> usize {
        while group[i] != i {
            group[i] = group[group[i]];
            i = group[i];
        }
        i
    }
    let join = |group: &mut Vec<usize>, a: usize, b: usize| {
        let (a, b) = (root(group, a), root(group, b));
        group[a] = b;
    };
    for t in &ids {
        join(&mut group, t[0], t[1]);
        join(&mut group, t[1], t[2]);
    }
    // Strips of a cap meet in the middle of an edge. What overlaps belongs together too: shells stuck into one another.
    let mut boxes: HashMap<usize, Aabb> = HashMap::new();
    for (t, ids) in tris.iter().zip(&ids) {
        let own = Aabb::from_points(t.v.iter().map(at));
        let i = root(&mut group, ids[0]);
        boxes.entry(i).and_modify(|b| *b = b.union(&own)).or_insert(own);
    }
    let mut islands: Vec<(usize, Aabb)> = boxes.into_iter().collect();
    islands.sort_by_key(|i| i.0);
    if islands.len() > 256 {
        return vec![tris];
    }
    loop {
        let mut merged = false;
        'search: for a in 0..islands.len() {
            for b in a + 1..islands.len() {
                let (x, y) = (islands[a].1, islands[b].1);
                if (x.min - y.max).max_element() <= eps && (y.min - x.max).max_element() <= eps {
                    join(&mut group, islands[a].0, islands[b].0);
                    islands[a] = (root(&mut group, islands[a].0), x.union(&y));
                    islands.remove(b);
                    merged = true;
                    break 'search;
                }
            }
        }
        if !merged {
            break;
        }
    }
    if islands.len() > MAX_PARTS {
        return vec![tris];
    }
    let mut out: Vec<Vec<Tri>> = vec![Vec::new(); islands.len()];
    for (t, ids) in tris.into_iter().zip(ids) {
        let i = root(&mut group, ids[0]);
        if let Some(n) = islands.iter().position(|island| root(&mut group, island.0) == i) {
            out[n].push(t);
        }
    }
    out
}

fn piece(tris: &[Tri], whole: f32) -> Option<Piece> {
    let (volume, centroid) = measure(tris);
    if volume.is_nan() || volume <= whole * 1e-5 || !centroid.is_finite() {
        return None;
    }
    let mut meshes: Vec<(u32, MeshData)> = Vec::new();
    let mut seen: HashMap<(u32, [u32; 8]), u32> = HashMap::new();
    for t in tris {
        let n = meshes.iter().position(|m| m.0 == t.slot).unwrap_or_else(|| {
            meshes.push((t.slot, MeshData { shape: ShapeHint::Custom, ..MeshData::default() }));
            meshes.len() - 1
        });
        let mesh = &mut meshes[n].1;
        for v in &t.v {
            let [p, m, uv] = [&v.position[..], &v.normal[..], &v.uv[..]];
            let key: [u32; 8] = std::array::from_fn(|i| {
                if i < 3 {
                    p[i]
                } else if i < 6 {
                    m[i - 3]
                } else {
                    uv[i - 6]
                }
                .to_bits()
            });
            let index = *seen.entry((t.slot, key)).or_insert_with(|| {
                mesh.vertices.push(Vertex { position: (at(v) - centroid).to_array(), ..*v });
                mesh.vertices.len() as u32 - 1
            });
            mesh.indices.push(index);
        }
    }
    // The biggest mesh is the chunk, the rest hang on it.
    meshes.sort_by_key(|m| std::cmp::Reverse(m.1.indices.len()));
    Some(Piece { centroid, volume, meshes })
}

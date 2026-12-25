//! Fewer triangles for a mesh seen from afar: edges collapse into one of their ends, the ones that change the shape
//! least first (quadric error metrics). The vertices stay as they are and only the index list gets shorter, so skin
//! weights and everything else told by vertex number still fit.

use std::collections::HashMap;

use glam::DVec3;

use crate::MeshData;

/// How much the squared distance to the planes of the surface adds up to: a symmetric 4x4 matrix.
#[derive(Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn plane(n: DVec3, d: f64, weight: f64) -> Self {
        let (a, b, c) = (n.x, n.y, n.z);
        Self([a * a, a * b, a * c, a * d, b * b, b * c, b * d, c * c, c * d, d * d].map(|v| v * weight))
    }

    fn add(&mut self, other: &Self) {
        self.0.iter_mut().zip(other.0).for_each(|(a, b)| *a += b);
    }

    fn error(&self, p: DVec3) -> f64 {
        let q = &self.0;
        let (x, y, z) = (p.x, p.y, p.z);
        (q[0] * x * x + q[4] * y * y + q[7] * z * z)
            + 2.0 * (q[1] * x * y + q[2] * x * z + q[5] * y * z)
            + 2.0 * (q[3] * x + q[6] * y + q[8] * z)
            + q[9]
    }
}

fn normal(points: &[DVec3], places: &[u32], t: &[u32; 3]) -> DVec3 {
    let [a, b, c] = t.map(|v| points[places[v as usize] as usize]);
    (b - a).cross(c - a)
}

/// The triangles of `mesh` brought down to about `target` indices. Seams of the texture and open edges keep their line.
pub fn simplify(mesh: &MeshData, target: usize) -> Vec<u32> {
    // Vertices at one place (split by a seam or a hard edge) move together.
    let mut known: HashMap<[u32; 3], u32> = HashMap::new();
    let mut points: Vec<DVec3> = Vec::new();
    let mut places: Vec<u32> = Vec::with_capacity(mesh.vertices.len());
    for v in &mesh.vertices {
        let key = v.position.map(|x| (x + 0.0).to_bits());
        places.push(*known.entry(key).or_insert_with(|| {
            points.push(DVec3::from_array(v.position.map(f64::from)));
            points.len() as u32 - 1
        }));
    }
    let mut triangles: Vec<[u32; 3]> = mesh.indices.as_chunks::<3>().0.to_vec();
    let distinct = |places: &[u32], t: &[u32; 3]| {
        let [a, b, c] = t.map(|v| places[v as usize]);
        a != b && b != c && a != c
    };
    triangles.retain(|t| distinct(&places, t));

    let mut quadrics = vec![Quadric::default(); points.len()];
    let mut edges: HashMap<(u32, u32), (u32, DVec3)> = HashMap::new();
    for t in &triangles {
        let n = normal(&points, &places, t);
        let area = n.length();
        let n = n.normalize_or_zero();
        let p = t.map(|v| places[v as usize]);
        let q = Quadric::plane(n, -n.dot(points[p[0] as usize]), area);
        for (i, &at) in p.iter().enumerate() {
            quadrics[at as usize].add(&q);
            let next = p[(i + 1) % 3];
            let e = edges.entry((at.min(next), at.max(next))).or_insert((0, n));
            e.0 += 1;
        }
    }
    // An open edge has nothing on one side that would hold it: a wall along it does.
    for (&(a, b), &(count, n)) in &edges {
        if count == 1 {
            let (pa, pb) = (points[a as usize], points[b as usize]);
            let wall = (pb - pa).cross(n).normalize_or_zero();
            let q = Quadric::plane(wall, -wall.dot(pa), (pb - pa).length_squared() * 4.0);
            quadrics[a as usize].add(&q);
            quadrics[b as usize].add(&q);
        }
    }

    // Rounds of independent collapses: within one, a place and its neighbours change at most once.
    while triangles.len() * 3 > target {
        let mut around: Vec<Vec<u32>> = vec![Vec::new(); points.len()];
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(triangles.len() * 3);
        for (i, t) in triangles.iter().enumerate() {
            let p = t.map(|v| places[v as usize]);
            for k in 0..3 {
                around[p[k] as usize].push(i as u32);
                pairs.push((p[k].min(p[(k + 1) % 3]), p[k].max(p[(k + 1) % 3])));
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut moves: Vec<(f64, u32, u32)> = pairs
            .iter()
            .map(|&(a, b)| {
                let mut q = quadrics[a as usize];
                q.add(&quadrics[b as usize]);
                let (to_a, to_b) = (q.error(points[a as usize]), q.error(points[b as usize]));
                if to_a < to_b { (to_a, b, a) } else { (to_b, a, b) }
            })
            .collect();
        moves.sort_unstable_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
        let mut busy = vec![false; points.len()];
        let mut gone = 0;
        let wanted = (triangles.len() - target / 3).min(triangles.len() / 4 + 1);
        for (_, from, to) in moves {
            if gone >= wanted {
                break;
            }
            if busy[from as usize] || busy[to as usize] {
                continue;
            }
            // Every vertex of `from` needs one of `to` on its own side of the seam.
            let mut into: Vec<(u32, u32)> = Vec::new();
            for &i in &around[from as usize] {
                let t = &triangles[i as usize];
                let source = t.iter().find(|&&v| places[v as usize] == from);
                let goal = t.iter().find(|&&v| places[v as usize] == to);
                if let (Some(&s), Some(&g)) = (source, goal)
                    && !into.iter().any(|m| m.0 == s)
                {
                    into.push((s, g));
                }
            }
            let fits = around[from as usize].iter().all(|&i| {
                let t = &triangles[i as usize];
                let Some(k) = t.iter().position(|&v| places[v as usize] == from) else { return true };
                let Some(&(_, goal)) = into.iter().find(|m| m.0 == t[k]) else { return false };
                let mut moved = *t;
                moved[k] = goal;
                if !distinct(&places, &moved) {
                    return true;
                }
                let (before, after) = (normal(&points, &places, t), normal(&points, &places, &moved));
                // No triangle may turn over or shrink to a needle.
                before.dot(after) > 0.2 * before.length() * after.length()
            });
            if !fits {
                continue;
            }
            for &i in &around[from as usize] {
                let t = &mut triangles[i as usize];
                for v in t.iter_mut() {
                    busy[places[*v as usize] as usize] = true;
                    if let Some(m) = into.iter().find(|m| m.0 == *v) {
                        *v = m.1;
                    }
                }
                gone += usize::from(!distinct(&places, t));
            }
            let q = quadrics[from as usize];
            quadrics[to as usize].add(&q);
        }
        if gone == 0 {
            break;
        }
        triangles.retain(|t| distinct(&places, t));
    }
    triangles.concat()
}

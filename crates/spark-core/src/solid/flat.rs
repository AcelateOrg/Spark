//! Cutting a polygon into triangles.

use glam::{DVec2, DVec3};

/// Two directions along a plane, turned so that `u x v` is the normal.
pub(super) fn axes(normal: DVec3) -> (DVec3, DVec3) {
    normal.any_orthonormal_pair()
}

fn cross(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    (b - a).perp_dot(c - a)
}

/// How good a triangle is: 0 = a line, about 1 = equal sides.
fn quality(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    let longest = a.distance_squared(b).max(b.distance_squared(c)).max(c.distance_squared(a));
    if longest <= 0.0 { 0.0 } else { cross(a, b, c) / longest * 1.155 }
}

/// Triangles of a simple polygon given counter-clockwise around `normal`, as numbers of its corners. Corners in the middle
/// of a straight side are kept.
pub(super) fn triangles(points: &[DVec3], normal: DVec3) -> Vec<[u32; 3]> {
    let n = points.len();
    if n < 3 {
        return Vec::new();
    }
    if n == 3 {
        return vec![[0, 1, 2]];
    }
    let (u, v) = axes(normal);
    let flat: Vec<DVec2> = points.iter().map(|p| DVec2::new((*p - points[0]).dot(u), (*p - points[0]).dot(v))).collect();
    let mut left: Vec<u32> = (0..n as u32).collect();
    let mut out = Vec::with_capacity(n - 2);
    while left.len() > 3 {
        let count = left.len();
        let mut best: Option<(f64, usize)> = None;
        for i in 0..count {
            let [ia, ib, ic] = [left[(i + count - 1) % count], left[i], left[(i + 1) % count]];
            let (a, b, c) = (flat[ia as usize], flat[ib as usize], flat[ic as usize]);
            let q = quality(a, b, c);
            if q <= 1e-7 || best.is_some_and(|b| b.0 >= q) {
                continue;
            }
            // A corner on the new side would lie in the middle of it, so it counts as inside.
            let slack = -1e-9 * a.distance_squared(c).max(1e-6);
            let blocked = left.iter().any(|&p| {
                let at = flat[p as usize];
                p != ia
                    && p != ib
                    && p != ic
                    && at != a
                    && at != b
                    && at != c
                    && cross(a, b, at) >= slack
                    && cross(b, c, at) >= slack
                    && cross(c, a, at) >= slack
            });
            if !blocked {
                best = Some((q, i));
            }
        }
        // A polygon that crosses itself has no such corner: cut something off and go on.
        let i = best.map_or(0, |b| b.1);
        if best.is_some() {
            out.push([left[(i + count - 1) % count], left[i], left[(i + 1) % count]]);
        }
        left.remove(i);
    }
    let last = [left[0], left[1], left[2]];
    if quality(flat[last[0] as usize], flat[last[1] as usize], flat[last[2] as usize]) > 1e-7 {
        out.push(last);
    }
    out
}

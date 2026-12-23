//! How far a simplified surface is from the one it was made of.
//!
//! The simplifier answers with one number for places, normals and UVs together, which is far too large for a mesh that
//! is only a few pixels high. So the distance is measured, and the rest may only add what can be seen of it.

use spark_types::glam::Vec3;

struct Triangle {
    corners: [Vec3; 3],
    center: Vec3,
    radius: f32,
}

/// The point of a triangle that is nearest to `p` (Ericson, Real-Time Collision Detection, 5.1.5).
fn nearest(p: Vec3, [a, b, c]: [Vec3; 3]) -> Vec3 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let area = va + vb + vc;
    if area > 0.0 { a + ab * (vb / area) + ac * (vc / area) } else { a }
}

/// The largest distance from `points` to the triangles, and the average length of their edges.
pub(crate) fn measure(points: &[Vec3], indices: &[u32]) -> (f32, f32) {
    let triangles: Vec<Triangle> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            let corners = t.map(|i| points[i as usize]);
            let center = (corners[0] + corners[1] + corners[2]) / 3.0;
            Triangle { corners, center, radius: corners.iter().map(|c| c.distance(center)).fold(0.0, f32::max) }
        })
        .collect();
    let edges: f32 = triangles.iter().map(|t| t.corners[0].distance(t.corners[1]) + t.corners[1].distance(t.corners[2])).sum();
    let mut worst = 0.0f32;
    // Points that follow each other are neighbours: the triangle of the last one is a good first guess.
    let mut near = 0;
    for &p in points {
        let Some(first) = triangles.get(near) else { break };
        let mut best = p.distance_squared(nearest(p, first.corners));
        for (i, t) in triangles.iter().enumerate() {
            // What is not farther off than the worst so far changes nothing.
            if best <= worst {
                break;
            }
            let reach = best.sqrt() + t.radius;
            if p.distance_squared(t.center) < reach * reach {
                let distance = p.distance_squared(nearest(p, t.corners));
                if distance < best {
                    (best, near) = (distance, i);
                }
            }
        }
        worst = worst.max(best);
    }
    (worst.sqrt(), edges / (triangles.len().max(1) * 2) as f32)
}

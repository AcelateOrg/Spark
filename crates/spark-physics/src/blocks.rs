//! Colliders of levels built from pieces: one compound body or triangle mesh per chunk.

use std::collections::HashMap;

use rapier3d::parry::shape::TriMeshFlags;
use rapier3d::prelude::{ColliderBuilder, Pose, SharedShape};
use spark_core::blocks::BlockShape;
use spark_core::{Mat3, Quat, Vec3};

use crate::{pose, rv};

pub(super) fn collider(shape: &BlockShape, basis: Mat3) -> ColliderBuilder {
    if !shape.triangles.is_empty() {
        let points = shape.points.iter().map(|p| rv(basis * *p)).collect();
        let mut triangles = shape.triangles.clone();
        if basis.determinant() < 0.0 {
            triangles.iter_mut().for_each(|t| t.swap(1, 2));
        }
        // Bodies slide over the seams between pieces instead of catching on them.
        let flags = TriMeshFlags::MERGE_DUPLICATE_VERTICES | TriMeshFlags::FIX_INTERNAL_EDGES;
        return ColliderBuilder::trimesh_with_flags(points, triangles, flags).unwrap_or_else(|_| ColliderBuilder::ball(0.005));
    }
    let scale = Vec3::new(basis.x_axis.length(), basis.y_axis.length(), basis.z_axis.length());
    // Without shear a box stays a box, and with one scale a hull can be shared by every place it stands at.
    let straight = (basis - Mat3::from_diagonal(scale)).to_cols_array().into_iter().all(|v| v.abs() <= scale.max_element() * 1e-4);
    let uniform = straight && (scale.max_element() - scale.min_element()) <= scale.max_element() * 1e-4;
    let mut parts: Vec<(Pose, SharedShape)> = Vec::with_capacity(shape.boxes.len() + shape.hulls.len());
    for &(center, size) in &shape.boxes {
        let half = size * 0.5;
        let part = if straight {
            let h = (half * scale).max(Vec3::splat(0.005));
            Some(SharedShape::cuboid(h.x, h.y, h.z))
        } else {
            let corner = |i: u8| Vec3::from_array(std::array::from_fn(|a| if i >> a & 1 == 1 { half[a] } else { -half[a] }));
            SharedShape::convex_hull(&(0..8).map(|i| rv(basis * corner(i))).collect::<Vec<_>>())
        };
        parts.extend(part.map(|s| (pose(basis * center, Quat::IDENTITY), s)));
    }
    let mut shared: HashMap<*const Vec<Vec3>, Option<SharedShape>> = HashMap::new();
    for (points, center, turn) in &shape.hulls {
        let hull = |m: Mat3| SharedShape::convex_hull(&points.iter().map(|p| rv(m * *p)).collect::<Vec<_>>());
        let (part, turn) = if uniform {
            (shared.entry(std::sync::Arc::as_ptr(points)).or_insert_with(|| hull(Mat3::from_diagonal(scale))).clone(), *turn)
        } else {
            (hull(basis * Mat3::from_quat(*turn)), Quat::IDENTITY)
        };
        parts.extend(part.map(|s| (pose(basis * *center, turn), s)));
    }
    if parts.is_empty() { ColliderBuilder::ball(0.005) } else { ColliderBuilder::compound(parts) }
}

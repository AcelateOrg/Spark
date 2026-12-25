//! Compound parts are transformed by the object's full world linear transform, including reflection and shear.
//! Rapier only accepts rigid poses, so any remaining affine transform is baked into the shape.

use rapier3d::parry::shape::{Ball, Capsule, Cylinder};
use rapier3d::prelude::{ColliderBuilder, Pose, SharedShape, Vector};
use spark_core::{ColliderPart, Mat3, Quat, Shape, Vec3};

use crate::{pose, rv, sv};

const MIN_HALF: f32 = 0.005;

pub(super) fn collider(basis: Mat3, parts: &[ColliderPart]) -> ColliderBuilder {
    ColliderBuilder::compound(parts.iter().map(|part| make_part(basis, part)).collect())
}

fn make_part(basis: Mat3, part: &ColliderPart) -> (Pose, SharedShape) {
    let center = basis * part.position;
    let linear = basis * Mat3::from_quat(part.rotation);
    let shape = match part.shape {
        Shape::Auto | Shape::Convex { .. } => Shape::Sphere { radius: 0.5 },
        shape => shape,
    };
    let scale = Vec3::new(linear.x_axis.length(), linear.y_axis.length(), linear.z_axis.length());
    if let Some(rot) = orthogonal_rotation(linear, scale) {
        let equal = |a: f32, b: f32| (a - b).abs() <= a.max(b) * 1e-5;
        let radial = equal(scale.x, scale.z);
        let uniform = radial && equal(scale.x, scale.y);
        let native = match shape {
            Shape::Box { size } => Some(box_shape(size * scale * 0.5)),
            Shape::Sphere { radius } if uniform => Some(SharedShape::ball((radius * scale.x).max(MIN_HALF))),
            Shape::Capsule { radius, height } if uniform => {
                let half = ((height * 0.5 - radius) * scale.y).max(0.0);
                let radius = (radius * scale.x).max(MIN_HALF);
                Some(if half > 0.0 { SharedShape::capsule_y(half, radius) } else { SharedShape::ball(radius) })
            }
            Shape::Cylinder { radius, height } if radial => {
                Some(SharedShape::cylinder((height * scale.y * 0.5).max(MIN_HALF), (radius * scale.x).max(MIN_HALF)))
            }
            _ => None,
        };
        if let Some(native) = native {
            return (pose(center, rot), native);
        }
    }

    // Boxes retain their exact corners under shear; curved primitives become convex approximations of the affine image.
    // This never fills the space between separate parts, even if one part is scaled to a plane or a point.
    let points: Vec<Vector> = match shape {
        Shape::Box { size } => {
            let h = (size * 0.5).max(Vec3::splat(MIN_HALF));
            (0..8).map(|i| rv(h * Vec3::new(sign(i & 1), sign(i & 2), sign(i & 4)))).collect()
        }
        Shape::Sphere { radius } => Ball::new(radius).to_trimesh(24, 16).0,
        Shape::Capsule { radius, height } if height * 0.5 <= radius => Ball::new(radius).to_trimesh(24, 16).0,
        Shape::Capsule { radius, height } => Capsule::new_y(height * 0.5 - radius, radius).to_trimesh(24, 16).0,
        Shape::Cylinder { radius, height } => Cylinder::new(height * 0.5, radius).to_trimesh(24).0,
        Shape::Auto | Shape::Convex { .. } => unreachable!("resolved above"),
    }
    .into_iter()
    .map(|v| rv(linear * sv(v)))
    .collect();
    let hull = SharedShape::convex_hull(&points).unwrap_or_else(|| {
        // A collapsed part still needs a finite shape and inertia. Only pad this part's own bounds.
        let half = points.iter().fold(Vec3::ZERO, |extent, &point| extent.max(sv(point).abs()));
        box_shape(half)
    });
    (pose(center, Quat::IDENTITY), hull)
}

fn box_shape(half: Vec3) -> SharedShape {
    let h = half.max(Vec3::splat(MIN_HALF));
    SharedShape::cuboid(h.x, h.y, h.z)
}

fn sign(bit: usize) -> f32 {
    if bit == 0 { -1.0 } else { 1.0 }
}

fn orthogonal_rotation(linear: Mat3, scale: Vec3) -> Option<Quat> {
    if scale.min_element() < 1e-6 || !scale.is_finite() {
        return None;
    }
    let (mut x, y, z) = (linear.x_axis / scale.x, linear.y_axis / scale.y, linear.z_axis / scale.z);
    if x.dot(y).abs().max(x.dot(z).abs()).max(y.dot(z).abs()) > 1e-5 {
        return None;
    }
    if x.cross(y).dot(z) < 0.0 {
        // The supported primitives are symmetric in their own X; put the mirror there to get a proper rotation.
        x = -x;
    }
    Some(Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize())
}

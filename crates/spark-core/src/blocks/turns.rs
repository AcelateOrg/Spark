//! The 24 ways a piece can stand in its cell: six directions its top can look in, times four quarter turns.

use std::sync::LazyLock;

use crate::glam::IVec3;
use crate::{Mat3, Quat, Vec3};

/// Number of orientations. A turn is a number below this; 0 stands upright and looks along -Z.
pub const COUNT: u8 = 24;

/// Where the top looks for `turn / 4`.
pub const TOPS: [IVec3; 6] = [IVec3::Y, IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];

/// Where each axis goes.
type Axes = [IVec3; 3];

static TURNS: LazyLock<([Axes; 24], [Quat; 24])> = LazyLock::new(|| {
    use std::f32::consts::FRAC_PI_2;
    let mut axes = [[IVec3::X, IVec3::Y, IVec3::Z]; 24];
    let mut quats = [Quat::IDENTITY; 24];
    for turn in 0..24 {
        let tilt = match turn / 4 {
            0 => Quat::IDENTITY,
            1 => Quat::from_rotation_x(2.0 * FRAC_PI_2),
            2 => Quat::from_rotation_z(-FRAC_PI_2),
            3 => Quat::from_rotation_z(FRAC_PI_2),
            4 => Quat::from_rotation_x(FRAC_PI_2),
            _ => Quat::from_rotation_x(-FRAC_PI_2),
        };
        let q = tilt * Quat::from_rotation_y((turn % 4) as f32 * FRAC_PI_2);
        axes[turn] = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| (q * a).round().as_ivec3());
        // Built back from whole numbers: the same bits on every machine.
        let m = Mat3::from_cols(axes[turn][0].as_vec3(), axes[turn][1].as_vec3(), axes[turn][2].as_vec3());
        quats[turn] = Quat::from_mat3(&m).normalize();
    }
    (axes, quats)
});

fn index(turn: u8) -> usize {
    usize::from(turn % COUNT)
}

pub fn rotation(turn: u8) -> Quat {
    TURNS.1[index(turn)]
}

/// Turns a direction or an offset of whole cells.
pub fn apply(turn: u8, v: IVec3) -> IVec3 {
    let [x, y, z] = TURNS.0[index(turn)];
    x * v.x + y * v.y + z * v.z
}

/// Turns a point exactly, without the rounding of a quaternion.
pub fn apply_point(turn: u8, v: Vec3) -> Vec3 {
    let [x, y, z] = TURNS.0[index(turn)];
    x.as_vec3() * v.x + y.as_vec3() * v.y + z.as_vec3() * v.z
}

fn find(axes: Axes) -> u8 {
    TURNS.0.iter().position(|a| *a == axes).unwrap_or(0) as u8
}

/// First `inner`, then `outer`.
pub fn combined(outer: u8, inner: u8) -> u8 {
    find(TURNS.0[index(inner)].map(|a| apply(outer, a)))
}

pub fn inverse(turn: u8) -> u8 {
    (0..COUNT).find(|&t| combined(t, turn) == 0).unwrap_or(0)
}

/// The turn after `quarters` quarter turns about an axis of the grid, counter-clockwise seen from its tip.
pub fn turned(turn: u8, axis: IVec3, quarters: i32) -> u8 {
    let q = Quat::from_axis_angle(axis.as_vec3().normalize_or(Vec3::Y), std::f32::consts::FRAC_PI_2);
    let by = nearest(q);
    (0..quarters.rem_euclid(4)).fold(turn % COUNT, |t, _| combined(by, t))
}

/// The turn closest to a free rotation.
pub fn nearest(q: Quat) -> u8 {
    let q = if q.is_finite() { q.normalize() } else { Quat::IDENTITY };
    (0..COUNT).max_by(|&a, &b| rotation(a).dot(q).abs().total_cmp(&rotation(b).dot(q).abs()).then(b.cmp(&a))).unwrap_or(0)
}

//! World-integrated 2D skeleton update over [`spark_anim::skeleton2d`].

use crate::scene::ObjectId;
use glam::{Mat4, Vec2};

pub use spark_anim::skeleton2d::*;

use crate::world::World;

/// Advances every attached skeleton and computes its world-space pose. Runs in the animation phase after 3D models.
pub fn update(world: &mut World, dt: f32) {
    if world.skeletons2d.runtimes.is_empty() {
        return;
    }
    let owners: Vec<ObjectId> = world.skeletons2d.runtimes.keys().copied().collect();
    for owner in owners {
        let Some(matrix) = world.scene.get(owner).map(|_| world.scene.world_matrix(owner)) else {
            world.skeletons2d.detach(owner);
            continue;
        };
        let (origin, rotation) = xy_placement(matrix);
        world.skeletons2d.update_runtime(owner, origin, rotation, dt);
    }
}

/// XY position and Z turn of a scene matrix (the same space as the 2D canvas).
fn xy_placement(matrix: Mat4) -> (Vec2, f32) {
    let origin = Vec2::new(matrix.w_axis.x, matrix.w_axis.y);
    let rotation = matrix.x_axis.y.atan2(matrix.x_axis.x);
    (origin, rotation)
}

/// Forgets every attached skeleton (a reset or hot reload clears the catalog too).
pub fn clear(world: &mut World) {
    world.skeletons2d.clear();
}

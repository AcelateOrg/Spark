//! Pointing at an interface that is a picture on something in the world: a computer screen, a control panel.

use glam::Vec2;

use crate::physics::QueryOptions;
use crate::scene::ObjectId;
use crate::world::World;

/// Where the player points at an object, in the 0..1 of its texture: through the mouse cursor, or through the middle of
/// the screen while the mouse is locked. `None` when something is in the way or it is farther than `reach` metres.
pub fn pointer(world: &World, object: ObjectId, reach: f32) -> Option<Vec2> {
    let screen = world.canvas.output_size();
    let screen = Vec2::new(screen.0 as f32, screen.1 as f32);
    let pixel = if world.input.lock_mouse { screen * 0.5 } else { world.input.mouse_position };
    if pixel.x < 0.0 || pixel.y < 0.0 || pixel.x > screen.x || pixel.y > screen.y || !world.scene.is_visible(object) {
        return None;
    }
    let (origin, direction) = world.scene.camera.screen_to_ray(pixel, screen);
    let mesh = world.assets.mesh(world.scene.get(object)?.mesh?)?;
    let matrix = world.scene.world_matrix(object);
    if matrix.determinant().abs() < 1e-12 {
        return None;
    }
    // Not normalized again: distances stay the ones of the world.
    let inverse = matrix.inverse();
    let (from, along) = (inverse.transform_point3(origin), inverse.transform_vector3(direction));
    let mut best: Option<(f32, Vec2)> = None;
    for triangle in mesh.indices.as_chunks::<3>().0 {
        let corner = |i: usize| mesh.vertices.get(triangle[i] as usize);
        let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else { continue };
        let [pa, pb, pc] = [a, b, c].map(|v| glam::Vec3::from(v.position));
        let (e1, e2) = (pb - pa, pc - pa);
        let p = along.cross(e2);
        let det = e1.dot(p);
        // The front only: nobody presses a button through the back of a screen.
        if det < 1e-12 {
            continue;
        }
        let s = from - pa;
        let u = s.dot(p) / det;
        let q = s.cross(e1);
        let v = along.dot(q) / det;
        let t = e2.dot(q) / det;
        if u < 0.0 || v < 0.0 || u + v > 1.0 || t < 0.0 || t > reach || best.is_some_and(|(near, _)| near <= t) {
            continue;
        }
        let [ua, ub, uc] = [a, b, c].map(|v| Vec2::from(v.uv));
        best = Some((t, ua * (1.0 - u - v) + ub * u + uc * v));
    }
    let (distance, uv) = best?;
    // The body the camera is inside of (the player) is not in the way.
    let blocked = world
        .physics
        .raycast_all(origin, direction, distance - 0.02, &QueryOptions::default())
        .iter()
        .any(|hit| hit.object != object && hit.distance > 1e-3);
    (!blocked).then_some(uv)
}

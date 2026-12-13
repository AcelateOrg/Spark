//! Authoring-time wireframes, built from the same shape and pose as the simulator. No physics step or backend needed.

use rapier3d::pipeline::{DebugColor, DebugRenderBackend, DebugRenderMode, DebugRenderObject, DebugRenderPipeline, DebugRenderStyle};
use rapier3d::prelude::{ColliderSet, RigidBodySet, Vector};
use spark_core::{ObjectId, Vec3, World};

use crate::{collider_geometry, compound_frame, pose, sv};

/// Generates lines for the Rapier shapes that the current scene would create, without changing the world.
pub struct ColliderDebug(DebugRenderPipeline);

impl Default for ColliderDebug {
    fn default() -> Self {
        Self(DebugRenderPipeline::new(DebugRenderStyle::default(), DebugRenderMode::COLLIDER_SHAPES))
    }
}

impl ColliderDebug {
    /// Emits the collider's wireframe in world space, from the current scene rather than the last simulated pose.
    pub fn lines(&mut self, world: &World, id: ObjectId, draw: impl FnMut([Vec3; 2])) {
        let Some(o) = world.scene.get(id) else { return };
        let Some(body) = &o.body else { return };
        let affine = !body.colliders.is_empty() || (o.terrain().is_some() && o.parent().is_some());
        let (scale, rot, pos, basis) = if !affine {
            let (s, r, p) = world.scene.world_parts(id);
            (s, r, p, None)
        } else {
            let (rot, pos, basis) = compound_frame(&world.scene, id, o.parent().is_none().then_some(o.transform));
            if o.terrain().is_some() && (!basis.is_finite() || basis.determinant() == 0.0) {
                return;
            }
            (Vec3::ONE, rot, pos, Some(basis))
        };
        let geometry = collider_geometry(world, o, body, scale, basis);
        let at = pose(pos, rot) * geometry.position;
        let mut colliders = ColliderSet::new();
        colliders.insert(geometry.position(at).build());
        self.0.render_colliders(&mut Lines(draw), &RigidBodySet::new(), &colliders);
    }
}

struct Lines<F>(F);

impl<F: FnMut([Vec3; 2])> DebugRenderBackend for Lines<F> {
    fn draw_line(&mut self, _: DebugRenderObject<'_>, a: Vector, b: Vector, _: DebugColor) {
        (self.0)([sv(a), sv(b)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RapierBackend;
    use spark_core::{Body, ColliderPart, MeshData, Quat, Shape};

    #[test]
    fn preview_lines_match_rapier_for_compound_hierarchies_and_auto_offsets() {
        let mut w = World::new();
        let parent = w.spawn_empty();
        w.scene[parent].transform.scale = Vec3::new(-2.0, 1.0, 3.0);
        w.scene[parent].transform.rotation = Quat::from_rotation_y(0.6);
        let child = w.spawn_empty();
        w.scene.set_parent(child, Some(parent)).unwrap();
        w.scene[child].transform.position = Vec3::ONE;
        w.scene[child].transform.rotation = Quat::from_rotation_z(0.4);
        w.scene[child].body = Some(Body {
            colliders: vec![
                ColliderPart::default(),
                ColliderPart { shape: Shape::Sphere { radius: 0.5 }, position: Vec3::X * 4.0, ..ColliderPart::default() },
            ],
            ..Body::fixed()
        });
        let floor = w.spawn_empty();
        let mesh = w.assets.add_mesh(MeshData::plane(20.0, 20.0));
        w.set_mesh(floor, mesh);
        w.scene[floor].transform.position = Vec3::new(3.0, -2.0, 7.0);
        w.scene[floor].transform.rotation = Quat::from_rotation_x(0.3);
        w.scene[floor].body = Some(Body::fixed());

        let mut backend = RapierBackend::new();
        backend.sync_bodies(&mut w, false).unwrap();
        let mut debug = ColliderDebug::default();
        let mut expected = Vec::new();
        debug.0.render_colliders(&mut Lines(|line| expected.push(line)), &backend.world.bodies, &backend.world.colliders);
        let mut actual = Vec::new();
        for id in [child, floor] {
            let start = actual.len();
            debug.lines(&w, id, |line| actual.push(line));
            assert!(actual.len() > start);
        }
        assert_eq!(actual.len(), expected.len());
        for (a, b) in actual.into_iter().flatten().zip(expected.into_iter().flatten()) {
            assert!(a.distance(b) < 1e-5, "{a} vs {b}");
        }
    }
}

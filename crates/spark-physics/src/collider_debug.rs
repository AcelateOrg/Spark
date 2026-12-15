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

//! A single world-space additive burst can be evaluated directly in the vertex shader.
//! Never sample a second random stream. The ordinary birth records remain the source of
//! truth for a switch back to CPU simulation (edits, continuous emission, another burst).

use super::{BlendMode, Emitter, Object, Particle, ParticleSpec, ShaderId, Vec3, Vertex};
use crate::mesh::Aabb;

pub(super) const SHADER: &str = include_str!("../shaders/particle_burst.wgsl");

#[derive(Clone, Debug)]
pub(super) struct Batch {
    spec: ParticleSpec,
    positions: Aabb,
    velocities: Aabb,
    age: f32,
    life: f32,
    delta_v: Vec3,
    displacement: Vec3,
    pub(super) shader: ShaderId,
    pub(super) uploaded: bool,
}

impl Batch {
    pub(super) fn supported(e: &Emitter) -> bool {
        let s = &e.spec;
        s.is_plain()
            && s.size_curve.is_empty()
            && s.colors.is_empty()
            && s.rate == 0.0
            && e.clock.due < 1.0
            && s.life[0] == s.life[1]
            && s.drag == 0.0
            && !s.local
            && s.blend == BlendMode::Additive
    }

    pub(super) fn new(e: &Emitter, shader: ShaderId) -> Self {
        Self {
            spec: e.spec.clone(),
            positions: Aabb::from_points(e.alive.iter().map(|p| p.pos)),
            velocities: Aabb::from_points(e.alive.iter().map(|p| p.vel)),
            age: 0.0,
            life: e.alive[0].life,
            delta_v: Vec3::ZERO,
            displacement: Vec3::ZERO,
            shader,
            uploaded: false,
        }
    }

    // Semi-implicit Euler, like the CPU loop. All particles have the same age and
    // gravity, so a single integral per batch suffices even as the frame delta changes.
    pub(super) fn advance(&mut self, dt: f32) -> bool {
        self.age += dt;
        self.delta_v += self.spec.gravity * dt;
        self.displacement += self.delta_v * dt;
        self.age < self.life
    }

    pub(super) fn vertices(&self, alive: &[Particle], out: &mut Vec<Vertex>) {
        let [cols, rows] = self.spec.grid;
        for p in alive {
            for uv in [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]] {
                out.push(Vertex {
                    position: p.pos.to_array(),
                    normal: p.vel.to_array(),
                    uv,
                    tangent: [p.angle, p.spin, cols as f32, rows as f32],
                    color: [p.life, self.spec.size[0], self.spec.size[1], 1.0],
                });
            }
        }
    }

    pub(super) fn present(&self, object: &mut Object, shown: bool) {
        let k = self.age / self.life;
        let mut color = self.spec.color[0].lerp(self.spec.color[1], k);
        color.a = (color.a.clamp(0.0, 1.0) * 255.0).round() / 255.0;
        object.material.color = color;
        let [x, y, z] = self.displacement.to_array();
        object.material.data = [self.age, x, y, z];
        // Extrema can belong to different particles. Their sum conservatively bounds
        // every centre, plus the diagonal of a billboard regardless of camera or spin.
        let margin = Vec3::splat(self.spec.size[0].max(self.spec.size[1]).max(0.0) * std::f32::consts::FRAC_1_SQRT_2);
        object.local_bounds = Aabb::new(
            self.positions.min + self.velocities.min * self.age + self.displacement - margin,
            self.positions.max + self.velocities.max * self.age + self.displacement + margin,
        );
        object.visible = shown;
    }
}

impl Emitter {
    pub(super) fn resume_cpu(&mut self) {
        let Some(batch) = self.batch.take() else { return };
        for p in &mut self.alive {
            p.age = batch.age;
            p.pos += p.vel * batch.age;
            p.pos += batch.displacement;
            p.vel += batch.delta_v;
            p.angle += p.spin * batch.age;
        }
    }

    pub(super) fn advance_batch(&mut self, dt: f32) -> bool {
        let Some(batch) = self.batch.as_mut() else { return false };
        if batch.spec != self.spec {
            self.resume_cpu();
            return false;
        }
        if !batch.advance(dt) {
            self.alive.clear();
            self.batch = None;
        }
        true
    }
}

//! The parts of an emitter beyond a plain stream of sprites: looks, collisions, emitters inside emitters and light.

use glam::Vec3;
use spark_reflect::{Reflect, ReflectEnum};

use super::ParticleSpec;
use crate::color::Color;
use crate::curve::gradient;

/// What a particle looks like.
#[derive(Clone, Debug, Default, PartialEq, ReflectEnum)]
pub enum ParticleStyle {
    /// A picture that faces the camera.
    #[default]
    #[reflect(name = "sprite")]
    Sprite,
    /// A picture drawn out along the way of the particle: sparks, rain, tracers.
    #[reflect(name = "streak")]
    Streak {
        /// Seconds of its way the streak covers.
        #[reflect(range = 0.0..=10.0, clamp, unit = "s", step = 0.005, default = 0.05)]
        length: f32,
    },
    /// A picture lying in the plane of the object: rings, ripples, ground dust.
    #[reflect(name = "flat")]
    Flat,
    /// One band through the particles in the order they were born: smoke trails, magic, lightning. The particles that
    /// follow one particle of a parent emitter make a band of their own.
    #[reflect(name = "ribbon")]
    Ribbon,
    /// A model for every particle: debris, leaves, shells, coins. The spin tumbles it.
    #[reflect(name = "mesh")]
    Mesh {
        /// Project path of a model, or one of "box", "sphere", "shard".
        #[reflect(default = "shard".to_string())]
        model: String,
    },
}

/// How particles meet the bodies of the world.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct ParticleCollision {
    /// Share of the speed into the surface that comes back.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub bounce: f32,
    /// Share of the speed along the surface lost per hit.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub friction: f32,
    /// Radius of a particle for collisions, as a share of its size.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub radius: f32,
    /// Share of its life a particle loses per hit: 1 = it dies at once.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub wear: f32,
}

impl Default for ParticleCollision {
    fn default() -> Self {
        Self { bounce: 0.3, friction: 0.2, radius: 0.5, wear: 0.0 }
    }
}

/// When a particle makes particles of another emitter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum ParticleMoment {
    #[reflect(name = "birth")]
    Birth,
    #[default]
    #[reflect(name = "death")]
    Death,
    /// When it hits something (the emitter needs `collide`).
    #[reflect(name = "hit")]
    Hit,
    /// All its life, `count` a second.
    #[reflect(name = "alive")]
    Alive,
}

/// Particles that make particles of another emitter.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct ParticleChild {
    /// Name of a child object with an emitter; its rate is usually 0.
    pub emitter: String,
    pub on: ParticleMoment,
    /// How many; a second for "alive".
    #[reflect(range = 0.0..=10000.0, clamp)]
    pub count: f32,
    /// Share of the velocity handed on.
    #[reflect(step = 0.05)]
    pub inherit: f32,
}

impl Default for ParticleChild {
    fn default() -> Self {
        Self { emitter: String::new(), on: ParticleMoment::Death, count: 8.0, inherit: 0.0 }
    }
}

/// Lamps that a few of the particles carry. They take the color of the particle.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct ParticleLight {
    /// Brightness of a lamp; it fades with the alpha of its particle.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub intensity: f32,
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m")]
    pub range: f32,
    /// Most lamps at once.
    #[reflect(range = 1..=32, clamp)]
    pub count: u32,
}

impl Default for ParticleLight {
    fn default() -> Self {
        Self { intensity: 2.0, range: 4.0, count: 4 }
    }
}

impl ParticleSpec {
    /// Size of a particle after a share of its life.
    pub fn size_at(&self, k: f32) -> f32 {
        let size = self.size[0] + (self.size[1] - self.size[0]) * k;
        (if self.size_curve.is_empty() { size } else { size * self.size_curve.at(k) }).max(0.0)
    }

    pub fn color_at(&self, k: f32) -> Color {
        gradient(&self.colors, k).unwrap_or_else(|| self.color[0].lerp(self.color[1], k))
    }

    /// The largest size a particle has in its life.
    pub fn largest(&self) -> f32 {
        let peak = self.size_curve.keys().iter().map(|k| k.value).fold(0.0, f32::max);
        self.size[0].max(self.size[1]).max(0.0) * if self.size_curve.is_empty() { 1.0 } else { peak }
    }

    /// A plain stream of sprites, which the GPU can simulate without the CPU.
    pub fn is_plain(&self) -> bool {
        self.style == ParticleStyle::Sprite
            && !self.lit
            && self.forces.is_empty()
            && self.collide.is_none()
            && self.children.is_empty()
            && self.light.is_none()
    }

    /// Names the first thing that is wrong.
    pub fn check(&self) -> Result<(), (String, &'static str)> {
        if let ParticleStyle::Mesh { model } = &self.style
            && model.is_empty()
        {
            return Err(("style.model".into(), "the path of a model, or box, sphere, shard"));
        }
        if !self.colors.is_sorted_by(|a, b| a.at <= b.at) {
            return Err(("colors".into(), "stops in ascending order"));
        }
        if let Some(i) = self.children.iter().position(|c| c.emitter.is_empty()) {
            return Err((format!("children.{i}.emitter"), "the name of a child object"));
        }
        Ok(())
    }
}

/// A sharp splinter about one metre long.
pub(super) fn shard() -> crate::mesh::MeshData {
    use crate::mesh::{MeshData, Vertex};
    let p = [Vec3::new(-0.5, -0.2, -0.1), Vec3::new(0.45, -0.25, 0.05), Vec3::new(-0.1, 0.4, 0.0), Vec3::new(-0.05, -0.05, 0.3)];
    let mut mesh = MeshData::new(Vec::new(), Vec::new());
    for [a, b, c] in [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]] {
        let n = (p[b] - p[a]).cross(p[c] - p[a]).normalize();
        let base = mesh.vertices.len() as u32;
        for (i, uv) in [(a, [0.0, 1.0]), (b, [1.0, 1.0]), (c, [0.5, 0.0])] {
            mesh.vertices.push(Vertex::new(p[i], n, uv));
        }
        mesh.indices.extend([base, base + 1, base + 2]);
    }
    mesh
}

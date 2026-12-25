//! Particle emitters: smoke, sparks, rain. An emitter is the `particles` component of an object: it is written in a
//! scene file (or made by `obj:particles({ ... })`), saved with the scene, edited through the registry and the command
//! layer, and simulated on the CPU by default. [`burst_gpu`] opts into a vertex-simulated
//! ballistic burst. [`set_compute`] selects persistent compute simulation, including continuous
//! emission and overlapping bursts. All three paths draw one mesh of camera-facing quads.

mod ballistic;
mod compute;
mod forces;
mod looks;
mod simulate;
mod spec;
pub use compute::{ComputeFrame, ComputeParticle, set_compute};
pub use forces::{Force, VectorField};
pub use spec::{ParticleChild, ParticleCollision, ParticleLight, ParticleMoment, ParticleStyle};

use std::collections::{BTreeMap, BTreeSet};

use glam::{Quat, Vec2, Vec3};
use spark_reflect::{Reflect, ReflectEnum, ReflectError, TypeInfo, Value};

use crate::assets::{ImageData, MeshId, TextureId};
use crate::color::Color;
use crate::curve::{ColorStop, Curve};
use crate::material::{BlendMode, Material};
use crate::mesh::{MeshData, Vertex};
use crate::scene::{Object, ObjectId, Scene};
use crate::shader::ShaderId;
use crate::world::World;

/// Most particles of one emitter.
pub const MAX_PARTICLES: usize = 20_000;

/// Shared 2D/3D emission clock. Lifetime advances even while hidden or manually stopped;
/// only visible, enabled time earns particles. Bursts are independent of this clock.
#[derive(Clone, Debug, Default)]
pub(crate) struct RateClock {
    elapsed: f64,
    due: f32,
    requested: u32,
    earned: f64,
}

impl RateClock {
    /// The part of the next particle that is already earned, 0..1.
    pub(crate) fn due(&self) -> f32 {
        self.due
    }

    /// Returns whole requests and the fraction of this movement segment that could emit.
    pub(crate) fn advance(&mut self, dt: f32, rate: f32, duration: Option<f32>, emitting: &mut bool, shown: bool) -> (usize, f32) {
        let start = self.elapsed;
        self.elapsed += f64::from(dt);
        let enabled = *emitting && shown;
        let rate = rate.max(0.0);
        let demand = (self.due + rate * dt).max(0.0);
        let Some(duration) = duration else {
            // Keep the existing f32 cadence and seeded replay of an endless stream.
            self.requested = 0;
            self.earned = 0.0;
            return (if enabled { self.consume(demand) } else { 0 }, 1.0);
        };

        let end = f64::from(duration);
        let finished = self.elapsed >= end;
        if finished {
            *emitting = false;
        }
        let active = (end - start).min(f64::from(dt));
        if !enabled || active <= 0.0 || rate == 0.0 {
            return (0, 0.0);
        }

        // Keep full ticks unchanged. At the deadline round the integrated request
        // once, not the tiny remainder after subtracting previous frame times.
        // 25 ms at 120/s spans 1.5 ticks at 60 Hz and must earn exactly three.
        if self.earned == 0.0 {
            self.earned = f64::from(self.due);
        }
        self.earned += f64::from(rate) * active;
        if finished {
            let final_demand = (self.earned as f32 - self.requested as f32).max(0.0);
            self.requested = 0;
            self.earned = 0.0;
            return (self.consume(final_demand), (active / f64::from(dt)) as f32);
        }

        let n = self.consume(demand);
        // Keep the integer offset exact in f32, including at extreme finite rates.
        // Count requests even where the emitter cap rejected actual births.
        if self.earned >= f64::from(1 << 24) {
            self.requested = 0;
            self.earned = 0.0;
        } else {
            self.requested += n as u32;
        }
        (n, 1.0)
    }

    fn consume(&mut self, demand: f32) -> usize {
        // Capacity drops whole requests; only the fraction may carry over.
        // An overflowing product still supplies a full tick, but no fraction.
        self.due = if demand.is_finite() { demand.fract() } else { 0.0 };
        demand as usize
    }
}

/// Vertex color and alpha travel in the normal and the integer part of `uv.x`.
const SHADER: &str = "fn vertex(v: VertexInput) -> Fragment {
    var w = v;
    let a = floor(v.uv.x * 0.5);
    w.uv = vec2<f32>(v.uv.x - a * 2.0, v.uv.y);
    w.normal = vec3<f32>(0.0, 1.0, 0.0);
    var f = default_vertex(w);
    f.custom = vec4<f32>(v.normal, a / 255.0);
    return f;
}
fn fragment(f: Fragment) -> vec4<f32> {
    let t = textureSample(base_texture, base_sampler, f.uv);
    let a = t.a * f.custom.a;
    if (a < 0.004) {
        discard;
    }
    return vec4<f32>(t.rgb * f.custom.rgb, a);
}
";

/// Side of the generated default sprite in pixels: cheap to upload once, fine enough that the falloff has no steps.
const DEFAULT_SPRITE_SIZE: u32 = 64;

/// The sprite of an emitter without a texture: a white disc whose alpha falls off to zero at the edge. Generated
/// once per world instead of shipping an asset file, so smoke, fire and dust are soft by default.
fn default_sprite() -> ImageData {
    let size = DEFAULT_SPRITE_SIZE;
    let center = (size as f32 - 1.0) * 0.5;
    // Half the picture: a pixel at the edge is one radius from the centre.
    let radius = size as f32 * 0.5;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - center) / radius;
            let dy = (y as f32 - center) / radius;
            let r = (dx * dx + dy * dy).sqrt().min(1.0);
            let falloff = (1.0 - r) * (1.0 - r);
            pixels.extend_from_slice(&[255, 255, 255, (falloff * 255.0).round() as u8]);
        }
    }
    match ImageData::try_new(size, size, pixels) {
        Ok(image) => image,
        Err(e) => {
            log::error!("default particle sprite: {e}");
            ImageData::solid(Color::WHITE)
        }
    }
}

/// Where particles appear, around the object.
#[derive(Clone, Copy, Debug, PartialEq, ReflectEnum)]
pub enum EmitShape {
    /// All at the object's position.
    #[reflect(name = "point")]
    Point,
    /// Anywhere in a ball around the object.
    #[reflect(name = "sphere")]
    Sphere {
        /// Radius of the ball in meters (0 = the object's position).
        #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m")]
        radius: f32,
    },
    /// Anywhere in a box around the object.
    #[reflect(name = "box")]
    Box {
        /// Full size of the box per axis, in meters.
        size: Vec3,
    },
}

/// How an emitter makes particles: the `particles` component of an object. Pairs are ranges; a particle picks a value
/// in between. Its reflected form is [`SpecMeta`] (the file, the inspector and the commands read that).
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleSpec {
    /// Particles per second.
    pub rate: f32,
    /// Seconds a particle lives: `[min, max]`.
    pub life: [f32; 2],
    /// Speed at birth along `direction`, in m/s: `[min, max]`.
    pub speed: [f32; 2],
    /// Direction particles are born along, in the object's space.
    pub direction: Vec3,
    /// Half angle of the cone around `direction`, in radians (pi = everywhere).
    pub spread: f32,
    /// Where particles are born, around the object.
    pub shape: EmitShape,
    /// Added to the velocity every second (m/s2).
    pub gravity: Vec3,
    /// Share of the velocity lost per second.
    pub drag: f32,
    /// Size at birth and at death, in meters: `[birth, death]` (they need not be sorted).
    pub size: [f32; 2],
    /// Color at birth and at death.
    pub color: [Color; 2],
    /// Angular speed in radians per second, sampled from `[min, max]`.
    pub spin: [f32; 2],
    /// How the particles blend with what is behind them.
    pub blend: BlendMode,
    /// Texture of the particles; the scene file holds its path. No texture = a generated soft round sprite.
    pub texture: Option<TextureId>,
    /// Columns and rows of the texture: the cells play over the life of a particle.
    pub grid: [u32; 2],
    /// Particles move with the object.
    pub local: bool,
    /// Most particles alive (at most [`MAX_PARTICLES`]).
    pub max: u32,
    /// Seconds the emitter works; absent = until stopped.
    pub duration: Option<f32>,
    /// Seed of the random numbers: the same seed makes the same particles in every run.
    pub seed: u32,
    /// Multiplies `size` over the life of a particle (0..1). Empty = nothing changes.
    pub size_curve: Curve,
    /// Colors over the life of a particle, instead of `color`.
    pub colors: Vec<ColorStop>,
    pub style: ParticleStyle,
    /// Lamps and the sun light the particles.
    pub lit: bool,
    pub forces: Vec<Force>,
    /// Particles hit the bodies of the world.
    pub collide: Option<ParticleCollision>,
    pub children: Vec<ParticleChild>,
    pub light: Option<ParticleLight>,
}

impl Default for ParticleSpec {
    fn default() -> Self {
        Self {
            rate: 20.0,
            life: [1.0, 1.0],
            speed: [1.0, 1.0],
            direction: Vec3::Y,
            spread: 0.4,
            shape: EmitShape::Point,
            gravity: Vec3::ZERO,
            drag: 0.0,
            size: [0.2, 0.2],
            color: [Color::WHITE, Color::rgba(1.0, 1.0, 1.0, 0.0)],
            spin: [0.0, 0.0],
            blend: BlendMode::Alpha,
            texture: None,
            grid: [1, 1],
            local: false,
            max: 1000,
            duration: None,
            seed: 0,
            size_curve: Curve::default(),
            colors: Vec::new(),
            style: ParticleStyle::Sprite,
            lit: false,
            forces: Vec::new(),
            collide: None,
            children: Vec::new(),
            light: None,
        }
    }
}

/// The two colors of a particle: at birth and at death. Its reflected form (a scene file writes
/// `color = { start = "#ff8800", end = "#ff880000" }`); Luau still takes `{ from, to }`.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Fade {
    /// Color at birth.
    pub start: Color,
    /// Color at death.
    pub end: Color,
}

impl Default for Fade {
    fn default() -> Self {
        Self { start: Color::WHITE, end: Color::rgba(1.0, 1.0, 1.0, 0.0) }
    }
}

/// The cells of the texture of a particle: the cells play over the life of a particle.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Cells {
    /// Columns of the texture (1 to 64).
    #[reflect(range = 1..=64, clamp)]
    pub columns: u32,
    /// Rows of the texture (1 to 64).
    #[reflect(range = 1..=64, clamp)]
    pub rows: u32,
}

impl Default for Cells {
    fn default() -> Self {
        Self { columns: 1, rows: 1 }
    }
}

/// The reflected form of [`ParticleSpec`]: the same fields with the types the reflection system can hold (`[f32; 2]`
/// is a vector, but an array of colors or of integers cannot implement `ReflectField` outside this crate). The scene
/// file, the inspector, the commands and `api.json` are driven by this metadata.
#[derive(Clone, Debug, PartialEq, Reflect)]
struct SpecMeta {
    /// Particles per second.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "Hz", step = 0.5)]
    rate: f32,
    /// Seconds a particle lives: `[min, max]`.
    life: [f32; 2],
    /// Speed at birth along `direction`, in m/s: `[min, max]`.
    speed: [f32; 2],
    /// Direction particles are born along, in the object's space.
    direction: Vec3,
    /// Half angle of the cone around `direction`, in radians (pi = everywhere).
    #[reflect(range = 0.0..=std::f32::consts::PI, clamp, unit = "rad")]
    spread: f32,
    /// Where particles are born, around the object.
    shape: EmitShape,
    /// Added to the velocity every second (m/s2).
    gravity: Vec3,
    /// Share of the velocity lost per second.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    drag: f32,
    /// Size at birth and at death, in meters: `[birth, death]` (they need not be sorted).
    size: [f32; 2],
    /// Color at birth and at death.
    color: Fade,
    /// Angular speed in radians per second, sampled from `[min, max]`.
    spin: [f32; 2],
    /// How the particles blend with what is behind them.
    blend: BlendMode,
    /// Texture of the particles; the scene file holds its path. No texture = a generated soft round sprite.
    #[reflect(transient)]
    texture: Option<TextureId>,
    /// Columns and rows of the texture: the cells play over the life of a particle.
    grid: Cells,
    /// Particles move with the object.
    local: bool,
    /// Most particles alive (at most [`MAX_PARTICLES`]).
    #[reflect(range = 1..=MAX_PARTICLES, clamp)]
    max: u32,
    /// Seconds the emitter works; absent = until stopped.
    duration: Option<f32>,
    /// Seed of the random numbers: the same seed makes the same particles in every run.
    seed: u32,
    /// Multiplies `size` over the life of a particle: points `[share of life, factor]` of a smooth curve.
    size_curve: Curve,
    /// Colors over the life of a particle, instead of `color`.
    colors: Vec<ColorStop>,
    /// What a particle looks like.
    style: ParticleStyle,
    /// Lamps and the sun light the particles.
    lit: bool,
    /// What pushes the particles besides gravity and drag.
    forces: Vec<Force>,
    /// Particles hit the bodies of the world.
    collide: Option<ParticleCollision>,
    /// Particles make particles of other emitters.
    children: Vec<ParticleChild>,
    /// Some of the particles carry lamps.
    light: Option<ParticleLight>,
}

impl Default for SpecMeta {
    /// The defaults of a new emitter.
    fn default() -> Self {
        Self::from(ParticleSpec::default())
    }
}

impl From<ParticleSpec> for SpecMeta {
    fn from(s: ParticleSpec) -> Self {
        Self {
            rate: s.rate,
            life: s.life,
            speed: s.speed,
            direction: s.direction,
            spread: s.spread,
            shape: s.shape,
            gravity: s.gravity,
            drag: s.drag,
            size: s.size,
            color: Fade { start: s.color[0], end: s.color[1] },
            spin: s.spin,
            blend: s.blend,
            texture: s.texture,
            grid: Cells { columns: s.grid[0], rows: s.grid[1] },
            local: s.local,
            max: s.max,
            duration: s.duration,
            seed: s.seed,
            size_curve: s.size_curve,
            colors: s.colors,
            style: s.style,
            lit: s.lit,
            forces: s.forces,
            collide: s.collide,
            children: s.children,
            light: s.light,
        }
    }
}

impl From<SpecMeta> for ParticleSpec {
    fn from(m: SpecMeta) -> Self {
        Self {
            rate: m.rate,
            life: m.life,
            speed: m.speed,
            direction: m.direction,
            spread: m.spread,
            shape: m.shape,
            gravity: m.gravity,
            drag: m.drag,
            size: m.size,
            color: [m.color.start, m.color.end],
            spin: m.spin,
            blend: m.blend,
            texture: m.texture,
            grid: [m.grid.columns, m.grid.rows],
            local: m.local,
            max: m.max,
            duration: m.duration,
            seed: m.seed,
            size_curve: m.size_curve,
            colors: m.colors,
            style: m.style,
            lit: m.lit,
            forces: m.forces,
            collide: m.collide,
            children: m.children,
            light: m.light,
        }
    }
}

impl Reflect for ParticleSpec {
    /// The metadata of [`SpecMeta`], under the name `ParticleSpec` (errors and tools name the component's type, not
    /// the struct that holds its metadata).
    fn type_info() -> &'static TypeInfo {
        static INFO: std::sync::OnceLock<TypeInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(|| {
            let meta = SpecMeta::type_info();
            TypeInfo { name: "ParticleSpec", doc: meta.doc, fields: meta.fields }
        })
    }
    fn to_value(&self) -> Value {
        SpecMeta::from(self.clone()).to_value()
    }
    fn from_value(v: &Value) -> Result<Self, ReflectError> {
        Ok(SpecMeta::from_value(v)?.into())
    }
    fn get(&self, path: &str) -> Result<Value, ReflectError> {
        SpecMeta::from(self.clone()).get(path)
    }
    fn set(&mut self, path: &str, v: Value) -> Result<(), ReflectError> {
        let mut m = SpecMeta::from(self.clone());
        m.set(path, v)?;
        *self = m.into();
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Particle {
    pos: Vec3,
    vel: Vec3,
    age: f32,
    life: f32,
    angle: f32,
    spin: f32,
    /// Counts the particles of an emitter: a particle keeps its lamp and its place in a band.
    serial: u32,
    /// The band it belongs to: the serial of the particle it follows.
    strand: u32,
    /// Surface it hit in this step, or zero.
    hit: Vec3,
}

/// One running emitter: the simulation of an object's `particles` component.
#[derive(Clone, Debug)]
pub struct Emitter {
    /// The component value being simulated (synced from the object; see [`sync`]).
    pub spec: ParticleSpec,
    pub emitting: bool,
    alive: Vec<Particle>,
    /// An opt-in batch leaves the birth records untouched while the shader advances them.
    batch: Option<Box<ballistic::Batch>>,
    request_compute: bool,
    compute: Option<Box<ComputeFrame>>,
    clock: RateClock,
    /// Last sampled pose: its translation spreads births along the path; the whole transform
    /// keeps local particles in place after their owner and its parents are gone.
    last: Option<glam::Affine3A>,
    rng: u64,
    drawn: Option<(ObjectId, MeshId)>,
    /// Time spent continuously using at most a quarter of the resident mesh.
    quiet: Option<f32>,
    born: u32,
    /// Lamps with the serial of the particle that carries each.
    lamps: Vec<(ObjectId, u32)>,
    model: Option<looks::Model>,
}

impl Emitter {
    pub fn count(&self) -> usize {
        self.alive.len() + self.compute.as_ref().map_or(0, |frame| frame.count())
    }

    // A one-frame dip between bursts must not cause a resize/upload cycle. Measure simulated
    // time between two low samples, so a pause or the step that killed a burst cannot age it.
    fn reclaim(&mut self, have: usize, target: usize, dt: f32) -> bool {
        if self.batch.is_some() || target * 4 > have {
            self.quiet = None;
            return false;
        }
        let elapsed = self.quiet.map_or(0.0, |t| t + dt);
        if elapsed < 1.0 {
            self.quiet = Some(elapsed);
            return false;
        }
        self.quiet = None;
        self.alive.shrink_to(target);
        if let Some(frame) = &mut self.compute {
            frame.compact();
        }
        true
    }

    fn random(&mut self) -> f32 {
        // xorshift64*: the same numbers in every run.
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn between(&mut self, [a, b]: [f32; 2]) -> f32 {
        let k = self.random();
        a + (b - a) * k
    }

    /// A direction inside the cone.
    fn cone(&mut self) -> Vec3 {
        let axis = self.spec.direction.normalize_or(Vec3::Y);
        let min = self.spec.spread.clamp(0.0, std::f32::consts::PI).cos();
        let z = self.between([min, 1.0]);
        let around = self.between([0.0, std::f32::consts::TAU]);
        let r = (1.0 - z * z).max(0.0).sqrt();
        Quat::from_rotation_arc(Vec3::Z, axis) * Vec3::new(r * around.cos(), r * around.sin(), z)
    }

    fn available(&self) -> usize {
        (self.spec.max as usize).min(MAX_PARTICLES).saturating_sub(self.count())
    }

    fn birth(&mut self, place: &glam::Affine3A, at: Vec3, push: Vec3, strand: u32) {
        debug_assert!(self.available() > 0);
        let offset = match self.spec.shape {
            EmitShape::Point => Vec3::ZERO,
            EmitShape::Box { size } => {
                let k = Vec3::new(self.random(), self.random(), self.random());
                (k - 0.5) * size
            }
            EmitShape::Sphere { radius } => {
                let z = self.between([-1.0, 1.0]);
                let a = self.between([0.0, std::f32::consts::TAU]);
                let d = radius * self.random().cbrt();
                let s = (1.0 - z * z).max(0.0).sqrt();
                Vec3::new(s * a.cos(), s * a.sin(), z) * d
            }
        };
        let dir = self.cone();
        let speed = self.between(self.spec.speed);
        let (pos, vel) = if self.spec.local {
            // Only one that follows a particle of another emitter is born away from the object.
            let at = if strand == 0 { Vec3::ZERO } else { place.inverse().transform_point3(at) };
            (at + offset, dir * speed)
        } else {
            let turn = place.matrix3;
            (
                at + Vec3::from(turn * glam::Vec3A::from(offset)),
                Vec3::from(turn * glam::Vec3A::from(dir)).normalize_or(Vec3::Y) * speed + push,
            )
        };
        let life = self.between(self.spec.life).max(0.01);
        let spin = self.between(self.spec.spin);
        let angle = if spin == 0.0 { 0.0 } else { self.between([0.0, std::f32::consts::TAU]) };
        self.born = self.born.wrapping_add(1);
        self.alive.push(Particle { pos, vel, age: 0.0, life, angle, spin, serial: self.born, strand, hit: Vec3::ZERO });
    }
}

/// All emitters of a world.
#[derive(Debug, Default)]
pub struct Particles {
    emitters: BTreeMap<ObjectId, Emitter>,
    shader: Option<ShaderId>,
    burst_shader: Option<ShaderId>,
    /// Soft round sprite used by emitters without a texture; made on first use and shared by all of them.
    sprite: Option<TextureId>,
    lit_shader: Option<ShaderId>,
    fields: forces::Fields,
}

impl Particles {
    pub(crate) fn remove_object(&mut self, id: ObjectId, pose: glam::Mat4) {
        if let Some(e) = self.emitters.get_mut(&id) {
            if e.count() == 0 && e.drawn.is_none() && e.lamps.is_empty() && e.model.is_none() {
                self.emitters.remove(&id);
            } else {
                e.emitting = false;
                if e.spec.local {
                    e.last = Some(glam::Affine3A::from_mat4(pose));
                }
            }
        }
    }
    pub fn get(&self, owner: ObjectId) -> Option<&Emitter> {
        self.emitters.get(&owner)
    }

    pub fn get_mut(&mut self, owner: ObjectId) -> Option<&mut Emitter> {
        self.emitters.get_mut(&owner)
    }

    /// A fading tail still has a count, but only a live component can emit new particles.
    pub(crate) fn attached_mut(&mut self, scene: &Scene, owner: ObjectId) -> Option<&mut Emitter> {
        scene.get(owner)?.emitter.as_ref()?;
        self.get_mut(owner)
    }

    /// Destruction can happen between burst and first draw. Until the last particle
    /// dies, the runtime still references its image, even without a scene object.
    pub fn tail_textures<'a>(&'a self, scene: &'a Scene) -> impl Iterator<Item = (ObjectId, TextureId)> + 'a {
        self.emitters.iter().filter_map(|(&owner, emitter)| {
            let texture = emitter.spec.texture?;
            (emitter.count() != 0 && scene.get(owner).is_none_or(|o| o.emitter.is_none())).then_some((owner, texture))
        })
    }

    pub fn len(&self) -> usize {
        self.emitters.len()
    }

    /// Moves the particles; returns the objects that draw them. What the GPU simulates comes back to the CPU first and
    /// goes to the GPU again with the next update.
    pub(crate) fn shift(&mut self, by: Vec3) -> Vec<ObjectId> {
        for e in self.emitters.values_mut() {
            e.resume_cpu();
            e.restore_particles();
            if !e.spec.local {
                e.alive.iter_mut().for_each(|p| p.pos += by);
            }
            if let Some(last) = &mut e.last {
                last.translation += glam::Vec3A::from(by);
            }
        }
        let helpers = |e: &Emitter| {
            let model = e.model.as_ref().map(|m| m.root);
            e.drawn.map(|d| d.0).into_iter().chain(model).chain(e.lamps.iter().map(|l| l.0)).collect::<Vec<_>>()
        };
        self.emitters.values().flat_map(helpers).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }
}

/// Gives an object an emitter (replacing the one it has, whose particles vanish). The spec is stored in the object's
/// `particles` component, so the emitter is saved with the scene and edited like any other component.
pub fn attach(world: &mut World, owner: ObjectId, spec: ParticleSpec) {
    let Some(o) = world.scene.get_mut(owner) else { return };
    o.emitter = Some(spec.clone());
    start(world, owner, spec);
}

/// Starts (or restarts) the simulation of an emitter from `spec`, dropping the particles it had.
fn start(world: &mut World, owner: ObjectId, spec: ParticleSpec) {
    drop_runtime(world, owner);
    let rng = seed_rng(spec.seed);
    let emitter = Emitter {
        spec,
        emitting: true,
        alive: Vec::new(),
        batch: None,
        request_compute: false,
        compute: None,
        clock: RateClock::default(),
        last: None,
        rng,
        drawn: None,
        quiet: None,
        born: 0,
        lamps: Vec::new(),
        model: None,
    };
    world.particles.emitters.insert(owner, emitter);
}

/// The random numbers of an emitter from its seed (splitmix64, then never 0 for the xorshift): the same seed always
/// makes the same particles.
fn seed_rng(seed: u32) -> u64 {
    let mut x = u64::from(seed) ^ 0x2545_F491_4F6C_DD1D;
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x | 1
}

/// Removes the emitter of an object with its particles and its `particles` component.
pub fn remove(world: &mut World, owner: ObjectId) -> bool {
    if let Some(o) = world.scene.get_mut(owner) {
        o.emitter = None;
    }
    drop_runtime(world, owner)
}

/// Forgets the simulation of an emitter (its particles and the object that draws them); the component is not touched.
fn drop_runtime(world: &mut World, owner: ObjectId) -> bool {
    let Some(e) = world.particles.emitters.remove(&owner) else { return false };
    retire_draw(world, e.drawn);
    looks::retire(world, e.lamps, e.model);
    true
}

fn retire_draw(world: &mut World, drawn: Option<(ObjectId, MeshId)>) {
    if let Some((id, mesh)) = drawn {
        world.destroy_object(id);
        world.assets.free_mesh(mesh);
    }
}

/// Brings the running emitters in line with the `particles` components: an object that has the component gets an
/// emitter (a saved emitter therefore starts with its scene, before any script runs), a changed component reaches the
/// running emitter, and one whose component is gone stops and goes with its last particles.
pub fn sync(world: &mut World) {
    sync_attached(world);
    let stopped: Vec<(ObjectId, bool)> = world
        .particles
        .emitters
        .iter()
        .filter(|(id, _)| world.scene.get(**id).is_none_or(|o| o.emitter.is_none()))
        .map(|(id, _)| (*id, world.scene.get(*id).is_some()))
        .collect();
    for (id, alive_object) in stopped {
        let empty = world.particles.emitters.get(&id).is_some_and(|e| e.count() == 0);
        if let Some(e) = world.particles.emitters.get_mut(&id) {
            e.emitting = false;
        }
        // A destroyed object's last particles finish on their own (see `update`).
        if alive_object && empty {
            drop_runtime(world, id);
        }
    }
}

// Only component changes and restores need a standalone sync. During simulation
// the owner check belongs in the existing update loop, not a second map traversal.
fn sync_attached(world: &mut World) {
    let wanted: Vec<(ObjectId, ParticleSpec)> =
        world.scene.runtime_objects().filter_map(|(id, o)| o.emitter.clone().map(|s| (id, s))).collect();
    for (id, spec) in wanted {
        match world.particles.emitters.get_mut(&id) {
            Some(e) if e.spec == spec => {}
            Some(e) => e.spec = spec,
            None => start(world, id, spec),
        }
    }
}

/// `count` particles at once.
pub fn burst(world: &mut World, owner: ObjectId, count: usize) -> bool {
    let Some(e) = world.particles.attached_mut(&world.scene, owner) else { return false };
    let count = count.min(e.available());
    if count != 0 {
        e.resume_cpu();
    }
    let place = glam::Affine3A::from_mat4(world.scene.world_matrix(owner));
    // A burst can lose its owner before the first update. Do not reset world-space interpolation.
    if e.spec.local {
        e.last = Some(place);
    }
    for _ in 0..count {
        e.birth(&place, place.translation.into(), Vec3::ZERO, 0);
    }
    true
}

/// Emit once, using a static birth mesh when one ballistic cohort can be drawn without sorting.
/// Returns None for a missing emitter; Some(false) keeps the current emitter mode (or no births).
/// Some(true) means a GPU batch is prepared, not that a headless run actually rendered it.
pub fn burst_gpu(world: &mut World, owner: ObjectId, count: usize) -> Option<bool> {
    let empty = world.particles.get(owner)?.count() == 0;
    if !burst(world, owner, count) {
        return None;
    }
    let e = world.particles.get(owner)?;
    if e.request_compute
        || !empty
        || e.alive.is_empty()
        || world.scene[owner].emitter.as_ref() != Some(&e.spec)
        || !ballistic::Batch::supported(e)
    {
        return Some(false);
    }
    let shader = match world.particles.burst_shader {
        Some(shader) => shader,
        None => match world.assets.add_shader("spark particle burst", ballistic::SHADER) {
            Ok(shader) => shader,
            Err(error) => {
                log::warn!("particle burst shader unavailable, simulating on CPU: {error}");
                return Some(false);
            }
        },
    };
    world.particles.burst_shader = Some(shader);
    let e = world.particles.get_mut(owner)?;
    e.batch = Some(Box::new(ballistic::Batch::new(e, shader)));
    Some(true)
}

/// Forgets every emitter (the objects go with the scene).
pub fn clear(world: &mut World) {
    world.particles = Particles::default();
}

/// Rewinding restores the scene, not its transient billboards or live particles. Release
/// only their private meshes: the asset store, including the shared sprite and shaders,
/// is still the same generation. A full restart instead reloads assets and calls clear.
pub(crate) fn after_restore(world: &mut World) {
    let mut retired: BTreeSet<_> = world.particles.emitters.values().filter_map(|e| e.drawn.map(|(_, mesh)| mesh)).collect();
    world.particles.emitters.clear();
    if retired.is_empty() {
        return;
    }
    // A snapshot from a different run may use the same numeric slots as ordinary
    // geometry. Never retire an incoming mesh or LOD with the old scene's helpers.
    for (_, object) in world.scene.iter() {
        for mesh in object.mesh.into_iter().chain(object.lod.iter().map(|&(_, m)| m)) {
            retired.remove(&mesh);
        }
    }
    for mesh in retired {
        world.assets.free_mesh(mesh);
    }
}

/// Advances emitters after the camera has moved. Only CPU particles need new billboard vertices every frame.
pub fn update(world: &mut World, dt: f32) {
    sync_attached(world);
    if world.particles.emitters.is_empty() {
        return;
    }
    let owners: Vec<ObjectId> = world.particles.emitters.keys().copied().collect();
    let mut events = simulate::Events::default();
    for owner in owners {
        let object = world.scene.get(owner);
        let attached = object.is_some_and(|o| o.emitter.is_some());
        let exists = object.is_some();
        let shown = exists && world.scene.is_visible(owner);
        let Some(e) = world.particles.emitters.get_mut(&owner) else { continue };
        let place =
            if exists { glam::Affine3A::from_mat4(world.scene.world_matrix(owner)) } else { e.last.unwrap_or(glam::Affine3A::IDENTITY) };
        if !attached {
            e.emitting = false;
        }
        if e.request_compute && e.spec.is_plain() && matches!(e.spec.blend, BlendMode::Additive | BlendMode::Alpha) {
            e.resume_cpu();
            e.compute.get_or_insert_default().begin(e.spec.clone(), &place, dt, &mut e.alive);
        } else {
            e.restore_particles();
        }
        if e.compute.is_none() && !e.advance_batch(dt) {
            simulate::step(
                e,
                &mut events,
                owner,
                &place,
                dt,
                &world.physics,
                &mut simulate::Air {
                    wind: world.render.wind,
                    time: world.time.elapsed,
                    origin: world.origin.at(),
                    assets: &world.assets,
                    fields: &mut world.particles.fields,
                },
            );
        }
        let here: Vec3 = place.translation.into();
        let (requests, span) = e.clock.advance(dt, e.spec.rate, e.spec.duration, &mut e.emitting, shown);
        if requests != 0 {
            let from = e.last.map_or(here, |pose| pose.translation.into());
            // Capacity drops the tail, not the spacing. A finite trail stops where its clock ended.
            let n = requests.min(MAX_PARTICLES);
            for i in 0..n.min(e.available()) {
                let fraction = (i + 1) as f32 / n as f32;
                e.birth(&place, from.lerp(here, fraction * span), Vec3::ZERO, 0);
            }
        }
        if exists {
            e.last = Some(place);
        }
        if let Some(frame) = &mut e.compute {
            frame.finish(&mut e.alive);
        }
        if !e.spec.children.is_empty() && dt > 0.0 {
            simulate::follow(world, owner, &place, &mut events, dt);
        }
        events.clear();
        looks::lamps(world, owner, &place, shown || !exists);
        let Some(e) = world.particles.emitters.get(&owner) else { continue };
        if !attached && e.count() == 0 {
            drop_runtime(world, owner);
            continue;
        }
        draw(world, owner, &place, shown || !exists, dt);
    }
}

fn billboards(particles: &[Particle], spec: &ParticleSpec, place: &glam::Affine3A, camera: &crate::Camera, vertices: &mut Vec<Vertex>) {
    let (cam_right, cam_up) = (camera.right(), camera.up());
    let at = |p: &Particle| if spec.local { place.transform_point3(p.pos) } else { p.pos };
    let [cols, rows] = spec.grid.map(|n| n.max(1));
    let draw = |p: &Particle| {
        let k = p.age / p.life;
        let half = spec.size_at(k) * 0.5;
        let c = spec.color_at(k);
        let rgb = c.to_linear();
        let alpha = (c.a.clamp(0.0, 1.0) * 255.0).round() * 2.0;
        let (sin, cos) = p.angle.sin_cos();
        let center = at(p);
        let (x, y) = match spec.style {
            ParticleStyle::Streak { length } => {
                let way = if spec.local { place.transform_vector3(p.vel) } else { p.vel };
                let (along, speed) = (way.normalize_or(cam_up), way.length());
                let side = along.cross(center - camera.position).normalize_or(cam_right);
                (side * half, along * (half + speed * length * 0.5))
            }
            ParticleStyle::Flat => {
                let axis = |v: Vec3| place.transform_vector3(v).normalize_or(v);
                let (right, up) = (axis(Vec3::X), axis(Vec3::NEG_Z));
                ((right * cos + up * sin) * half, (up * cos - right * sin) * half)
            }
            _ => ((cam_right * cos + cam_up * sin) * half, (cam_up * cos - cam_right * sin) * half),
        };
        let cell = ((k * (cols * rows) as f32) as u32).min(cols * rows - 1);
        let size = Vec2::new(1.0 / cols as f32, 1.0 / rows as f32);
        let uv = Vec2::new((cell % cols) as f32, (cell / cols) as f32) * size;
        for (dx, dy, u, v) in [(-1.0, -1.0, 0.0, 1.0), (1.0, -1.0, 1.0, 1.0), (1.0, 1.0, 1.0, 0.0), (-1.0, 1.0, 0.0, 0.0)] {
            vertices.push(Vertex {
                position: (center + x * dx + y * dy).to_array(),
                normal: [rgb[0], rgb[1], rgb[2]],
                uv: [uv.x + size.x * u + alpha, uv.y + size.y * v],
                ..Default::default()
            });
        }
    };
    if spec.blend == BlendMode::Additive {
        particles.iter().for_each(draw);
    } else {
        // Every point on a billboard has the same view depth, not the same distance
        // to the eye. Sort a view, not the simulation: ties always retain birth order,
        // even after a camera turn or a switch to and from compute.
        let forward = camera.forward();
        let mut order: Vec<_> = particles.iter().enumerate().map(|(i, p)| (i, (at(p) - camera.position).dot(forward))).collect();
        order.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        order.into_iter().map(|(i, _)| &particles[i]).for_each(draw);
    }
}

fn draw(world: &mut World, owner: ObjectId, place: &glam::Affine3A, shown: bool, dt: f32) {
    if looks::models(world, owner, place, shown) {
        return;
    }
    let Some(e) = world.particles.emitters.get_mut(&owner) else { return };
    let quads = e.count();
    // The object may be gone with its scene; the mesh is still there.
    let mesh_id = e.drawn.map(|d| d.1);
    let object = e.drawn.map(|d| d.0).filter(|id| world.scene.contains(*id));
    let have = mesh_id.and_then(|m| world.assets.mesh(m)).map_or(0, |m| m.vertices.len() / 4);
    let target = quads.next_power_of_two().clamp(32, MAX_PARTICLES);
    let reclaim = e.reclaim(have, target, dt);
    if quads == 0 {
        if reclaim {
            let drawn = e.drawn.take();
            retire_draw(world, drawn);
            return;
        }
        if let Some(id) = object {
            world.scene[id].visible = false;
            world.scene[id].local_bounds = crate::mesh::Aabb::EMPTY;
        }
        return;
    }
    if let Some(id) = object
        && let Some(batch) = &e.batch
        && batch.uploaded
        && world.scene[id].mesh == mesh_id
        && world.scene[id].material.shader == Some(batch.shader)
    {
        batch.present(&mut world.scene[id], shown);
        return;
    }
    // Persistent slots can have holes until a deliberate compaction. A device that
    // could not bind the peak mesh can resume compute as soon as the tail fits.
    let computing = e.compute.is_some();
    let needed = e.compute.as_ref().map_or(quads, |frame| frame.slots as usize);
    let room = if reclaim || needed > have { needed.next_power_of_two().clamp(32, MAX_PARTICLES) } else { have };
    let mut vertices = if computing { Vec::new() } else { Vec::with_capacity(room * 4) };
    if let Some(batch) = &e.batch {
        batch.vertices(&e.alive, &mut vertices);
    } else if !computing && e.spec.style == ParticleStyle::Ribbon {
        looks::ribbon(&e.alive, &e.spec, place, &world.scene.camera, &mut vertices);
    } else if !computing {
        billboards(&e.alive, &e.spec, place, &world.scene.camera, &mut vertices);
    }
    let spot = vertices.last().map_or([0.0; 3], |v| v.position);
    let resized = room != have;
    let (texture, blend, lit) = (e.spec.texture, e.spec.blend, e.spec.lit);
    let shader = if let Some(batch) = &e.batch {
        Some(batch.shader)
    } else if lit {
        looks::lit_shader(world)
    } else {
        let shader =
            world.particles.shader.or_else(|| world.assets.add_shader("spark particles", SHADER).map_err(|m| log::error!("{m}")).ok());
        world.particles.shader = shader;
        shader
    };
    if resized && let Some(m) = mesh_id {
        // Reuse the asset slot without keeping all earlier vertex/index arrays resident.
        world.assets.free_mesh(m);
    }
    if !computing || resized {
        vertices.resize(room * 4, Vertex { position: spot, ..Default::default() });
    }
    let mesh = match mesh_id.filter(|_| !resized) {
        Some(m) => {
            if !computing {
                world.assets.update_mesh_vertices(m, vertices);
            }
            m
        }
        None => {
            let indices = (0..room as u32).flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i)).collect();
            world.assets.add_mesh(MeshData::new(vertices, indices))
        }
    };
    let id = object.unwrap_or_else(|| {
        let mut o = Object::empty();
        o.name = "(particles)".into();
        o.transient = true;
        world.scene.add(o)
    });
    // An emitter without a texture gets the generated soft disc: a hard square reads as a broken sprite.
    let texture = match texture {
        Some(texture) => Some(texture),
        None => Some(match world.particles.sprite {
            Some(sprite) => sprite,
            None => {
                let sprite = world.assets.add_texture(default_sprite());
                world.particles.sprite = Some(sprite);
                sprite
            }
        }),
    };
    let stale = object.is_none()
        || resized
        || world.scene[id].mesh != Some(mesh)
        || world.scene[id].material.texture != texture
        || world.scene[id].material.blend != blend
        || world.scene[id].material.shader != shader;
    if stale {
        world.set_mesh(id, mesh);
        let mut m = Material::color(Color::WHITE);
        m.unlit = !lit;
        m.double_sided = true;
        m.cast_shadow = false;
        m.blend = blend;
        m.texture = texture;
        m.shader = shader;
        world.scene[id].material = m;
    }
    if let Some(e) = world.particles.emitters.get_mut(&owner) {
        e.drawn = Some((id, mesh));
        if let Some(frame) = &e.compute {
            frame.present(&mut world.scene[id], shown);
            return;
        }
        if let Some(batch) = &mut e.batch {
            batch.uploaded = true;
            batch.present(&mut world.scene[id], shown);
            return;
        }
    }
    let mut bounds = crate::mesh::Aabb::EMPTY;
    for v in world.assets.mesh(mesh).into_iter().flat_map(|m| &m.vertices[..quads * 4]) {
        bounds.min = bounds.min.min(v.position.into());
        bounds.max = bounds.max.max(v.position.into());
    }
    let o = &mut world.scene[id];
    o.local_bounds = bounds;
    o.visible = shown;
}

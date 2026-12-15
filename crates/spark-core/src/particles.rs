//! Particle emitters: smoke, sparks, rain. An emitter is the `particles` component of an object: it is written in a
//! scene file (or made by `obj:particles({ ... })`), saved with the scene, edited through the registry and the command
//! layer, and simulated on the CPU by default. [`burst_gpu`] opts into a vertex-simulated
//! ballistic burst. [`set_compute`] selects persistent compute simulation, including continuous
//! emission and overlapping bursts. All three paths draw one mesh of camera-facing quads.

mod ballistic;
mod compute;
pub use compute::{ComputeFrame, ComputeParticle, set_compute};

use std::collections::{BTreeMap, BTreeSet};

use glam::{Quat, Vec2, Vec3};
use spark_reflect::{Reflect, ReflectEnum, ReflectError, TypeInfo, Value};

use crate::assets::{ImageData, MeshId, TextureId};
use crate::color::Color;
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
#[derive(Clone, Copy, Debug, PartialEq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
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
        SpecMeta::from(*self).to_value()
    }
    fn from_value(v: &Value) -> Result<Self, ReflectError> {
        Ok(SpecMeta::from_value(v)?.into())
    }
    fn get(&self, path: &str) -> Result<Value, ReflectError> {
        SpecMeta::from(*self).get(path)
    }
    fn set(&mut self, path: &str, v: Value) -> Result<(), ReflectError> {
        let mut m = SpecMeta::from(*self);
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

    fn birth(&mut self, place: &glam::Affine3A, at: Vec3) {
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
            (offset, dir * speed)
        } else {
            let turn = place.matrix3;
            (at + Vec3::from(turn * glam::Vec3A::from(offset)), Vec3::from(turn * glam::Vec3A::from(dir)).normalize_or(Vec3::Y) * speed)
        };
        let life = self.between(self.spec.life).max(0.01);
        let spin = self.between(self.spec.spin);
        let angle = if spin == 0.0 { 0.0 } else { self.between([0.0, std::f32::consts::TAU]) };
        self.alive.push(Particle { pos, vel, age: 0.0, life, angle, spin });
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
}

impl Particles {
    pub(crate) fn remove_object(&mut self, id: ObjectId, pose: glam::Mat4) {
        if let Some(e) = self.emitters.get_mut(&id) {
            if e.count() == 0 && e.drawn.is_none() {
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

    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }
}

/// Gives an object an emitter (replacing the one it has, whose particles vanish). The spec is stored in the object's
/// `particles` component, so the emitter is saved with the scene and edited like any other component.
pub fn attach(world: &mut World, owner: ObjectId, spec: ParticleSpec) {
    let Some(o) = world.scene.get_mut(owner) else { return };
    o.emitter = Some(spec);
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
    let wanted: Vec<(ObjectId, ParticleSpec)> = world.scene.runtime_objects().filter_map(|(id, o)| o.emitter.map(|s| (id, s))).collect();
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
        e.birth(&place, place.translation.into());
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
    if e.request_compute || !empty || e.alive.is_empty() || world.scene[owner].emitter != Some(e.spec) || !ballistic::Batch::supported(e) {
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
        if e.request_compute && matches!(e.spec.blend, BlendMode::Additive | BlendMode::Alpha) {
            e.resume_cpu();
            e.compute.get_or_insert_default().begin(e.spec, &place, dt, &mut e.alive);
        } else {
            e.restore_particles();
        }
        if e.compute.is_none() && !e.advance_batch(dt) {
            let (gravity, keep) = (e.spec.gravity, (-e.spec.drag * dt).exp());
            for p in &mut e.alive {
                p.age += dt;
                p.vel = (p.vel + gravity * dt) * keep;
                p.pos += p.vel * dt;
                p.angle += p.spin * dt;
            }
            e.alive.retain(|p| p.age < p.life);
        }
        let here: Vec3 = place.translation.into();
        let (requests, span) = e.clock.advance(dt, e.spec.rate, e.spec.duration, &mut e.emitting, shown);
        if requests != 0 {
            let from = e.last.map_or(here, |pose| pose.translation.into());
            // Capacity drops the tail, not the spacing. A finite trail stops where its clock ended.
            let n = requests.min(MAX_PARTICLES);
            for i in 0..n.min(e.available()) {
                let fraction = (i + 1) as f32 / n as f32;
                e.birth(&place, from.lerp(here, fraction * span));
            }
        }
        if exists {
            e.last = Some(place);
        }
        if let Some(frame) = &mut e.compute {
            frame.finish(&mut e.alive);
        }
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
        let half = (spec.size[0] + (spec.size[1] - spec.size[0]) * k).max(0.0) * 0.5;
        let c = spec.color[0].lerp(spec.color[1], k);
        let rgb = c.to_linear();
        let alpha = (c.a.clamp(0.0, 1.0) * 255.0).round() * 2.0;
        let (sin, cos) = p.angle.sin_cos();
        let (x, y) = ((cam_right * cos + cam_up * sin) * half, (cam_up * cos - cam_right * sin) * half);
        let center = at(p);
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
    } else if !computing {
        billboards(&e.alive, &e.spec, place, &world.scene.camera, &mut vertices);
    }
    let spot = vertices.last().map_or([0.0; 3], |v| v.position);
    let resized = room != have;
    let spec = e.spec;
    let shader = if let Some(batch) = &e.batch {
        Some(batch.shader)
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
    let texture = match spec.texture {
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
        || world.scene[id].material.blend != spec.blend
        || world.scene[id].material.shader != shader;
    if stale {
        world.set_mesh(id, mesh);
        let mut m = Material::color(Color::WHITE);
        m.unlit = true;
        m.double_sided = true;
        m.cast_shadow = false;
        m.blend = spec.blend;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn world(spec: ParticleSpec) -> (World, ObjectId) {
        let mut w = World::new();
        let id = w.spawn_empty();
        w.scene[id].transform.position = Vec3::new(1.0, 2.0, 3.0);
        attach(&mut w, id, spec);
        (w, id)
    }

    #[test]
    fn the_shader_compiles() {
        crate::shader::ShaderData::compile("particles", SHADER).unwrap();
    }

    #[test]
    fn compute_cohorts_follow_cpu_when_reusing_slots_and_recovering() {
        let spec = ParticleSpec {
            rate: 113.0,
            life: [0.035, 0.26],
            speed: [1.0, 5.0],
            drag: 0.8,
            gravity: Vec3::NEG_Y * 9.81,
            spin: [-2.0, 3.0],
            spread: 2.7,
            shape: EmitShape::Box { size: Vec3::ONE },
            blend: BlendMode::Additive,
            seed: 95,
            max: 37,
            ..Default::default()
        };
        let (mut w, id) = world(spec);
        let (mut cpu, reference) = world(spec);
        let mut saved_mesh = None;
        for i in 0..16 {
            // Transfer a live emitter, then overlap bursts with oldest-slot expiry and rate births.
            if i == 2 || i == 15 {
                assert!(set_compute(&mut w, id, i == 2));
            }
            if [0, 2, 4, 9, 14].contains(&i) {
                assert!(burst(&mut w, id, 23) && burst(&mut cpu, reference, 23));
                assert_eq!(w.particles.get(id).unwrap().count(), cpu.particles.get(reference).unwrap().count());
            }
            for (scene, owner) in [(&mut w.scene, id), (&mut cpu.scene, reference)] {
                scene[owner].transform.position.x = i as f32 * 0.17;
                let spec = scene[owner].emitter.as_mut().unwrap();
                if i == 6 {
                    spec.drag = 0.15;
                    spec.local = true;
                    spec.blend = BlendMode::Alpha;
                }
                if i == 9 {
                    spec.max = 11;
                }
                if i == 13 {
                    spec.max = 37;
                }
            }
            let dt = [0.01, 0.033, 0.084, 0.0, 0.058][i % 5];
            update(&mut w, dt);
            update(&mut cpu, dt);
            let mut active = w.particles.get(id).unwrap().clone();
            let mut check = cpu.particles.get(reference).unwrap().clone();
            assert_eq!(active.count(), check.count());
            assert_eq!(active.rng, check.rng);
            if (2..15).contains(&i) {
                let (drawn, mesh) = active.drawn.unwrap();
                let version = (mesh, w.assets.mesh_version(mesh));
                assert_eq!(*saved_mesh.get_or_insert(version), version, "no CPU streaming after opt-in");
                let packet = active.compute.as_ref().unwrap();
                assert!(active.alive.is_empty() && packet.slots <= 37);
                assert_eq!(packet.snapshot().count(), check.count());
                let bounds = w.scene[drawn].local_bounds();
                let actual = cpu.scene[check.drawn.unwrap().0].local_bounds();
                assert!(bounds.min.cmple(actual.min).all() && bounds.max.cmpge(actual.max).all());
                if i >= 6 {
                    let vertices = packet.cpu_vertices(&w.scene.camera, 37);
                    let mesh = cpu.assets.mesh(check.drawn.unwrap().1).unwrap();
                    for (a, b) in vertices.iter().zip(&mesh.vertices).take(4 * check.count()) {
                        assert!(Vec3::from(a.position).distance(b.position.into()) < 2e-5);
                    }
                }
            }
            active.restore_particles();
            for e in [&mut active, &mut check] {
                e.alive.sort_by(|a, b| a.life.total_cmp(&b.life));
            }
            for (a, b) in active.alive.iter().zip(&check.alive) {
                assert_eq!((a.age, a.life), (b.age, b.life));
                assert!(a.pos.distance(b.pos) < 2e-5 && a.vel.distance(b.vel) < 2e-5 && (a.angle - b.angle).abs() < 2e-5);
            }
        }
        assert!(set_compute(&mut w, id, true));
        update(&mut w, 0.0);
        w.destroy_object(id);
        assert!(!set_compute(&mut w, id, false));
        update(&mut w, 0.01);
        assert_eq!(w.particles.compute_draws().count(), 1);
        update(&mut w, 0.3);
        assert!(w.particles.is_empty());
    }

    #[test]
    fn a_sparse_tail_rebases_live_slots_and_new_births_without_restarting() {
        let spec = ParticleSpec {
            max: 20_000,
            rate: 0.0,
            life: [0.25; 2],
            drag: 0.8,
            gravity: Vec3::NEG_Y * 2.0,
            spin: [-2.0, 3.0],
            seed: 891,
            ..Default::default()
        };
        let (mut w, id) = world(spec);
        let (mut cpu, reference) = world(spec);
        assert!(set_compute(&mut w, id, true));
        for (game, owner) in [(&mut w, id), (&mut cpu, reference)] {
            assert!(burst(game, owner, 19_996));
            game.scene[owner].emitter.as_mut().unwrap().life = [5.0; 2];
            update(game, 0.0);
            let peak = game.assets.mesh_bytes();
            assert_eq!(peak, 20_000 * (4 * size_of::<Vertex>() + 6 * size_of::<u32>()) as u64);
            // These survivors occupy the very last slots. Repeated views and a
            // brief lull should keep the mesh, not reallocate it every burst.
            assert!(burst(game, owner, 3));
            for dt in [0.25, 0.5, 0.0, 0.0] {
                update(game, dt);
                assert_eq!(game.assets.mesh_bytes(), peak);
            }
            // One burst before the tick, one rate birth after it, both during compaction.
            assert!(burst(game, owner, 1));
            game.scene[owner].emitter.as_mut().unwrap().rate = 2.0;
            update(game, 0.5);
            assert_eq!(game.particles.get(owner).unwrap().count(), 5);
            assert_eq!(game.assets.mesh_bytes(), peak / 20_000 * 32);
        }
        let (_, packet) = w.particles.compute_draws().next().unwrap();
        assert_eq!((packet.previous, packet.slots), (0, 5));
        let snapshot: Vec<_> = packet.snapshot().collect();
        assert_eq!(bytemuck::cast_slice::<_, u8>(&packet.births), bytemuck::cast_slice::<_, u8>(&snapshot));
        let fallback = packet.cpu_vertices(&w.scene.camera, 32);
        let mesh = cpu.assets.mesh(cpu.particles.get(reference).unwrap().drawn.unwrap().1).unwrap();
        for (gpu, cpu) in fallback.iter().zip(&mesh.vertices).take(20) {
            assert!(Vec3::from(gpu.position).distance(cpu.position.into()) < 2e-5);
        }
        assert!(set_compute(&mut w, id, false));
        update(&mut w, 0.5);
        update(&mut cpu, 0.5);
        let a = w.particles.get(id).unwrap();
        let b = cpu.particles.get(reference).unwrap();
        assert_eq!((a.rng, a.count()), (b.rng, 6));
        for (p, q) in a.alive.iter().zip(&b.alive) {
            assert_eq!(p.age, q.age);
            assert!(p.pos.distance(q.pos) < 2e-5 && p.vel.distance(q.vel) < 2e-5);
        }
    }

    #[test]
    fn an_idle_emitter_releases_peak_storage_but_can_burst_again() {
        let (mut w, id) = world(ParticleSpec { rate: 0.0, life: [0.25; 2], ..Default::default() });
        assert!(set_compute(&mut w, id, true));
        for _ in 0..2 {
            assert!(burst(&mut w, id, 1000));
            update(&mut w, 0.0);
            assert_eq!(w.particles.get(id).unwrap().count(), 1000);
            update(&mut w, 0.25);
            update(&mut w, 1.0);
            assert!(w.particles.get(id).unwrap().compute());
            assert_eq!(w.assets.mesh_bytes(), 0);
            assert_eq!(w.scene.iter().count(), 1);
        }
    }

    #[test]
    fn gpu_burst_keeps_one_mesh_and_hands_off_without_reseeding() {
        let spec = ParticleSpec {
            rate: 0.0,
            life: [1.0; 2],
            speed: [1.0, 6.0],
            gravity: Vec3::NEG_Y * 9.0,
            spin: [-2.0, 3.0],
            spread: 2.7,
            blend: BlendMode::Additive,
            seed: 73,
            max: 8192,
            ..Default::default()
        };
        let (mut w, id) = world(spec);
        let (mut cpu, reference) = world(spec);
        assert_eq!(burst_gpu(&mut w, id, 4096), Some(true));
        assert!(burst(&mut cpu, reference, 4096));
        update(&mut w, 0.0);
        let (drawn, mesh) = w.particles.get(id).unwrap().drawn.unwrap();
        let version = w.assets.mesh_version(mesh);
        for dt in [0.1, 0.0, 0.017, 0.21] {
            update(&mut w, dt);
            update(&mut cpu, dt);
            assert_eq!(w.assets.mesh_version(mesh), version, "no vertex stream on the next frame");
            let bounds = w.scene[drawn].local_bounds();
            let (cpu_drawn, _) = cpu.particles.get(reference).unwrap().drawn.unwrap();
            let actual = cpu.scene[cpu_drawn].local_bounds();
            assert!(bounds.min.cmple(actual.min).all() && bounds.max.cmpge(actual.max).all());
        }
        // A second overlapping burst needs the CPU path, including the original RNG's next draws.
        assert_eq!(burst_gpu(&mut w, id, 1), Some(false));
        assert!(burst(&mut cpu, reference, 1));
        let e = w.particles.get(id).unwrap();
        assert_eq!(e.count(), 4097);
        for (a, b) in e.alive.iter().zip(&cpu.particles.get(reference).unwrap().alive) {
            assert!(a.pos.distance(b.pos) < 1e-5 && a.vel.distance(b.vel) < 1e-5 && (a.angle - b.angle).abs() < 1e-5);
        }
        update(&mut w, 1.1);
        assert_eq!(w.particles.get(id).unwrap().count(), 0);
        assert_eq!(burst_gpu(&mut w, id, 9000), Some(true));
        assert_eq!(w.particles.get(id).unwrap().count(), 8192);
        w.destroy_object(id);
        update(&mut w, 0.25);
        assert!(w.scene[drawn].visible);
        update(&mut w, 1.0);
        assert!(w.particles.get(id).is_none() && !w.scene.contains(drawn));
    }

    #[test]
    fn particles_are_born_move_and_die() {
        let (mut w, id) = world(ParticleSpec { rate: 100.0, life: [0.5, 0.5], speed: [2.0, 2.0], spread: 0.0, ..Default::default() });
        for _ in 0..60 {
            update(&mut w, 1.0 / 60.0);
        }
        let e = w.particles.get(id).unwrap();
        assert!((45..=55).contains(&e.count()), "100/s that live 0.5 s: {}", e.count());
        let (obj, mesh) = e.drawn.unwrap();
        assert!(w.scene[obj].visible && w.scene[obj].local_bounds.max.y > 2.8);
        assert!(w.assets.mesh(mesh).unwrap().vertices.len() >= e.count() * 4);
        w.particles.get_mut(id).unwrap().emitting = false;
        for _ in 0..40 {
            update(&mut w, 1.0 / 60.0);
        }
        assert_eq!(w.particles.get(id).unwrap().count(), 0);
        assert!(!w.scene[obj].visible);
        // A burst, then the object goes: the particles finish, then everything is gone.
        assert!(burst(&mut w, id, 10));
        w.destroy_object(id);
        update(&mut w, 0.1);
        assert_eq!(w.particles.get(id).unwrap().count(), 10);
        update(&mut w, 1.0);
        assert!(w.particles.is_empty() && !w.scene.contains(obj));
    }

    #[test]
    fn a_local_burst_outlives_its_owner_but_cannot_be_restarted() {
        for already_drawn in [false, true] {
            let spec = ParticleSpec { local: true, rate: 0.0, spread: 0.0, ..Default::default() };
            let (mut w, id) = world(spec);
            let anchor = w.spawn_empty();
            w.scene[anchor].transform.position = Vec3::Z * 9.0;
            let parent = w.spawn_empty();
            w.scene.set_parent(parent, Some(anchor)).unwrap();
            w.scene[parent].transform.scale = Vec3::new(1.0, 2.0, 1.0);
            w.scene.set_parent(id, Some(parent)).unwrap();
            assert!(burst(&mut w, id, 1));
            if already_drawn {
                w.scene[parent].transform.position = Vec3::X * 10.0;
                update(&mut w, 0.0);
            }
            // The final pose can differ from both the burst and the previous render, including a
            // parent outside the subtree that is about to disappear.
            w.scene[parent].transform.position.y = 5.0;
            let expected = w.scene.world_matrix(id).transform_point3(Vec3::Y * 0.25);
            assert!(w.destroy_object(parent));
            let next = w.spawn_empty();
            assert_eq!(next.index(), id.index());
            assert_ne!(next, id);
            attach(&mut w, next, spec);
            assert!(!burst(&mut w, id, 1));
            assert!(burst(&mut w, next, 1));
            update(&mut w, 0.25);
            let (drawn, _) = w.particles.get(id).unwrap().drawn.unwrap();
            assert!(w.scene[drawn].local_bounds.center().distance(expected) < 1e-5);
            update(&mut w, 1.0);
            assert!(w.particles.get(id).is_none() && !w.scene.contains(drawn));
            assert!(w.particles.get(next).is_some());
        }
    }

    #[test]
    fn saturated_rate_keeps_fraction_and_trail_positions_on_cpu_and_compute() {
        let rate = (MAX_PARTICLES as f32 + 1.5) * 4.0;
        for compute in [false, true] {
            let (mut w, id) = world(ParticleSpec { rate, life: [0.125; 2], max: 3, seed: 59, ..Default::default() });
            assert!(set_compute(&mut w, id, compute));
            w.scene[id].transform.position = Vec3::ZERO;
            update(&mut w, 0.0);
            w.scene[id].transform.position.x = MAX_PARTICLES as f32;
            update(&mut w, 0.25);

            let mut first = w.particles.get(id).unwrap().clone();
            first.restore_particles();
            assert_eq!(first.count(), 3);
            // Keep the first three scheduled samples, not three evenly spaced over the whole path.
            for (i, p) in first.alive.iter().enumerate() {
                assert!((p.pos.x - (i + 1) as f32).abs() < 1e-5);
            }
            assert!(burst(&mut w, id, usize::MAX));
            w.scene[id].emitter.as_mut().unwrap().rate = 0.0;
            update(&mut w, 0.25);
            let stopped = w.particles.get(id).unwrap();
            assert_eq!((stopped.count(), stopped.rng), (0, first.rng));
            w.scene[id].emitter.as_mut().unwrap().rate = 2.0;
            update(&mut w, 0.25);
            assert_eq!(w.particles.get(id).unwrap().count(), 1);
        }
    }

    #[test]
    fn finite_trail_ends_halfway_through_the_last_tick() {
        for compute in [false, true] {
            let spec = ParticleSpec { rate: 120.0, duration: Some(0.025), speed: [0.0; 2], ..Default::default() };
            let (mut w, id) = world(spec);
            assert!(set_compute(&mut w, id, compute));
            w.scene[id].transform.position = Vec3::ZERO;
            update(&mut w, 0.0);
            for x in [2.0, 4.0, 6.0] {
                w.scene[id].transform.position.x = x;
                update(&mut w, 1.0 / 60.0);
            }
            let mut emitter = w.particles.get(id).unwrap().clone();
            emitter.restore_particles();
            assert!(!emitter.emitting);
            assert_eq!(emitter.count(), 3);
            for (p, x) in emitter.alive.iter().zip([1.0, 2.0, 3.0]) {
                assert!((p.pos.x - x).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn finite_emission_does_not_repay_hidden_or_rejected_requests() {
        let spec = ParticleSpec { rate: 1002.0, duration: Some(0.625), max: 1, life: [0.2; 2], ..Default::default() };
        let (mut w, id) = world(spec);
        update(&mut w, 0.25);
        assert_eq!(w.particles.get(id).unwrap().count(), 1);
        w.scene[id].visible = false;
        update(&mut w, 0.25);
        assert_eq!(w.particles.get(id).unwrap().count(), 0);

        w.scene[id].visible = true;
        let spec = w.scene[id].emitter.as_mut().unwrap();
        spec.max = 32;
        spec.rate = 4.0;
        update(&mut w, 0.25);
        // Just the first tick's half plus 4/s for the last eighth; neither the
        // rejected whole requests nor the hidden interval can refill the jet.
        let e = w.particles.get(id).unwrap();
        assert_eq!(e.count(), 1);
        assert!(!e.emitting);
    }

    #[test]
    fn limits_durations_and_same_numbers_every_run() {
        let run = || {
            let spec = ParticleSpec { rate: 1000.0, max: 50, duration: Some(0.5), life: [5.0, 9.0], spread: 3.0, ..Default::default() };
            let (mut w, id) = world(spec);
            for _ in 0..60 {
                update(&mut w, 1.0 / 60.0);
            }
            let e = w.particles.get(id).unwrap();
            assert!(e.count() == 50 && !e.emitting);
            e.alive.iter().map(|p| p.pos).collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn the_emitter_is_a_component_of_its_object_not_a_node() {
        let (mut w, _id) = world(ParticleSpec { rate: 5.0, seed: 3, ..Default::default() });
        for _ in 0..10 {
            update(&mut w, 0.1);
        }
        // The object, plus the transient object that draws the particles.
        assert_eq!(w.scene.iter().count(), 2);
        let doc = crate::doc::capture(&mut w);
        assert_eq!(doc.nodes.len(), 1, "the emitter is saved with its object, the drawn particles are not nodes");
        let saved = doc.nodes[0].component("particles").expect("a `particles` component in the document");
        assert_eq!(ParticleSpec::from_value(saved).unwrap().seed, 3);
        // A load gives the object its emitter back, and the simulation starts from the saved seed.
        let mut back = World::new();
        crate::doc::instantiate(&doc, &mut back).unwrap();
        let loaded = back.find_node(&doc.nodes[0].id).unwrap();
        assert_eq!(back.scene[loaded].emitter.map(|s| s.seed), Some(3));
        update(&mut back, 1.0 / 60.0);
        assert!(back.particles.get(loaded).is_some(), "the emitter of a loaded scene runs without a script");
    }

    #[test]
    fn the_seed_makes_the_simulation_reproducible() {
        let run = |seed: u32| {
            let spec = ParticleSpec { rate: 400.0, life: [2.0, 3.0], speed: [1.0, 4.0], spread: 1.0, seed, ..Default::default() };
            let (mut w, id) = world(spec);
            for _ in 0..30 {
                update(&mut w, 1.0 / 60.0);
            }
            w.particles.get(id).unwrap().alive.iter().map(|p| (p.pos, p.vel)).collect::<Vec<_>>()
        };
        assert_eq!(run(7), run(7), "the same seed makes the same particles in every run");
        assert_ne!(run(7), run(8), "another seed makes other particles");
    }

    #[test]
    fn the_drawn_particles_are_not_an_object_of_the_game() {
        let (mut w, id) = world(ParticleSpec::default());
        w.scene[id].name = "fx".into();
        for _ in 0..10 {
            update(&mut w, 0.1);
        }
        assert_eq!(w.scene.iter().count(), 2);
        assert_eq!(w.scene.objects().map(|(o, _)| o).collect::<Vec<_>>(), [id]);
        assert_eq!(w.scene.find("(particles)"), None);
        assert!(!w.scene.dump_json().contains("(particles)"));
        // A ray through the particle quads hits nothing: the emitter itself has no mesh.
        let (drawn, _) = w.particles.get(id).unwrap().drawn.unwrap();
        let c = w.scene[drawn].local_bounds.center();
        assert!(w.pick(c + Vec3::Z * 10.0, -Vec3::Z, 100.0, None).is_none());
    }

    #[test]
    fn particle_buffers_follow_live_demand_and_rewinds() {
        let (mut w, id) = world(ParticleSpec { rate: 0.0, max: MAX_PARTICLES as u32, ..Default::default() });
        let saved = w.snapshot();
        let quad = (4 * size_of::<Vertex>() + 6 * size_of::<u32>()) as u64;
        // Rewind a scene through a sparse stream, a large burst and a switch to CPU.
        // The script chooses the simulation again; the runtime itself is not serialized.
        for _ in 0..3 {
            assert!(set_compute(&mut w, id, true));
            assert!(burst(&mut w, id, 1));
            update(&mut w, 0.01);
            let sparse = w.assets.mesh_bytes();
            assert!(burst(&mut w, id, 4095));
            update(&mut w, 0.01);
            assert!(set_compute(&mut w, id, false));
            update(&mut w, 0.01);
            assert_eq!(w.particles.get(id).unwrap().count(), 4096);
            let peak = w.assets.mesh_bytes();
            w.restore(&saved).unwrap();
            assert!((quad..=32 * quad).contains(&sparse), "a single sprite reserved {sparse} bytes");
            assert_eq!(peak, 4096 * quad);
            assert_eq!(w.assets.mesh_bytes(), 0, "rewind must not strand the old particle mesh");
            assert_eq!((w.assets.texture_count(), w.assets.shader_count()), (1, 1));
        }

        // A receiving scene can also refer to the outgoing mesh by numeric id.
        assert!(burst(&mut w, id, 1));
        update(&mut w, 0.01);
        let mesh = w.particles.get(id).unwrap().drawn.unwrap().1;
        let uid = w.assets.mesh_uid(mesh);
        let mut incoming = World::new();
        let other = incoming.spawn_empty();
        incoming.scene[other].lod.push((10.0, mesh));
        w.restore(&incoming.snapshot()).unwrap();
        assert_eq!(w.assets.mesh_uid(mesh), uid, "a restored LOD still uses this slot");
    }

    #[test]
    fn meshes_are_used_again() {
        let mut w = World::new();
        for _ in 0..20 {
            let id = w.spawn_empty();
            attach(&mut w, id, ParticleSpec { rate: 0.0, ..Default::default() });
            burst(&mut w, id, 10);
            update(&mut w, 0.01);
            burst(&mut w, id, 300);
            update(&mut w, 0.01);
            assert!(remove(&mut w, id));
        }
        assert!(w.assets.mesh_count() <= 3, "{} meshes", w.assets.mesh_count());
        assert_eq!(w.assets.mesh_bytes(), 0, "return unused storage as well as mesh slots");
    }
}

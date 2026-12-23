//! 2D particle emitters: sparks, dust, torch flames. An emitter lives in canvas coordinates (virtual pixels, Y down)
//! and is simulated on the CPU with a seeded random number generator, so the same scene makes the same particles in
//! every run. With `gpu` the graphics card works out where each particle is, so an emitter can hold a million of them:
//! the engine only keeps track of which ones were born when. Emitters are created by `particles2d.emit` and drawn over the 2D canvas after the game's `render()`.

use std::collections::BTreeMap;

use glam::Vec2;

use crate::assets::TextureId;
use crate::canvas::{Align, Layer, ParticleRun};
use crate::color::Color;
use crate::particles::RateClock;
use crate::world::World;

/// Most particles one emitter keeps alive.
pub const MAX_PARTICLES_2D: usize = 4000;
/// Most particles of an emitter the graphics card simulates.
pub const MAX_GPU_PARTICLES_2D: usize = 1_000_000;
/// Shortest particle life, so a zero-life spec cannot divide by zero while fading.
const MIN_PARTICLE_LIFE: f32 = 0.01;

/// One 2D particle: a small square that fades and grows over its life.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Particle2d {
    pos: Vec2,
    vel: Vec2,
    age: f32,
    life: f32,
}

/// How an emitter makes particles. Distances are virtual pixels, times seconds, angles radians (Y points down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleSpec2d {
    /// Emitter position in canvas coordinates.
    pub position: Vec2,
    /// Particles per second.
    pub rate: f32,
    /// Seconds a particle lives: `[min, max]`.
    pub life: [f32; 2],
    /// Speed at birth along `direction`, in pixels per second: `[min, max]`.
    pub speed: [f32; 2],
    /// Direction particles are born along (default up, `(0, -1)`).
    pub direction: Vec2,
    /// Half angle of the cone around `direction`, in radians (`pi` = everywhere).
    pub spread: f32,
    /// Radius around the emitter where particles are born (0 = all at the center).
    pub radius: f32,
    /// Added to the velocity every second (pixels/s²).
    pub gravity: Vec2,
    /// Share of the velocity lost per second.
    pub drag: f32,
    /// Size at birth and at death, in pixels: `[birth, death]`.
    pub size: [f32; 2],
    /// Color at birth and at death.
    pub color: [Color; 2],
    /// The graphics card moves the particles (see [`MAX_GPU_PARTICLES_2D`]). What follows works only there.
    pub gpu: bool,
    /// Picture of a particle; absent = a plain square.
    pub texture: Option<TextureId>,
    /// Adds the color to what is behind instead of covering it.
    pub additive: bool,
    /// Angle at birth in radians, `[min, max]`, and how fast it turns.
    pub angle: [f32; 2],
    pub spin: [f32; 2],
    /// Most particles alive (at most [`MAX_PARTICLES_2D`], or [`MAX_GPU_PARTICLES_2D`]).
    pub max: u32,
    /// Seconds the emitter works; absent = until stopped.
    pub duration: Option<f32>,
    /// Seed of the random numbers: the same seed makes the same particles in every run.
    pub seed: u32,
    /// Canvas layer to draw on; `None` = `Scene` when that layer already has vertices, else `Ui`.
    pub layer: Option<Layer>,
}

impl Default for ParticleSpec2d {
    fn default() -> Self {
        Self {
            position: Vec2::ZERO,
            rate: 20.0,
            life: [1.0, 1.0],
            speed: [40.0, 40.0],
            direction: Vec2::new(0.0, -1.0),
            spread: 0.4,
            radius: 0.0,
            gravity: Vec2::ZERO,
            drag: 0.0,
            size: [4.0, 0.0],
            color: [Color::WHITE, Color::rgba(1.0, 1.0, 1.0, 0.0)],
            gpu: false,
            texture: None,
            additive: false,
            angle: [0.0; 2],
            spin: [0.0; 2],
            max: 500,
            duration: None,
            seed: 0,
            layer: None,
        }
    }
}

/// One running 2D emitter.
#[derive(Clone, Debug)]
pub struct Emitter2d {
    /// The spec being simulated; scripts can change it (the position follows `move`).
    pub spec: ParticleSpec2d,
    /// False after `stop()` or the end of `duration`; live particles still finish.
    pub emitting: bool,
    alive: Vec<Particle2d>,
    /// Particles on the graphics card, oldest first, and how many were born so far.
    runs: Vec<ParticleRun>,
    born: u32,
    /// Where the emitter was a frame ago.
    last: Vec2,
    clock: RateClock,
    rng: u64,
}

impl Emitter2d {
    /// Particles alive. On the graphics card those that ended before the longest life still count.
    pub fn count(&self) -> usize {
        self.alive.len() + self.runs.iter().map(|r| r.count as usize).sum::<usize>()
    }

    /// `count` particles on the graphics card: the first is `age` seconds old, each next one `step` younger.
    fn add_run(&mut self, count: usize, age: f32, step: f32, way: Vec2) {
        if count == 0 {
            return;
        }
        let (s, count) = (&self.spec, count as u32);
        let start = s.position - way * (count - 1) as f32;
        let run = ParticleRun {
            place: [start.x, start.y, way.x, way.y],
            time: [age, step, s.life[0].max(MIN_PARTICLE_LIFE), s.life[1].max(MIN_PARTICLE_LIFE)],
            speed: [s.speed[0], s.speed[1], s.direction.normalize_or(Vec2::new(0.0, -1.0)).to_angle(), s.spread],
            force: [s.gravity.x, s.gravity.y, s.drag, s.radius],
            size: [s.size[0], s.size[1], s.angle[0], s.angle[1]],
            color: s.color.map(|c| [c.r, c.g, c.b, c.a]),
            spin: s.spin,
            seed: s.seed,
            first: self.born,
            count,
            ..Default::default()
        };
        self.born = self.born.wrapping_add(count);
        // A steady stream is one run however long it lasts.
        if let Some(r) = self.runs.last_mut() {
            let on_time = (r.time[0] - r.time[1] * r.count as f32 - age).abs() < step * 0.05;
            let same = ParticleRun { time: [r.time[0], step, run.time[2], run.time[3]], first: r.first, count: r.count, ..run };
            if on_time && step > 0.0 && way == Vec2::ZERO && *r == same {
                r.count += count;
                return;
            }
        }
        self.runs.push(run);
    }

    fn update_gpu(&mut self, dt: f32) {
        for r in &mut self.runs {
            r.time[0] += dt;
            let over = r.time[0] - r.time[2].max(r.time[3]);
            if over < 0.0 {
                continue;
            }
            // The oldest go first: the run now starts with the first that can still be alive.
            let gone = if r.time[1] > 0.0 { (((over / r.time[1]) as u32).saturating_add(1)).min(r.count) } else { r.count };
            r.time[0] -= r.time[1] * gone as f32;
            r.place[0] += r.place[2] * gone as f32;
            r.place[1] += r.place[3] * gone as f32;
            r.first = r.first.wrapping_add(gone);
            r.count -= gone;
        }
        self.runs.retain(|r| r.count > 0);
        let (rate, moved) = (self.spec.rate, self.spec.position - self.last);
        let (n, _) = self.clock.advance(dt, rate, self.spec.duration, &mut self.emitting, true);
        let n = n.min(self.available());
        if n > 0 && rate > 0.0 {
            let step = 1.0 / rate;
            let age = (self.clock.due() + (n - 1) as f32) * step;
            self.add_run(n, age.min(dt), step.min(dt / n as f32), moved / n as f32);
        }
        self.last = self.spec.position;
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

    fn available(&self) -> usize {
        let most = if self.spec.gpu { MAX_GPU_PARTICLES_2D } else { MAX_PARTICLES_2D };
        (self.spec.max as usize).min(most).saturating_sub(self.count())
    }

    fn birth(&mut self) {
        debug_assert!(self.available() > 0);
        let place = self.spec.position;
        let offset = if self.spec.radius > 0.0 {
            let angle = self.between([0.0, std::f32::consts::TAU]);
            let distance = self.spec.radius * self.random().sqrt();
            Vec2::from_angle(angle) * distance
        } else {
            Vec2::ZERO
        };
        let axis = self.spec.direction.normalize_or(Vec2::new(0.0, -1.0));
        let base = axis.to_angle();
        let angle = base + self.between([-self.spec.spread, self.spec.spread]);
        let speed = self.between(self.spec.speed);
        let life = self.between(self.spec.life).max(MIN_PARTICLE_LIFE);
        self.alive.push(Particle2d { pos: place + offset, vel: Vec2::from_angle(angle) * speed, age: 0.0, life });
    }
}

/// All 2D emitters of a world.
#[derive(Debug, Default)]
pub struct Particles2d {
    emitters: BTreeMap<u64, Emitter2d>,
    next: u64,
}

impl Particles2d {
    pub fn get(&self, id: u64) -> Option<&Emitter2d> {
        self.emitters.get(&id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Emitter2d> {
        self.emitters.get_mut(&id)
    }

    pub fn len(&self) -> usize {
        self.emitters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }

    /// Creates an emitter and returns its handle.
    pub fn emit(&mut self, spec: ParticleSpec2d) -> u64 {
        let id = self.next;
        self.next += 1;
        let rng = seed_rng(spec.seed);
        let last = spec.position;
        let (alive, runs, clock) = Default::default();
        self.emitters.insert(id, Emitter2d { spec, emitting: true, alive, runs, born: 0, last, clock, rng });
        id
    }

    /// Removes an emitter and its particles; false when the handle is not live.
    pub fn remove(&mut self, id: u64) -> bool {
        self.emitters.remove(&id).is_some()
    }

    /// `count` particles at once; false when the handle is not live.
    pub fn burst(&mut self, id: u64, count: usize) -> bool {
        let Some(e) = self.emitters.get_mut(&id) else { return false };
        let count = count.min(e.available());
        if e.spec.gpu {
            e.add_run(count, 0.0, 0.0, Vec2::ZERO);
            return true;
        }
        for _ in 0..count {
            e.birth();
        }
        true
    }

    pub fn clear(&mut self) {
        self.emitters.clear();
    }
}

/// The random numbers of an emitter from its seed (splitmix64, then never 0 for the xorshift).
fn seed_rng(seed: u32) -> u64 {
    let mut x = u64::from(seed) ^ 0x2545_F491_4F6C_DD1D;
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x | 1
}

/// Moves particles and makes new ones. Runs once per frame in the `particles` phase.
pub fn update(world: &mut World, dt: f32) {
    let ids: Vec<u64> = world.particles2d.emitters.keys().copied().collect();
    for id in ids {
        let Some(e) = world.particles2d.emitters.get_mut(&id) else { continue };
        if e.spec.gpu {
            e.update_gpu(dt);
            continue;
        }
        let keep = (-e.spec.drag * dt).exp();
        for p in &mut e.alive {
            p.age += dt;
            p.vel = (p.vel + e.spec.gravity * dt) * keep;
            p.pos += p.vel * dt;
        }
        e.alive.retain(|p| p.age < p.life);
        let (n, _) = e.clock.advance(dt, e.spec.rate, e.spec.duration, &mut e.emitting, true);
        for _ in 0..n.min(e.available()) {
            e.birth();
        }
    }
    world.particles2d.emitters.retain(|_, e| e.emitting || !e.alive.is_empty() || !e.runs.is_empty());
}

/// Draws every emitter over the canvas of this frame. Runs after the game's `render()`.
pub fn draw(world: &mut World) {
    if world.particles2d.is_empty() {
        return;
    }
    let fallback = if world.canvas.layer_data(Layer::Scene).is_empty() { Layer::Ui } else { Layer::Scene };
    // Particles are in canvas pixels, so a camera / transform that `render()` left active must not move them.
    let (saved, saved_layer) = (world.canvas.transform(), world.canvas.layer());
    world.canvas.set_transform(glam::Affine2::IDENTITY);
    let ids: Vec<u64> = world.particles2d.emitters.keys().copied().collect();
    for id in ids {
        let Some(e) = world.particles2d.emitters.get(&id) else { continue };
        let layer = e.spec.layer.unwrap_or(fallback);
        let (color, size) = (e.spec.color, e.spec.size);
        world.canvas.set_layer(layer);
        world.canvas.particles(e.spec.texture, e.spec.additive, e.runs.iter().copied());
        for p in &e.alive {
            let k = (p.age / p.life).clamp(0.0, 1.0);
            let c = color[0].lerp(color[1], k);
            let side = (size[0] + (size[1] - size[0]) * k).max(0.0);
            if side <= 0.0 || c.a <= 0.0 {
                continue;
            }
            world.canvas.rect(p.pos, Vec2::splat(side), c, Align::CENTER);
        }
    }
    world.canvas.set_transform(saved);
    world.canvas.set_layer(saved_layer);
}

/// Forgets every emitter (a reset or hot reload).
pub fn clear(world: &mut World) {
    world.particles2d.clear();
}

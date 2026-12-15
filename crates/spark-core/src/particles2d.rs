//! 2D particle emitters: sparks, dust, torch flames. An emitter lives in canvas coordinates (virtual pixels, Y down)
//! and is simulated on the CPU with a seeded random number generator, so the same scene makes the same particles in
//! every run. Emitters are created by `particles2d.emit` and drawn over the 2D canvas after the game's `render()`.

use std::collections::BTreeMap;

use glam::Vec2;

use crate::canvas::{Align, Layer};
use crate::color::Color;
use crate::particles::RateClock;
use crate::world::World;

/// Most particles one emitter keeps alive.
pub const MAX_PARTICLES_2D: usize = 4000;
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
    /// Most particles alive (at most [`MAX_PARTICLES_2D`]).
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
    clock: RateClock,
    rng: u64,
}

impl Emitter2d {
    pub fn count(&self) -> usize {
        self.alive.len()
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
        (self.spec.max as usize).min(MAX_PARTICLES_2D).saturating_sub(self.count())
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
        self.emitters.insert(id, Emitter2d { spec, emitting: true, alive: Vec::new(), clock: RateClock::default(), rng });
        id
    }

    /// Removes an emitter and its particles; false when the handle is not live.
    pub fn remove(&mut self, id: u64) -> bool {
        self.emitters.remove(&id).is_some()
    }

    /// `count` particles at once; false when the handle is not live.
    pub fn burst(&mut self, id: u64, count: usize) -> bool {
        let Some(e) = self.emitters.get_mut(&id) else { return false };
        for _ in 0..count.min(e.available()) {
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
    world.particles2d.emitters.retain(|_, e| e.emitting || !e.alive.is_empty());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn world(spec: ParticleSpec2d) -> (World, u64) {
        let mut w = World::new();
        let id = w.particles2d.emit(spec);
        (w, id)
    }

    #[test]
    fn saturated_rate_drops_excess_whole_births_but_not_the_fraction() {
        let rate = (MAX_PARTICLES_2D as f32 + 1.5) * 4.0;
        let (mut w, id) = world(ParticleSpec2d { rate, life: [0.125; 2], max: 3, ..Default::default() });
        update(&mut w, 0.25);
        let full = w.particles2d.get(id).unwrap();
        assert_eq!(full.count(), 3);
        let rng = full.rng;
        assert!(w.particles2d.burst(id, usize::MAX));
        w.particles2d.get_mut(id).unwrap().spec.rate = 0.0;
        update(&mut w, 0.25);
        let stopped = w.particles2d.get(id).unwrap();
        assert_eq!((stopped.count(), stopped.rng), (0, rng));
        w.particles2d.get_mut(id).unwrap().spec.rate = 2.0;
        update(&mut w, 0.25);
        assert_eq!(w.particles2d.get(id).unwrap().count(), 1);
    }

    #[test]
    fn finite_effects_include_subframe_and_exact_deadlines() {
        for (rate, end, expected) in [(1000.0, 0.01, 10), (60.0, 0.5, 30), (60.0, 0.5_f32.next_down(), 29)] {
            let (mut w, id) = world(ParticleSpec2d { rate, duration: Some(end), ..Default::default() });
            for _ in 0..30 {
                update(&mut w, 1.0 / 60.0);
            }
            let emitter = w.particles2d.get(id).unwrap();
            assert_eq!(emitter.count(), expected);
            assert!(!emitter.emitting);
        }
    }

    #[test]
    fn particles_are_born_move_and_die() {
        let spec = ParticleSpec2d { rate: 100.0, life: [0.5, 0.5], speed: [60.0, 60.0], spread: 0.0, ..Default::default() };
        let (mut w, id) = world(spec);
        for _ in 0..60 {
            update(&mut w, 1.0 / 60.0);
        }
        let e = w.particles2d.get(id).unwrap();
        assert!((45..=55).contains(&e.count()), "100/s that live 0.5 s: {}", e.count());
        w.particles2d.get_mut(id).unwrap().emitting = false;
        for _ in 0..40 {
            update(&mut w, 1.0 / 60.0);
        }
        assert!(w.particles2d.get(id).is_none(), "a finished emitter is removed");
        assert!(w.particles2d.is_empty());
    }

    #[test]
    fn the_same_seed_makes_the_same_particles() {
        let run = || {
            let spec = ParticleSpec2d { rate: 400.0, life: [2.0, 3.0], speed: [10.0, 90.0], spread: 1.0, ..Default::default() };
            let (mut w, id) = world(spec);
            for _ in 0..30 {
                update(&mut w, 1.0 / 60.0);
            }
            w.particles2d.get(id).unwrap().alive.iter().map(|p| (p.pos, p.vel)).collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn emitters_draw_into_the_layer_with_the_scene() {
        let (mut w, id) = world(ParticleSpec2d { rate: 10.0, life: [5.0, 5.0], ..Default::default() });
        w.canvas.begin_frame((1280, 720));
        // A scene draw first: the auto layer follows the scene only when that layer already has vertices.
        w.canvas.set_layer(Layer::Scene);
        w.canvas.rect(Vec2::ZERO, Vec2::ONE, Color::WHITE, Align::TOP_LEFT);
        for _ in 0..10 {
            update(&mut w, 1.0 / 60.0);
        }
        draw(&mut w);
        assert!(w.particles2d.get(id).is_some_and(|e| e.count() > 0));
        assert!(!w.canvas.layer_data(Layer::Scene).is_empty());
        assert!(w.canvas.layer_data(Layer::Ui).is_empty());
    }

    #[test]
    fn particles_ignore_the_transform_left_by_render() {
        let spec = ParticleSpec2d { position: Vec2::new(10.0, 10.0), rate: 1.0, life: [5.0, 5.0], speed: [0.0, 0.0], ..Default::default() };
        let (mut w, _) = world(spec);
        w.canvas.begin_frame((1280, 720));
        update(&mut w, 1.0);
        let camera = glam::Affine2::from_translation(Vec2::new(100.0, 0.0));
        w.canvas.set_transform(camera);
        draw(&mut w);
        let l = w.canvas.layer_data(Layer::Ui);
        assert!(!l.vertices.is_empty());
        assert!(l.vertices.iter().all(|v| v.pos[0] < 50.0), "drawn in canvas pixels: {:?}", l.vertices);
        assert_eq!(w.canvas.transform(), camera, "the render transform is restored");
    }
}

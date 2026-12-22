//! Persistent simulation packets. The renderer owns the only live array of integrated
//! particles. Keep immutable births grouped by age, not a second CPU simulation: drag
//! and gravity are shared by every member of a cohort, so four coefficients suffice
//! to recover it after a skipped render, a device change or a switch back to the CPU.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{Emitter, MeshId, Object, ObjectId, Particle, ParticleSpec, Particles, Vec3, Vertex, World};
use crate::{Camera, Mat4, mesh::Aabb};

/// GPU layout shared with particle_compute.wgsl. All integer slots (at most 20,000) are
/// exactly representable. One receipt is uploaded per birth, not per living particle.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ComputeParticle([[f32; 4]; 3]);

impl ComputeParticle {
    fn new(slot: u32, p: Particle, after_step: bool) -> Self {
        Self([p.pos.extend(p.age).to_array(), p.vel.extend(p.life).to_array(), [p.angle, p.spin, slot as f32, u8::from(after_step) as f32]])
    }
}

#[derive(Clone, Debug)]
struct Birth {
    slot: u32,
    order: u64,
    particle: Particle,
}

#[derive(Clone, Debug)]
struct Cohort {
    // Decreasing life: expiration only visits the particles that actually died.
    births: Vec<Birth>,
    positions: Aabb,
    velocities: Aabb,
    age: f32,
    elapsed: f32,
    speed: f32,
    travel: f32,
    drift: Vec3,
    displacement: Vec3,
}

impl Cohort {
    fn new(mut births: Vec<Birth>) -> Self {
        let age = births[0].particle.age;
        let positions = Aabb::from_points(births.iter().map(|b| b.particle.pos));
        let velocities = Aabb::from_points(births.iter().map(|b| b.particle.vel));
        births.sort_unstable_by(|a, b| b.particle.life.total_cmp(&a.particle.life));
        Self { births, positions, velocities, age, elapsed: 0.0, speed: 1.0, travel: 0.0, drift: Vec3::ZERO, displacement: Vec3::ZERO }
    }

    fn advance(&mut self, dt: f32, gravity: Vec3, keep: f32, free: &mut Vec<u32>) {
        self.age += dt;
        self.elapsed += dt;
        // v' = (v + g * dt) * keep; x' = x + v' * dt. Separate the coefficient
        // of the birth velocity from the common acceleration, even if dt/drag change.
        self.speed *= keep;
        self.travel += self.speed * dt;
        self.drift = (self.drift + gravity * dt) * keep;
        self.displacement += self.drift * dt;
        while self.births.last().is_some_and(|b| self.age >= b.particle.life) {
            free.push(self.births.pop().expect("expired birth").slot);
        }
        // A single survivor of each large burst must not pin all its expired siblings.
        if self.births.capacity() > 4 * self.births.len().max(8) {
            self.births.shrink_to_fit();
        }
    }

    fn position(&self, p: &Particle) -> Vec3 {
        p.pos + p.vel * self.travel + self.displacement
    }

    fn current(&self, p: Particle) -> Particle {
        Particle {
            age: self.age,
            pos: self.position(&p),
            vel: p.vel * self.speed + self.drift,
            angle: p.angle + p.spin * self.elapsed,
            ..p
        }
    }
}

/// Read-only simulation packet. A renderer matching `previous` applies `births` and
/// a single tick. A renderer matching `revision` only reorients the billboards.
/// All other renderers restore `snapshot` without depending on another device.
/// After compaction `previous` is zero: a fresh buffer receives a complete, already
/// integrated set of births and an existing renderer takes the recovery path.
#[derive(Clone, Debug, Default)]
pub struct ComputeFrame {
    pub previous: u64,
    pub revision: u64,
    pub spec: ParticleSpec,
    pub local_to_world: Mat4,
    pub dt: f32,
    pub keep: f32,
    pub slots: u32,
    pub births: Vec<ComputeParticle>,
    next_birth: u64,
    groups: Vec<Cohort>,
    free: Vec<u32>,
}

impl ComputeFrame {
    pub(super) fn count(&self) -> usize {
        self.slots as usize - self.free.len()
    }

    fn adopt(&mut self, particles: &mut Vec<Particle>) {
        // The CPU keeps chronological order even for alpha. A live handoff can
        // contain several consecutive age groups, a normal update usually just one.
        for group in particles.chunk_by(|a, b| a.age == b.age) {
            let births = group
                .iter()
                .map(|&particle| {
                    let order = self.next_birth;
                    self.next_birth = self.next_birth.wrapping_add(1);
                    let slot = self.free.pop().unwrap_or_else(|| {
                        self.slots += 1;
                        self.slots - 1
                    });
                    Birth { slot, order, particle }
                })
                .collect();
            self.groups.push(Cohort::new(births));
        }
        particles.clear();
    }

    pub(super) fn begin(&mut self, spec: ParticleSpec, place: &glam::Affine3A, dt: f32, pending: &mut Vec<Particle>) {
        // A mesh can be reused by an unrelated emitter in the same engine frame.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.previous = self.revision;
        self.revision = NEXT.fetch_add(1, Ordering::Relaxed);
        self.local_to_world = if spec.local { Mat4::from(*place) } else { Mat4::IDENTITY };
        self.dt = dt;
        self.spec = spec;
        let gravity = self.spec.gravity;
        self.keep = (-self.spec.drag * dt).exp();
        self.births.clear();
        let old = self.groups.len();
        self.adopt(pending);
        for (i, group) in self.groups.iter_mut().enumerate() {
            group.advance(dt, gravity, self.keep, &mut self.free);
            if i >= old {
                // A short-lived burst can die and its slot be reused by the rate emitter
                // in the very same tick. Only scatter survivors, never two writers per slot.
                self.births.extend(group.births.iter().map(|b| ComputeParticle::new(b.slot, b.particle, false)));
            }
        }
        self.groups.retain(|group| !group.births.is_empty());
    }

    pub(super) fn finish(&mut self, rate_births: &mut Vec<Particle>) {
        let old = self.groups.len();
        self.adopt(rate_births);
        for group in &self.groups[old..] {
            self.births.extend(group.births.iter().map(|b| ComputeParticle::new(b.slot, b.particle, true)));
        }
        if self.groups.is_empty() {
            self.free.clear();
            self.slots = 0;
        }
    }

    /// Rebase a sparse stream without restarting its clock, birth order or RNG. The old
    /// incremental births mention retired slots; replace them even if a rate birth or
    /// a burst arrived this very tick. Every replacement is marked already advanced.
    pub(super) fn compact(&mut self) {
        let mut slot = 0;
        for group in &mut self.groups {
            for b in &mut group.births {
                b.slot = slot;
                slot += 1;
            }
        }
        self.slots = slot;
        self.free = Vec::new();
        self.groups.shrink_to_fit();
        self.previous = 0;
        self.births = self.snapshot().collect();
    }

    fn particles(&self) -> impl Iterator<Item = (u32, u64, Particle)> + '_ {
        self.groups.iter().flat_map(|group| group.births.iter().map(|b| (b.slot, b.order, group.current(b.particle))))
    }

    /// The current live slots, already integrated. Needed only if this renderer missed a tick.
    pub fn snapshot(&self) -> impl Iterator<Item = ComputeParticle> + '_ {
        self.particles().map(|(slot, _, p)| ComputeParticle::new(slot, p, true))
    }

    /// Radial ordering for callers that only supply an eye position. Camera-facing
    /// billboards use alpha_order_in_view instead, as their depth depends on orientation.
    pub fn alpha_order(&self, camera: Vec3, scratch: &mut Vec<(u32, f32, u64)>, ranks: &mut Vec<u32>) {
        self.order_by(|center| center.distance_squared(camera), scratch, ranks);
    }

    /// Back-to-front destination index per slot, matching the CPU billboard pass.
    /// No readback of simulated vertices. Additive emitters do not use this sort.
    pub fn alpha_order_in_view(&self, camera: &Camera, scratch: &mut Vec<(u32, f32, u64)>, ranks: &mut Vec<u32>) {
        let forward = camera.forward();
        self.order_by(|center| (center - camera.position).dot(forward), scratch, ranks);
    }

    fn order_by(&self, depth: impl Fn(Vec3) -> f32, scratch: &mut Vec<(u32, f32, u64)>, ranks: &mut Vec<u32>) {
        scratch.clear();
        for group in &self.groups {
            scratch.extend(group.births.iter().map(|b| {
                let center = self.local_to_world.transform_point3(group.position(&b.particle));
                (b.slot, depth(center), b.order)
            }));
        }
        // Coincident smoke at different ages must not change blend order as slots are recycled.
        scratch.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.2.cmp(&b.2)));
        ranks.clear();
        ranks.resize(self.slots as usize, u32::MAX);
        for (rank, &(slot, _, _)) in scratch.iter().enumerate() {
            ranks[slot as usize] = rank as u32;
        }
    }

    /// Device fallback for insufficient storage or workgroup limits. The game need not
    /// select a different emitter when the renderer is replaced with a smaller device.
    pub fn cpu_vertices(&self, camera: &Camera, quads: usize) -> Vec<Vertex> {
        let mut live = self.particles().collect::<Vec<_>>();
        live.sort_unstable_by_key(|&(_, order, _)| order);
        let particles = live.into_iter().map(|(_, _, p)| p).collect::<Vec<_>>();
        let mut vertices = Vec::with_capacity(quads * 4);
        super::billboards(&particles, &self.spec, &glam::Affine3A::from_mat4(self.local_to_world), camera, &mut vertices);
        vertices.resize(quads * 4, Vertex::default());
        vertices
    }

    pub(super) fn present(&self, object: &mut Object, shown: bool) {
        let mut bounds = Aabb::EMPTY;
        for g in &self.groups {
            bounds.min = bounds.min.min(g.positions.min + g.velocities.min * g.travel + g.displacement);
            bounds.max = bounds.max.max(g.positions.max + g.velocities.max * g.travel + g.displacement);
        }
        // The owner scales the centres, not the camera-facing quads. Pad after the transform.
        let bounds = bounds.transform(&self.local_to_world);
        let radius = self.spec.largest() * std::f32::consts::FRAC_1_SQRT_2;
        let margin = Vec3::splat(radius + 0.0001) + bounds.min.abs().max(bounds.max.abs()) * 0.00001;
        object.local_bounds = Aabb::new(bounds.min - margin, bounds.max + margin);
        object.visible = shown;
    }
}

impl Emitter {
    /// Whether this emitter requested compute. A headless game does not issue GPU commands.
    pub fn compute(&self) -> bool {
        self.request_compute
    }

    pub(super) fn restore_particles(&mut self) {
        let Some(mut frame) = self.compute.take() else { return };
        let mut live = Vec::with_capacity(self.count() + frame.count());
        for group in &mut frame.groups {
            group.births.sort_unstable_by_key(|b| b.order);
            live.extend(group.births.iter().map(|b| group.current(b.particle)));
        }
        live.append(&mut self.alive);
        self.alive = live;
    }
}

impl Particles {
    /// The transient mesh to fill and its last complete simulation packet.
    pub fn compute_draws(&self) -> impl Iterator<Item = (MeshId, &ComputeFrame)> + '_ {
        self.emitters.values().filter_map(|e| {
            let packet = e.compute.as_deref()?;
            (packet.count() != 0).then_some((e.drawn?.1, packet))
        })
    }
}

/// Select persistent GPU simulation at the next particle update. Existing particles, pending
/// bursts and the emitter RNG survive a switch in either direction. False means no emitter.
pub fn set_compute(world: &mut World, owner: ObjectId, enabled: bool) -> bool {
    let Some(e) = world.particles.attached_mut(&world.scene, owner) else { return false };
    e.request_compute = enabled;
    true
}

//! One step of the particles the CPU simulates, and what they do to the world and to other emitters.

use glam::{Affine3A, Quat, Vec2, Vec3};

use super::forces::{Fields, Forces};
use super::{Emitter, Particle, ParticleCollision, ParticleMoment};
use crate::assets::Assets;
use crate::physics::{Physics, QueryOptions};
use crate::scene::{ObjectId, Scene};
use crate::world::World;

/// Particles a worker thread takes at once.
const BATCH: usize = 256;
/// A slower hit is a particle coming to rest: it makes no sparks and does not bounce.
const REST_SPEED: f32 = 0.4;

/// What the particles move through.
pub(super) struct Air<'a> {
    pub wind: Vec2,
    pub time: f64,
    pub origin: Vec3,
    pub assets: &'a Assets,
    pub fields: &'a mut Fields,
}

/// Something happened to a particle, in the space of the world.
#[derive(Clone, Copy)]
struct Event {
    moment: ParticleMoment,
    at: Vec3,
    velocity: Vec3,
    normal: Vec3,
    serial: u32,
}

#[derive(Default)]
pub(super) struct Events(Vec<Event>);

impl Events {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn push(&mut self, moment: ParticleMoment, p: &Particle, to_world: Option<&Affine3A>) {
        let (at, velocity) = to_world.map_or((p.pos, p.vel), |m| (m.transform_point3(p.pos), m.transform_vector3(p.vel)));
        self.0.push(Event { moment, at, velocity, normal: p.hit, serial: p.serial });
    }
}

struct Meeting<'a> {
    rules: ParticleCollision,
    physics: &'a Physics,
    query: QueryOptions,
    /// Space of the particles to the world and back, for the ones that move with the object.
    spaces: Option<(Affine3A, Affine3A)>,
}

impl Meeting<'_> {
    /// Moves a particle to `to` or to what is in the way.
    fn advance(&self, p: &mut Particle, to: Vec3, size: f32) {
        let world = |v: Vec3| self.spaces.map_or(v, |(out, _)| out.transform_point3(v));
        let (from, goal) = (world(p.pos), world(to));
        p.hit = Vec3::ZERO;
        let radius = size * self.rules.radius;
        let way = goal - from;
        let length = way.length();
        if length < 1e-6 {
            return;
        }
        let dir = way / length;
        let Some(hit) = self.physics.raycast_with(from, dir, length + radius, &self.query) else {
            p.pos = to;
            return;
        };
        let normal = if hit.normal.dot(dir) > 0.0 { -hit.normal } else { hit.normal };
        let turn = |v: Vec3, m: &Affine3A| m.transform_vector3(v);
        let mut v = self.spaces.map_or(p.vel, |(out, _)| turn(p.vel, &out));
        let into = -v.dot(normal);
        if into > 0.0 {
            let along = v + normal * into;
            let bounce = if into > REST_SPEED { into * self.rules.bounce } else { 0.0 };
            v = along * (1.0 - self.rules.friction) + normal * bounce;
            p.age += p.life * self.rules.wear;
            if into > REST_SPEED {
                p.hit = normal;
            }
        }
        let place = hit.point + normal * radius;
        (p.pos, p.vel) = self.spaces.map_or((place, v), |(_, back)| (back.transform_point3(place), turn(v, &back)));
        // What lies still does not turn either.
        if v.length_squared() < REST_SPEED * REST_SPEED {
            p.spin *= 0.5;
        }
    }
}

pub(super) fn step(e: &mut Emitter, events: &mut Events, owner: ObjectId, place: &Affine3A, dt: f32, physics: &Physics, air: &mut Air) {
    let (gravity, keep) = (e.spec.gravity, (-e.spec.drag * dt).exp());
    if e.spec.forces.is_empty() && e.spec.collide.is_none() && e.spec.children.is_empty() {
        for p in &mut e.alive {
            p.age += dt;
            p.vel = (p.vel + gravity * dt) * keep;
            p.pos += p.vel * dt;
            p.angle += p.spin * dt;
        }
        e.alive.retain(|p| p.age < p.life);
        return;
    }
    let to_world = e.spec.local.then_some(place);
    let wants = |moment| e.spec.children.iter().any(|c| c.on == moment);
    let (births, deaths, hits) = (wants(ParticleMoment::Birth), wants(ParticleMoment::Death), wants(ParticleMoment::Hit));
    if births && dt > 0.0 {
        e.alive.iter().filter(|p| p.age == 0.0).for_each(|p| events.push(ParticleMoment::Birth, p, to_world));
    }
    let forces = Forces::new(&e.spec.forces, (place, e.spec.local), air.wind, (air.time, air.origin), air.assets, air.fields);
    let meeting = e.spec.collide.filter(|_| dt > 0.0).map(|rules| Meeting {
        rules,
        physics,
        query: QueryOptions { ignore: Some(owner), ..Default::default() },
        spaces: e.spec.local.then(|| (*place, place.inverse())),
    });
    let spec = &e.spec;
    crate::tasks::for_each_chunk(&mut e.alive, BATCH, |_, chunk| {
        for p in chunk {
            p.age += dt;
            let push = if forces.is_empty() { gravity } else { gravity + forces.at(p.pos, p.vel) };
            p.vel = (p.vel + push * dt) * keep;
            let to = p.pos + p.vel * dt;
            match &meeting {
                Some(m) => m.advance(p, to, spec.size_at((p.age / p.life).min(1.0))),
                None => p.pos = to,
            }
            p.angle += p.spin * dt;
        }
    });
    if hits {
        e.alive.iter().filter(|p| p.hit != Vec3::ZERO).for_each(|p| events.push(ParticleMoment::Hit, p, to_world));
    }
    if deaths {
        e.alive.iter().filter(|p| p.age >= p.life).for_each(|p| events.push(ParticleMoment::Death, p, to_world));
    }
    e.alive.retain(|p| p.age < p.life);
}

/// The object below `root` with that name, nearest first.
fn child_named(scene: &Scene, root: ObjectId, name: &str) -> Option<ObjectId> {
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(id) = queue.pop_front() {
        for &child in scene.get(id)?.child_ids() {
            if scene.get(child).is_some_and(|o| o.name == name) {
                return Some(child);
            }
            queue.push_back(child);
        }
    }
    None
}

/// Makes the particles that follow those of `owner`.
pub(super) fn follow(world: &mut World, owner: ObjectId, place: &Affine3A, events: &mut Events, dt: f32) {
    let Some(e) = world.particles.emitters.get(&owner) else { return };
    let children: Vec<_> = e.spec.children.iter().filter(|c| !c.emitter.is_empty()).cloned().collect();
    if children.iter().any(|c| c.on == ParticleMoment::Alive) {
        let to_world = e.spec.local.then_some(place);
        e.alive.iter().for_each(|p| events.push(ParticleMoment::Alive, p, to_world));
    }
    for child in children {
        let Some(id) = child_named(&world.scene, owner, &child.emitter).filter(|&id| world.scene.is_visible(id)) else { continue };
        let home = Affine3A::from_mat4(world.scene.world_matrix(id));
        let Some(kid) = world.particles.attached_mut(&world.scene, id) else { continue };
        let whole = child.count.max(0.0);
        for event in events.0.iter().filter(|e| e.moment == child.on) {
            let along = child.on == ParticleMoment::Alive;
            let count = if along { whole * dt + kid.random() } else { whole } as usize;
            for i in 0..count.min(kid.available()) {
                // Off a surface the particles fly away from it; along a way they fill it.
                let turn = if event.normal == Vec3::ZERO { None } else { Some(Quat::from_rotation_arc(Vec3::Y, event.normal)) };
                let place = turn.map_or(home, |q| Affine3A::from_rotation_translation(q, home.translation.into()));
                let back = if along { (i as f32 + 0.5) / count as f32 * dt } else { 0.0 };
                kid.birth(&place, event.at - event.velocity * back, event.velocity * child.inherit, event.serial.max(1));
            }
        }
    }
}

//! Contacts that are not like others: belts that move what lies on them and platforms open from below.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rapier3d::parry::bounding_volume::Aabb;
use rapier3d::parry::query;
use rapier3d::parry::shape::Shape;
use rapier3d::prelude::{Collider, ColliderHandle, ColliderSet, ContactModificationContext, PhysicsHooks, Pose, Rotation, Vector};
use spark_core::{ObjectId, Vec3};

use crate::{Entry, rv, sv};

/// Farthest the way up of a contact may lean from the up of a platform.
const LANDING: f32 = 0.9;
/// Deeper than this a thing is inside the platform, not on it.
const INSIDE: f32 = 0.05;

struct Special {
    conveyor: Vec3,
    one_way: bool,
}

pub(super) struct Hooks {
    special: HashMap<ColliderHandle, Special>,
    levels: HashMap<u64, Solids>,
}

impl Hooks {
    pub fn new(entries: &BTreeMap<ObjectId, Entry>, levels: &BTreeSet<ObjectId>, colliders: &ColliderSet) -> Self {
        let special = |e: &&Entry| e.one_way || e.conveyor != Vec3::ZERO;
        let special =
            entries.values().filter(special).map(|e| (e.collider, Special { conveyor: e.conveyor, one_way: e.one_way })).collect();
        let mut solids: HashMap<u64, Vec<(Aabb, ColliderHandle)>> = levels.iter().map(|id| (id.to_bits(), Vec::new())).collect();
        if !solids.is_empty() {
            for e in entries.values() {
                let Some(c) = colliders.get(e.collider) else { continue };
                if let Some(level) = solids.get_mut(&(c.user_data as u64)) {
                    level.push((c.compute_aabb(), e.collider));
                }
            }
        }
        Self { special, levels: solids.into_iter().map(|(id, chunks)| (id, Solids::new(chunks))).collect() }
    }
}

/// The chunks of one level built from pieces. A thing that slides over the floor meets the side of the next piece at every
/// seam; such a side is inside of the level and must not stop it.
struct Solids {
    /// Sorted by the lowest x.
    chunks: Vec<(Aabb, ColliderHandle)>,
    widest: f32,
}

/// How far from a contact the level is probed, in meters.
const PROBE: f32 = 0.01;
/// A normal leans to an axis with more than this.
const LEANS: f32 = 0.02;

impl Solids {
    fn new(mut chunks: Vec<(Aabb, ColliderHandle)>) -> Self {
        chunks.sort_by(|a, b| a.0.mins.x.total_cmp(&b.0.mins.x));
        let widest = chunks.iter().map(|(b, _)| b.maxs.x - b.mins.x).fold(0.0, f32::max);
        Self { chunks, widest }
    }

    fn contains(&self, colliders: &ColliderSet, p: Vector) -> bool {
        let first = self.chunks.partition_point(|(b, _)| b.mins.x < p.x - self.widest);
        self.chunks[first..].iter().take_while(|(b, _)| b.mins.x <= p.x).any(|(b, handle)| {
            let inside = p.x <= b.maxs.x && p.y >= b.mins.y && p.y <= b.maxs.y && p.z >= b.mins.z && p.z <= b.maxs.z;
            inside && colliders.get(*handle).is_some_and(|c| c.shape().contains_point(c.position(), p))
        })
    }

    /// Takes away what a contact pushes out of sides that are covered by the next piece. `sign` is 1 when `handle` is the
    /// first collider of the pair.
    fn smooth(&self, context: &mut ContactModificationContext, handle: ColliderHandle, sign: f32) {
        let colliders = context.colliders;
        let other = if sign > 0.0 { context.collider2 } else { context.collider1 };
        let (turn, middle) = (colliders[handle].position().rotation, colliders[other].compute_aabb().center());
        let Some(manifold) = context.rigid_mut() else { return };
        // What is deep inside needs every push it gets.
        if manifold.solver_contacts.iter().any(|c| c.dist < -INSIDE) {
            return;
        }
        // Out of the level, along its own axes.
        let out = turn.inverse() * (*manifold.normal * sign);
        let mut kept = out;
        for axis in 0..3 {
            if out[axis].abs() <= LEANS || manifold.solver_contacts.is_empty() {
                continue;
            }
            let covered = manifold.solver_contacts.iter().all(|c| {
                let at = if sign > 0.0 { c.anchor1 } else { c.anchor2 };
                let to_other = turn.inverse() * (middle - at);
                let (mut step, mut side) = (Vector::ZERO, Vector::ZERO);
                step[axis] = PROBE.copysign(out[axis]);
                for i in (0..3).filter(|i| *i != axis) {
                    let way = if out[i].abs() > LEANS { out[i] } else { to_other[i] };
                    side[i] = if way.abs() > 1e-4 { PROBE.copysign(way) } else { 0.0 };
                }
                // Something is in front of the side, and the side does not rise above it like a wall.
                self.contains(colliders, at + turn * (step - side)) && !self.contains(colliders, at + turn * (side - step))
            });
            if covered {
                kept[axis] = 0.0;
            }
        }
        if kept == out {
            return;
        }
        let length = kept.length();
        if length <= LEANS {
            manifold.solver_contacts.clear();
            return;
        }
        let normal = turn * (kept / length) * sign;
        *manifold.normal = normal;
        for c in manifold.solver_contacts.iter_mut() {
            c.dist = (c.anchor2 - c.anchor1).dot(normal);
        }
    }
}

/// Up of a platform in its own space. It has the frame of its collider, which may be turned against the body.
fn up_in(collider: &Collider, turn: Rotation) -> Vector {
    collider.position().rotation.inverse() * (turn * Vector::Y)
}

impl PhysicsHooks for Hooks {
    fn modify_solver_contacts(&self, context: &mut ContactModificationContext) {
        for (handle, body, sign) in [(context.collider1, context.rigid_body1, 1.0), (context.collider2, context.rigid_body2, -1.0)] {
            if let Some(level) = self.levels.get(&(context.colliders[handle].user_data as u64)) {
                level.smooth(context, handle, sign);
            }
            let Some(special) = self.special.get(&handle) else { continue };
            let Some(body) = body.and_then(|b| context.bodies.get(b)) else { continue };
            let turn = *body.rotation();
            if special.one_way {
                let up = up_in(&context.colliders[handle], turn);
                // The contact is kept in the space of the first collider: seen from the second one its normal is reversed.
                let up = if sign > 0.0 {
                    up
                } else {
                    let first = context.colliders[context.collider1].position().rotation;
                    first.inverse() * -(turn * Vector::Y)
                };
                context.update_as_oneway_platform(up, LANDING);
            }
            if special.conveyor != Vec3::ZERO
                && let Some(manifold) = context.rigid_mut()
            {
                let speed = turn * rv(special.conveyor) * sign;
                for contact in manifold.solver_contacts.iter_mut() {
                    contact.tangent_velocity += speed;
                }
            }
        }
    }
}

/// True for everything but platforms that are open from below.
pub(super) fn solid(_: ColliderHandle, collider: &Collider) -> bool {
    collider.user_data & ONE_WAY_MARK == 0
}

/// Marks a platform for queries that see only its collider. The lower half of the number is the object.
pub(super) const ONE_WAY_MARK: u128 = 1 << 64;

/// A character on its way: which platforms stop it.
pub(super) struct Passing<'a> {
    pub shape: &'a dyn Shape,
    pub at: Pose,
    pub desired: Vector,
    pub drop: bool,
    pub entries: &'a BTreeMap<ObjectId, Entry>,
}

impl Passing<'_> {
    pub fn stops(&self, other: &Collider) -> bool {
        if solid(ColliderHandle::invalid(), other) {
            return true;
        }
        let Some(entry) = self.entries.get(&ObjectId::from_bits(other.user_data as u64)) else { return true };
        let up = entry.rot * Vec3::Y;
        if self.drop || sv(self.desired).dot(up) > 1e-4 {
            return false;
        }
        let reach = self.desired.length() + 0.1;
        match query::contact(&self.at, self.shape, other.position(), other.shape(), reach) {
            // `normal1` points from the character to the platform.
            Ok(Some(c)) => c.dist > -INSIDE && -sv(c.normal1).dot(up) > LANDING.cos(),
            _ => true,
        }
    }
}

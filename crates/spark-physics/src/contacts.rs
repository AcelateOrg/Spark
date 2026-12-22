//! Contacts that are not like others: belts that move what lies on them and platforms open from below.

use std::collections::{BTreeMap, HashMap};

use rapier3d::parry::query;
use rapier3d::parry::shape::Shape;
use rapier3d::prelude::{Collider, ColliderHandle, ContactModificationContext, PhysicsHooks, Pose, Rotation, Vector};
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

pub(super) struct Hooks(HashMap<ColliderHandle, Special>);

impl Hooks {
    pub fn new(entries: &BTreeMap<ObjectId, Entry>) -> Self {
        let special = |e: &&Entry| e.one_way || e.conveyor != Vec3::ZERO;
        Self(entries.values().filter(special).map(|e| (e.collider, Special { conveyor: e.conveyor, one_way: e.one_way })).collect())
    }
}

/// Up of a platform in its own space. It has the frame of its collider, which may be turned against the body.
fn up_in(collider: &Collider, turn: Rotation) -> Vector {
    collider.position().rotation.inverse() * (turn * Vector::Y)
}

impl PhysicsHooks for Hooks {
    fn modify_solver_contacts(&self, context: &mut ContactModificationContext) {
        for (handle, body, sign) in [(context.collider1, context.rigid_body1, 1.0), (context.collider2, context.rigid_body2, -1.0)] {
            let Some(special) = self.0.get(&handle) else { continue };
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

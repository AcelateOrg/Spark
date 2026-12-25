//! Moving the origin of the world: how a map larger than a few kilometres stays precise.
//!
//! Positions are 32-bit numbers. Ten kilometres from zero they step by a millimetre, a hundred kilometres away by eight,
//! and walking, shadows and physics start to shake. [`World::shift_origin`] moves everything so that the interesting
//! place is near zero again: objects, bodies, routes, particles, sounds and the memory of the renderer. Nothing on the
//! screen or in the simulation notices.
//!
//! The origin only moves in steps of [`STEP`] metres. That keeps the sum exact in 32 bits, and the patterns the shaders
//! read from world positions (gusts of wind, ripples, light under water) repeat after one step, so they do not jump.
//!
//! Files stay absolute: [`crate::doc::capture`] writes positions as if the origin had never moved, and loading a scene
//! puts it where it belongs around the current origin.

use glam::Vec3;

use crate::{Object, ObjectId, Scene, World};

/// The origin moves by whole multiples of this (m).
pub const STEP: f32 = 1024.0;

/// Where the origin is and where it wants to go.
#[derive(Clone, Copy, Debug, Default)]
pub struct Origin {
    /// The absolute position of the point that is `(0, 0, 0)` now.
    at: Vec3,
    /// Asked for with [`World::shift_origin`]; done when the next frame begins.
    asked: Vec3,
    /// Distance of the camera from zero that moves the origin by itself (m); 0 = never.
    pub distance: f32,
    /// What was added to every position when this frame began.
    moved: Option<Vec3>,
}

impl Origin {
    /// The absolute position of the point that is `(0, 0, 0)` now: add it to a position to get the absolute one.
    pub fn at(&self) -> Vec3 {
        self.at
    }

    /// What was added to every position since this was last asked, for a game that keeps positions of its own.
    pub fn take_moved(&mut self) -> Option<Vec3> {
        self.moved.take()
    }
}

/// The nearest shift the origin can make.
fn whole(offset: Vec3) -> Vec3 {
    if offset.is_finite() { (offset / STEP).round() * STEP } else { Vec3::ZERO }
}

impl World {
    /// Makes the point `to` the new origin, as near as steps of [`STEP`] allow, when the next frame begins. Returns
    /// the shift that will be made.
    ///
    /// ```
    /// # use spark_core::{Object, Vec3, World};
    /// let mut world = World::new();
    /// let id = world.scene.add(Object::empty().at(Vec3::new(5000.0, 2.0, 0.0)));
    /// world.shift_origin(Vec3::new(5000.0, 0.0, 0.0));
    /// spark_core::origin::update(&mut world);
    /// assert_eq!(world.scene[id].transform.position, Vec3::new(-120.0, 2.0, 0.0));
    /// assert_eq!(world.origin.at(), Vec3::new(5120.0, 0.0, 0.0));
    /// ```
    pub fn shift_origin(&mut self, to: Vec3) -> Vec3 {
        self.origin.asked = whole(to);
        self.origin.asked
    }
}

/// What turns the position of an object into the absolute one: zero while the origin has not moved, and for an object
/// that is carried by its parent.
pub fn offset(world: &World, id: ObjectId) -> Vec3 {
    if world.origin.at == Vec3::ZERO || !carries(&world.scene, id) { Vec3::ZERO } else { world.origin.at }
}

/// Whether the own position of an object changes when the origin moves.
pub fn carries(scene: &Scene, id: ObjectId) -> bool {
    scene.get(id).is_some_and(|o| !is_folder(o) && o.parent().is_none_or(|p| holds(scene, p)))
}

/// Objects that were just made from absolute positions go where they belong around the origin.
pub(crate) fn settle(world: &mut World, made: Vec<ObjectId>) {
    let at = world.origin.at;
    if at != Vec3::ZERO {
        let made = made.into_iter().filter(|&id| world.scene.get(id).and_then(Object::parent).is_none_or(|p| holds(&world.scene, p)));
        let made = made.collect();
        place(&mut world.scene, -at, made);
    }
}

/// Whether what is put into `parent` has to move with the origin: `parent` and all above it are folders.
fn holds(scene: &Scene, parent: ObjectId) -> bool {
    let mut above = Some(parent);
    while let Some(id) = above {
        let Some(o) = scene.get(id) else { return false };
        if !is_folder(o) {
            return false;
        }
        above = o.parent();
    }
    true
}

/// Puts the origin of a fresh level back where files count from.
pub(crate) fn clear(world: &mut World) {
    world.origin = Origin::default();
}

/// Makes the shift that was asked for, or that the camera has earned by going far. Runs first in a frame, so no script
/// and no system ever sees half of it.
pub fn update(world: &mut World) {
    let asked = std::mem::take(&mut world.origin.asked);
    let to = if asked != Vec3::ZERO {
        asked
    } else if world.origin.distance > 0.0 {
        let eye = world.scene.camera.position;
        // Less than half a step cannot be made up for.
        if eye.abs().max_element() > world.origin.distance.max(STEP) { whole(eye) } else { Vec3::ZERO }
    } else {
        Vec3::ZERO
    };
    if to != Vec3::ZERO {
        shift(world, -to);
    }
}

/// Puts the origin at an absolute place where it was before.
pub(crate) fn move_to(world: &mut World, at: Vec3) {
    let by = world.origin.at - at;
    if by != Vec3::ZERO {
        shift(world, by);
    }
}

fn shift(world: &mut World, by: Vec3) {
    world.origin.at -= by;
    world.origin.moved = Some(world.origin.moved.unwrap_or_default() + by);
    // Ribbons and sprites hold world positions in their vertices, made anew every frame: their objects stay at zero.
    let mut drawn = world.particles.shift(by);
    drawn.extend(world.trails.shift(by));
    drawn.extend(world.lines.shift(by));
    let still: std::collections::HashSet<ObjectId> = drawn.into_iter().chain(world.waters.objects()).collect();
    move_objects(&mut world.scene, by, &still);
    world.scene.camera.position += by;
    world.physics.shift(by);
    world.path_followers.shift(by);
    world.camera_rigs.shift(by);
    world.sequences.shift(by);
    crate::animation::bones::shift(world, by);
    world.decals.shift(by);
    world.reflection_probes.shift(by);
    world.post_zones.for_each(|z| z.position += by);
    world.fog_zones.for_each(|z| z.position += by);
    world.garments.shift(by);
    world.hairs.shift(by);
    world.views.for_each(|v| {
        if v.object.is_none() {
            v.camera.position += by;
        }
    });
    world.audio.shift(by);
    world.nav.shift(by);
    world.render.shift(by);
}

/// A folder of the scene tree: nothing but a name around its children. What the engine made itself (the root of a
/// terrain) has a place, even when it is zero.
fn is_folder(o: &Object) -> bool {
    let t = &o.transform;
    !o.transient
        && !o.child_ids().is_empty()
        && t.position == Vec3::ZERO
        && t.rotation == glam::Quat::IDENTITY
        && t.scale == Vec3::ONE
        && o.is_plain()
}

/// Moves the objects of `stack`, or what is in them when they are folders.
fn place(scene: &mut Scene, by: Vec3, mut stack: Vec<ObjectId>) {
    while let Some(id) = stack.pop() {
        let Some(o) = scene.get(id) else { continue };
        if is_folder(o) {
            stack.extend_from_slice(o.child_ids());
            continue;
        }
        let Some(o) = scene.get_mut(id) else { continue };
        o.transform.position += by;
        if let Some(i) = &mut o.interp {
            i.prev_position += by;
            i.position += by;
        }
    }
}

/// Moves the roots. A folder stays at zero and its children move instead: their own numbers have to become small, or
/// they would step as coarsely as before.
fn move_objects(scene: &mut Scene, by: Vec3, still: &std::collections::HashSet<ObjectId>) {
    let mut stack = scene.roots();
    stack.retain(|id| !still.contains(id));
    place(scene, by, stack);
    // Cloth keeps its points in the world, whatever it hangs on.
    let cloths: Vec<ObjectId> = scene.iter().filter(|(_, o)| o.cloth.is_some()).map(|(id, _)| id).collect();
    for id in cloths {
        if let Some(cloth) = scene.get_mut(id).and_then(|o| o.cloth.as_mut()) {
            cloth.shift(by);
        }
    }
}

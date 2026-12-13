//! Native Rapier2D world; its contacts, shapes and filtering never read the Rapier3D world.

use std::collections::BTreeMap;

use rapier2d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier2d::prelude as rp;
use rapier2d::prelude::{
    ActiveCollisionTypes, Collider, ColliderBuilder, ColliderHandle, GenericJoint, GenericJointBuilder, Group, ImpulseJointHandle,
    InteractionGroups, InteractionTestMode, JointAxesMask, JointAxis, PhysicsWorld, QueryFilter, Ray, RigidBodyBuilder, RigidBodyHandle,
    RigidBodyType, RopeJointBuilder, SharedShape, SpringJointBuilder,
};
use spark_core::physics::MAX_LAYERS;
use spark_core::physics2d::{self, Body2d, CharacterConfig2d, CharacterMove2d, ColliderPart2d, Hit2d, Joint2d, PhysicsBackend2d, Shape2d};
use spark_core::{BodyKind, Collision, JointKind, ObjectId, QueryOptions, Vec2, World, layer_name};

const EPS: f32 = 1e-4;

fn rv(v: Vec2) -> rp::Vector {
    rp::Vector::new(v.x, v.y)
}

fn sv(v: rp::Vector) -> Vec2 {
    Vec2::new(v.x, v.y)
}

fn pose(position: Vec2, angle: f32) -> rp::Pose {
    rp::Pose::from_parts(rv(position), rp::Rotation::new(angle))
}

fn changed(a: &rp::Pose, b: &rp::Pose) -> bool {
    !a.translation.abs_diff_eq(b.translation, EPS) || (a.rotation.inverse() * b.rotation).angle().abs() > EPS
}

fn shape(shape: Shape2d) -> SharedShape {
    match shape {
        Shape2d::Box { size } => SharedShape::cuboid(size.x * 0.5, size.y * 0.5),
        Shape2d::Circle { radius } => SharedShape::ball(radius),
        Shape2d::Capsule { radius, height } if height == radius * 2.0 => SharedShape::ball(radius),
        Shape2d::Capsule { radius, height } => SharedShape::capsule_y(height * 0.5 - radius, radius),
    }
}

fn geometry(body: &Body2d) -> SharedShape {
    if body.colliders.is_empty() {
        shape(body.shape)
    } else {
        SharedShape::compound(body.colliders.iter().map(|p| (pose(p.position, p.rotation), shape(p.shape))).collect())
    }
}

fn kind(kind: BodyKind) -> RigidBodyType {
    match kind {
        BodyKind::Dynamic => RigidBodyType::Dynamic,
        BodyKind::Static => RigidBodyType::Fixed,
        BodyKind::Kinematic => RigidBodyType::KinematicPositionBased,
    }
}

#[derive(Clone, Copy, PartialEq)]
struct MotionSettings {
    gravity_scale: f32,
    lock: bool,
    damping: f32,
    angular_damping: f32,
    ccd: bool,
}

impl From<&Body2d> for MotionSettings {
    fn from(b: &Body2d) -> Self {
        Self {
            gravity_scale: b.gravity_scale,
            lock: b.lock_rotation,
            damping: b.linear_damping,
            angular_damping: b.angular_damping,
            ccd: b.ccd,
        }
    }
}

impl MotionSettings {
    fn apply(self, rb: &mut rp::RigidBody) {
        rb.set_gravity_scale(self.gravity_scale, true);
        rb.lock_rotations(self.lock, true);
        rb.set_linear_damping(self.damping);
        rb.set_angular_damping(self.angular_damping);
        rb.enable_ccd(self.ccd);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct ColliderSettings {
    mass: Option<f32>,
    friction: f32,
    bounce: f32,
    sensor: bool,
    groups: InteractionGroups,
}

impl ColliderSettings {
    fn of(b: &Body2d, groups: InteractionGroups) -> Self {
        Self { mass: b.mass, friction: b.friction, bounce: b.bounciness, sensor: b.sensor, groups }
    }

    fn apply(self, c: &mut Collider) {
        c.set_friction(self.friction);
        c.set_restitution(self.bounce);
        c.set_sensor(self.sensor);
        c.set_collision_groups(self.groups);
        if let Some(mass) = self.mass {
            c.set_mass(mass);
        } else {
            c.set_density(1.0);
        }
    }
}

struct Entry {
    body: RigidBodyHandle,
    collider: ColliderHandle,
    kind: BodyKind,
    shape: Shape2d,
    parts: Vec<ColliderPart2d>,
    motion: MotionSettings,
    settings: ColliderSettings,
    velocity: Vec2,
    angular_velocity: f32,
    before: Vec2,
}

#[derive(Default)]
struct Layers {
    names: Vec<String>,
    filters: Vec<Group>,
}

impl Layers {
    fn read(world: &World) -> Result<Self, String> {
        let all = physics2d::layers(world);
        if all.len() > MAX_LAYERS {
            return Err(format!("physics2d: {} collision layers; the most is {MAX_LAYERS}", all.len()));
        }
        let names: Vec<_> = all.into_iter().collect();
        let filters = names
            .iter()
            .map(|a| {
                names
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| world.physics2d().layers_collide(a, b))
                    .fold(Group::NONE, |mask, (i, _)| mask | Group::from_bits_retain(1 << i))
            })
            .collect();
        Ok(Self { names, filters })
    }

    fn bit(&self, name: &str) -> Group {
        self.names.binary_search_by(|n| n.as_str().cmp(layer_name(name))).map_or(Group::NONE, |i| Group::from_bits_retain(1 << i))
    }

    fn groups(&self, name: &str) -> InteractionGroups {
        let bit = self.bit(name);
        let mask = self.filters.get(bit.bits().trailing_zeros() as usize).copied().unwrap_or(Group::NONE);
        InteractionGroups::new(bit, mask, InteractionTestMode::And)
    }
}

#[derive(Default)]
pub struct RapierBackend2d {
    world: PhysicsWorld,
    entries: BTreeMap<ObjectId, Entry>,
    layers: Layers,
    joints: BTreeMap<u64, (ImpulseJointHandle, Joint2d)>,
    contacts: BTreeMap<(ObjectId, ObjectId), bool>,
    /// The last step / sync failure (a layer beyond the budget), waiting for [`PhysicsBackend2d::take_error`].
    error: Option<String>,
}

impl RapierBackend2d {
    pub fn new() -> Self {
        Self::default()
    }

    fn sync_bodies(&mut self, world: &World, stepping: bool) -> Result<(), String> {
        let scene = &world.scene;
        let valid_pose = |id| {
            let (p, a) = physics2d::world_pose(scene, id);
            p.is_finite().then(|| pose(p, a))
        };
        // The 3D body wins if a Rust caller directly installs both components. Authoring and Luau reject this.
        let bodies: Vec<_> = scene
            .body_objects()
            .filter_map(|(id, o)| {
                let b = o.body2d.as_ref()?;
                if o.body.is_some() || b.validate_shapes().is_err() {
                    return None;
                }
                Some((id, b, valid_pose(id)?))
            })
            .collect();
        {
            // BTreeMap::retain visits entries in key order. Only bodies that passed the
            // shape, ownership and finite-pose checks above may keep a backend handle.
            let mut live_kind = crate::live_body_cursor(bodies.iter().map(|(id, body, _)| (*id, body.kind)));
            self.entries.retain(|id, entry| {
                // In 2D type changes are applied in place below, not separate articulations.
                if live_kind(id).is_some() {
                    true
                } else {
                    self.world.remove_body(entry.body);
                    false
                }
            });
        }
        self.layers = Layers::read(world)?;
        if bodies.is_empty() {
            return Ok(());
        }
        for (id, body, at) in bodies {
            let settings = ColliderSettings::of(body, self.layers.groups(&body.layer));
            let motion = MotionSettings::from(body);
            let entry = self.entries.entry(id).or_insert_with(|| {
                let mut rb =
                    RigidBodyBuilder::new(kind(body.kind)).pose(at).linvel(rv(body.velocity)).angvel(body.angular_velocity).build();
                motion.apply(&mut rb);
                let mut co = ColliderBuilder::new(geometry(body))
                    .active_collision_types(ActiveCollisionTypes::all())
                    .user_data(id.to_bits() as u128)
                    .build();
                settings.apply(&mut co);
                let (rb, co) = self.world.insert(rb, co);
                Entry {
                    body: rb,
                    collider: co,
                    kind: body.kind,
                    shape: body.shape,
                    parts: body.colliders.clone(),
                    motion,
                    settings,
                    velocity: body.velocity,
                    angular_velocity: body.angular_velocity,
                    before: Vec2::ZERO,
                }
            });
            let edited = entry.parts != body.colliders || (entry.parts.is_empty() && entry.shape != body.shape);
            if edited {
                // Preserve the collider handle and attached joints; reattachment refreshes Rapier's CCD extents.
                let (bodies, colliders) = (&mut self.world.bodies, &mut self.world.colliders);
                colliders.set_parent(entry.collider, None, bodies);
                colliders[entry.collider].set_shape(geometry(body));
                colliders.set_parent(entry.collider, Some(entry.body), bodies);
                colliders[entry.collider].set_position_wrt_parent(rp::Pose::identity());
                entry.shape = body.shape;
                entry.parts.clone_from(&body.colliders);
            }
            if edited || entry.settings != settings {
                settings.apply(&mut self.world.colliders[entry.collider]);
                self.world.bodies[entry.body].recompute_mass_properties_from_colliders(&self.world.colliders);
                self.world.wake_up(entry.body, true);
                entry.settings = settings;
            }
            let rb = &mut self.world.bodies[entry.body];
            if entry.kind != body.kind {
                rb.set_body_type(kind(body.kind), true);
                rb.set_position(at, true);
                rb.set_linvel(rv(body.velocity), true);
                rb.set_angvel(body.angular_velocity, true);
                entry.kind = body.kind;
            }
            if entry.motion != motion {
                motion.apply(rb);
                entry.motion = motion;
            }
            if body.kind == BodyKind::Kinematic {
                rb.set_next_kinematic_position(at);
            } else if changed(rb.position(), &at) {
                rb.set_position(at, true);
            }
            if body.kind == BodyKind::Dynamic {
                if !body.velocity.abs_diff_eq(entry.velocity, EPS) {
                    rb.set_linvel(rv(body.velocity), true);
                }
                if (body.angular_velocity - entry.angular_velocity).abs() > EPS {
                    rb.set_angvel(body.angular_velocity, true);
                }
            }
            // Queries see edited kinematic poses immediately, but the solver must still see their full motion
            // from the previous tick. Restore the real starting pose before advancing the simulation.
            let co = &mut self.world.colliders[entry.collider];
            let co_pose = if stepping { *rb.position() } else { at };
            if co.position() != &co_pose {
                co.set_position(co_pose);
            }
        }
        Ok(())
    }

    fn sync_joints(&mut self, world: &mut World) {
        let dead: Vec<_> = world
            .physics2d()
            .joints()
            .filter_map(|(id, j)| (!self.entries.contains_key(&j.a) || !self.entries.contains_key(&j.b)).then_some(id))
            .collect();
        for id in dead {
            world.physics2d_mut().remove_joint(id);
        }
        let joints: BTreeMap<_, _> = world.physics2d().joints().collect();
        self.joints.retain(|id, (handle, old)| {
            if joints.get(id).is_some_and(|next| *next == old) && self.world.impulse_joints.get(*handle).is_some() {
                true
            } else {
                self.world.impulse_joints.remove(*handle, true);
                false
            }
        });
        for (id, joint) in joints {
            self.joints.entry(id).or_insert_with(|| {
                let handle = self.world.insert_impulse_joint(self.entries[&joint.a].body, self.entries[&joint.b].body, joint_data(joint));
                (handle, *joint)
            });
        }
    }

    fn object(&self, h: ColliderHandle) -> Option<ObjectId> {
        self.world.colliders.get(h).map(|c| ObjectId::from_bits(c.user_data as u64))
    }

    fn filter<'a>(opts: &QueryOptions, predicate: &'a impl Fn(ColliderHandle, &Collider) -> bool) -> QueryFilter<'a> {
        let filter = QueryFilter::default().predicate(predicate);
        if opts.sensors { filter } else { filter.exclude_sensors() }
    }

    fn predicate(&self, opts: &QueryOptions) -> impl Fn(ColliderHandle, &Collider) -> bool + use<> {
        let layers = (!opts.layers.is_empty()).then(|| opts.layers.iter().fold(Group::NONE, |bits, l| bits | self.layers.bit(l)));
        let ignore = opts.ignore.map(ObjectId::to_bits).map(u128::from);
        move |_, c| Some(c.user_data) != ignore && layers.is_none_or(|mask| c.collision_groups().memberships.intersects(mask))
    }

    fn record_contacts(&mut self, world: &mut World) {
        let pair = |a, b| {
            let (a, b) = (self.object(a)?, self.object(b)?);
            Some(if a < b { (a, b) } else { (b, a) })
        };
        let solids = self
            .world
            .contact_pairs()
            .filter(|c| c.has_any_active_contact())
            .filter_map(|c| pair(c.collider1, c.collider2).map(|p| (p, false)));
        let sensors = self.world.intersection_pairs().filter_map(
            |(a, _, b, _, intersects)| {
                if intersects { pair(a, b).map(|p| (p, true)) } else { None }
            },
        );
        let now: BTreeMap<_, _> = solids.chain(sensors).collect();
        let frame = world.time.frame;
        for (&(a, b), &sensor) in &self.contacts {
            if now.get(&(a, b)) != Some(&sensor) && world.scene.contains(a) && world.scene.contains(b) {
                world.physics2d_mut().record(frame, Collision { a, b, started: false, sensor, speed: 0.0 });
            }
        }
        for (&(a, b), &sensor) in &now {
            if self.contacts.get(&(a, b)) != Some(&sensor) {
                let speed = self.entries[&a].before.distance(self.entries[&b].before);
                world.physics2d_mut().record(frame, Collision { a, b, started: true, sensor, speed });
            }
        }
        self.contacts = now;
    }
}

impl PhysicsBackend2d for RapierBackend2d {
    fn step(&mut self, world: &mut World, dt: f32) {
        self.world.gravity = rv(world.physics2d().gravity);
        self.world.integration_parameters.dt = dt;
        if let Err(e) = self.sync_bodies(world, true) {
            self.error = Some(e);
            return;
        }
        self.sync_joints(world);
        if self.entries.is_empty() {
            self.record_contacts(world);
            return;
        }
        let inv_dt = self.world.integration_parameters.inv_dt();
        for (&id, e) in &mut self.entries {
            let b = world.scene[id].body2d.as_mut().expect("synced body");
            let rb = &mut self.world.bodies[e.body];
            if b.kind == BodyKind::Dynamic {
                rb.reset_forces(false);
                rb.apply_impulse(rv(b.impulse), b.impulse != Vec2::ZERO);
                rb.apply_torque_impulse(b.torque_impulse, b.torque_impulse != 0.0);
                rb.add_force(rv(b.force), b.force != Vec2::ZERO);
            }
            e.before = match b.kind {
                BodyKind::Static => Vec2::ZERO,
                BodyKind::Dynamic => sv(rb.linvel()),
                BodyKind::Kinematic => {
                    // Rapier measures linear velocity at the centre of mass, which can move
                    // even when an off-centre collider rotates around a stationary pivot.
                    let centre = rb.local_center_of_mass();
                    sv(*rb.next_position() * centre - *rb.position() * centre) * inv_dt
                }
            };
            b.impulse = Vec2::ZERO;
            b.torque_impulse = 0.0;
            b.force = Vec2::ZERO;
        }
        self.world.step();
        self.record_contacts(world);

        // A simulated child has its own world pose, even if its parent moved in the same step.
        let mut dynamic = Vec::new();
        for (&id, e) in &mut self.entries {
            if e.kind == BodyKind::Static {
                continue;
            }
            let rb = &self.world.bodies[e.body];
            e.velocity = sv(rb.linvel());
            e.angular_velocity = rb.angvel();
            let b = world.scene[id].body2d.as_mut().expect("synced body");
            b.velocity = e.velocity;
            b.angular_velocity = e.angular_velocity;
            if e.kind == BodyKind::Dynamic {
                let mut depth = 0;
                let mut parent = world.scene[id].parent();
                while let Some(p) = parent {
                    depth += 1;
                    parent = world.scene[p].parent();
                }
                dynamic.push((depth, id, *rb.position()));
            }
        }
        dynamic.sort_by_key(|&(depth, id, _)| (depth, id));
        for (_, id, next) in dynamic {
            let (p, a) = physics2d::world_pose(&world.scene, id);
            if changed(&pose(p, a), &next) {
                physics2d::set_world_pose(&mut world.scene, id, sv(next.translation), next.rotation.angle());
            }
        }
    }

    fn sync(&mut self, world: &World) {
        if let Err(e) = self.sync_bodies(world, false) {
            self.error = Some(e);
            return;
        }
        for e in self.entries.values() {
            let c = &self.world.colliders[e.collider];
            self.world.broad_phase.set_aabb(&self.world.integration_parameters, e.collider, c.compute_aabb());
        }
    }

    fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    fn clear(&mut self) {
        *self = Self::new();
    }

    fn raycast(&self, origin: Vec2, dir: Vec2, max: f32, opts: &QueryOptions) -> Option<Hit2d> {
        let dir = dir.normalize_or_zero();
        let predicate = self.predicate(opts);
        let (h, hit) = self.world.cast_ray_and_get_normal(&Ray::new(rv(origin), rv(dir)), max, true, Self::filter(opts, &predicate))?;
        Some(Hit2d {
            object: self.object(h)?,
            point: origin + dir * hit.time_of_impact,
            normal: sv(hit.normal),
            distance: hit.time_of_impact,
        })
    }

    fn raycast_all(&self, origin: Vec2, dir: Vec2, max: f32, opts: &QueryOptions) -> Vec<Hit2d> {
        let dir = dir.normalize_or_zero();
        let predicate = self.predicate(opts);
        let mut out: Vec<_> = self
            .world
            .intersect_ray(Ray::new(rv(origin), rv(dir)), max, true, Self::filter(opts, &predicate))
            .filter_map(|(h, _, hit)| {
                Some(Hit2d {
                    object: self.object(h)?,
                    point: origin + dir * hit.time_of_impact,
                    normal: sv(hit.normal),
                    distance: hit.time_of_impact,
                })
            })
            .collect();
        out.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.object.cmp(&b.object)));
        out
    }

    fn overlap(&self, spec: Shape2d, at: Vec2, angle: f32, opts: &QueryOptions) -> Vec<ObjectId> {
        let shape = shape(spec);
        let predicate = self.predicate(opts);
        let mut out: Vec<_> = self
            .world
            .intersect_shape(pose(at, angle), &*shape, Self::filter(opts, &predicate))
            .filter_map(|(h, _)| self.object(h))
            .collect();
        out.sort();
        out
    }

    fn sweep(&self, spec: Shape2d, at: Vec2, angle: f32, dir: Vec2, max: f32, opts: &QueryOptions) -> Option<Hit2d> {
        let predicate = self.predicate(opts);
        let options = rapier2d::parry::query::ShapeCastOptions { max_time_of_impact: max, ..Default::default() };
        let (h, hit) =
            self.world.cast_shape(&pose(at, angle), rv(dir.normalize_or_zero()), &*shape(spec), options, Self::filter(opts, &predicate))?;
        Some(Hit2d { object: self.object(h)?, point: sv(hit.witness1), normal: sv(hit.normal1), distance: hit.time_of_impact })
    }

    fn move_character(&self, id: ObjectId, at: (Vec2, f32), delta: Vec2, dt: f32, opts: &CharacterConfig2d) -> Option<CharacterMove2d> {
        let e = self.entries.get(&id)?;
        if e.kind != BodyKind::Kinematic || e.settings.sensor {
            return None;
        }
        let c = &self.world.colliders[e.collider];
        let queries = self
            .world
            .query_pipeline_with_filter(QueryFilter::default().exclude_sensors().exclude_rigid_body(e.body).groups(c.collision_groups()));
        let controller = KinematicCharacterController {
            up: rv(opts.up.normalize()),
            autostep: (opts.step_height > 0.0).then_some(CharacterAutostep {
                max_height: CharacterLength::Absolute(opts.step_height),
                min_width: CharacterLength::Absolute(opts.step_width),
                include_dynamic_bodies: opts.include_dynamic,
            }),
            snap_to_ground: (opts.snap > 0.0).then_some(CharacterLength::Absolute(opts.snap)),
            max_slope_climb_angle: opts.max_slope,
            min_slope_slide_angle: opts.slide_slope,
            slide: opts.slide,
            ..Default::default()
        };
        let m = controller.move_shape(dt, &queries, c.shape(), &pose(at.0, at.1), rv(delta), |_| {});
        Some(CharacterMove2d { translation: sv(m.translation), grounded: m.grounded })
    }
}

fn joint_data(j: &Joint2d) -> GenericJoint {
    let frames = |mask| {
        GenericJointBuilder::new(mask)
            .local_frame1(pose(j.frame_a.0, j.frame_a.1))
            .local_frame2(pose(j.frame_b.0, j.frame_b.1))
            .contacts_enabled(j.collide)
    };
    let motor = |mask, axis, limits: Option<[f32; 2]>| {
        let mut builder = frames(mask);
        if let Some(limits) = limits {
            builder = builder.limits(axis, limits);
        }
        if let Some(m) = j.motor {
            builder = builder.motor_velocity(axis, m.speed, 60.0).motor_max_force(axis, m.force);
        }
        builder.build()
    };
    match j.kind {
        JointKind::Fixed => frames(JointAxesMask::LOCKED_FIXED_AXES).build(),
        JointKind::Hinge { limits } => motor(JointAxesMask::LOCKED_REVOLUTE_AXES, JointAxis::AngX, limits),
        JointKind::Ball => motor(JointAxesMask::LOCKED_REVOLUTE_AXES, JointAxis::AngX, None),
        // In 2D only the twist around the bone axis exists; swing would leave the plane.
        JointKind::Cone { limits, motor } => {
            let twist = limits.twist.clamp(0.0, std::f32::consts::PI);
            let mut b = frames(JointAxesMask::LOCKED_REVOLUTE_AXES).limits(JointAxis::AngX, [-twist, twist]);
            if let Some(m) = motor {
                b = b.motor_position(JointAxis::AngX, 0.0, m.stiffness, m.damping).motor_max_force(JointAxis::AngX, m.max_force);
            }
            b.build()
        }
        JointKind::Slider { limits } => motor(JointAxesMask::LOCKED_PRISMATIC_AXES, JointAxis::LinX, limits),
        JointKind::Rope { length } => RopeJointBuilder::new(length)
            .local_anchor1(rv(j.frame_a.0))
            .local_anchor2(rv(j.frame_b.0))
            .contacts_enabled(j.collide)
            .build()
            .into(),
        JointKind::Spring { length, stiffness, damping } => SpringJointBuilder::new(length, stiffness, damping)
            .local_anchor1(rv(j.frame_a.0))
            .local_anchor2(rv(j.frame_b.0))
            .contacts_enabled(j.collide)
            .build()
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncing_gaps_and_reused_slots_preserves_surviving_solver_handles() {
        let mut world = World::new();
        let [added, left, old, right, invalid] = std::array::from_fn(|_| world.spawn_empty());
        for id in [left, old, right, invalid] {
            world.scene[id].body2d = Some(Body2d::default());
        }
        let mut backend = RapierBackend2d::new();
        backend.sync_bodies(&world, false).unwrap();
        let handles = [left, right].map(|id| backend.entries[&id].body);

        world.scene[added].body2d = Some(Body2d::default());
        assert!(world.destroy_object(old));
        let fresh = world.spawn_empty();
        assert_eq!(fresh.index(), old.index());
        world.scene[fresh].body2d = Some(Body2d::default());
        world.scene[invalid].transform.position.x = f32::NAN;
        backend.sync_bodies(&world, false).unwrap();
        assert_eq!(backend.entries.keys().copied().collect::<Vec<_>>(), [added, left, fresh, right]);
        assert_eq!([left, right].map(|id| backend.entries[&id].body), handles);
    }

    #[test]
    fn planar_queries_see_teleports_and_same_slot_replacements_without_a_step() {
        let mut world = World::new();
        world.physics2d_mut().set_backend(Box::new(RapierBackend2d::new()));
        let body = world.spawn_empty();
        world.scene[body].body2d = Some(Body2d::new(BodyKind::Static));
        let query = |world: &mut World| {
            physics2d::sync(world).unwrap();
            world.physics2d().raycast(Vec2::new(-2.0, 0.0), Vec2::X, 4.0, &QueryOptions::default()).map(|hit| hit.object)
        };
        assert_eq!(query(&mut world), Some(body));
        assert_eq!(query(&mut world), Some(body));
        world.scene[body].transform.position.y = 5.0;
        assert_eq!(query(&mut world), None);
        world.destroy_object(body);
        let next = world.spawn_empty();
        assert_eq!(body.index(), next.index());
        world.scene[next].body2d = Some(Body2d::new(BodyKind::Static));
        assert_eq!(query(&mut world), Some(next));
        // A live object's components can change without a destruction event or a fixed step.
        world.scene[next].body = Some(spark_core::Body::fixed());
        assert_eq!(query(&mut world), None);
        world.scene[next].body = None;
        assert_eq!(query(&mut world), Some(next));
        world.scene[next].body2d = None;
        assert_eq!(query(&mut world), None);
        world.scene[next].body2d = Some(Body2d::new(BodyKind::Static));
        world.physics2d_mut().clear();
        assert_eq!(query(&mut world), Some(next));
    }
}

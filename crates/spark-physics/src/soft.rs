//! Soft bodies: `spark_core::soft` made of rapier's particles. A solid is a mesh of tetrahedra around the drawn mesh,
//! which hangs in it; a shell is the drawn mesh itself, every corner a particle.

use std::collections::{BTreeMap, HashMap};

use rapier3d::prelude as rp;
use rapier3d::prelude::{
    ActiveEvents, ColliderBuilder, PhysicsWorld, SoftBodyBuilder, SoftBodyHandle, SoftBodyMaterial, SpringCoefficients,
};
use spark_core::mesh::Vertex;
use spark_core::physics::{Pull, Water, WaterEvent};
use spark_core::soft::{self, SoftBody, SoftCommand, SoftKind, SoftState};
use spark_core::{MeshId, ObjectId, Quat, Vec3, World};

use super::{InteractionGroups, WATER_DRY_EPSILON, pose, rv, sq, sv, water_at};

/// A mesh with more triangles than this meets the world through its tetrahedra, which stand out a little.
const FINE_CONTACT_TRIANGLES: usize = 6000;
/// A step whose substeps are cut for water or joints still holds a soft body together.
const EXTRA_SUBSTEPS: usize = 2;
/// Passes over the constraints in a substep on top of the usual one. More of them only make a stiff body stiffer.
const EXTRA_PASSES: usize = 1;

/// A body whose middle moves slower than this, in m/s, for as many steps lies still, whatever single points of it tremble.
const CALM_SPEED: f32 = 0.01;
const CALM_STEPS: u32 = 60;

/// A held particle.
struct Held {
    particle: usize,
    /// The object it hangs on, and where; `None` = the place it was at.
    to: Option<(ObjectId, Vec3)>,
}

pub(super) struct Soft {
    pub handle: SoftBodyHandle,
    spec: SoftBody,
    rest: MeshId,
    scale: Vec3,
    /// From the frame of the particles to the one of the object.
    offset: rp::Pose,
    /// Where the object was put after the last step, in its parent.
    placed: (Vec3, Quat),
    /// The vertices as they were made, the welded corner of each, and its normal group.
    vertices: Vec<Vertex>,
    corners: Vec<u32>,
    groups: Vec<u32>,
    normals: Vec<Vec3>,
    indices: Vec<u32>,
    held: Vec<Held>,
    slept: bool,
    calm: u32,
    pull: Pull,
    wet: f32,
    water: u64,
    /// Of the particles, 0 when they hold none, and of the drawn mesh.
    volume: f32,
    displaces: f32,
}

#[derive(Default)]
pub(super) struct Softs {
    pub entries: BTreeMap<ObjectId, Soft>,
    /// What could not be made, so that it is said once.
    failed: BTreeMap<ObjectId, (SoftBody, MeshId)>,
}

fn material(spec: &SoftBody) -> SoftBodyMaterial {
    let spring = SpringCoefficients::new(spec.stiffness, spec.damping);
    let mut m = SoftBodyMaterial::uniform(spring);
    // What keeps the volume is stiffer than what keeps the shape: a jelly is pressed flat, not small.
    m.volume_softness = SpringCoefficients::new((spec.stiffness * 4.0).max(30.0), spec.damping.max(0.5));
    if spec.kind == SoftKind::Shell {
        // Rubber hardly stretches, but folds easily.
        m.edge_softness = SpringCoefficients::new(spec.stiffness * 3.0, spec.damping);
        m.shape_matching_softness = SpringCoefficients::new(spec.stiffness * 0.5, spec.damping);
    }
    // The last tremble dies away, so that the body can fall asleep.
    m.deformation_damping = 0.5;
    if spec.plastic > 0.0 {
        m.edge_plastic_yield = spec.plastic;
        m.edge_plastic_creep = 20.0;
        m.edge_plastic_max = 0.8;
    }
    m
}

/// Sums the normals of the triangles into the groups.
fn group_normals(points: &[Vec3], indices: &[u32], groups: &[u32], count: usize) -> Vec<Vec3> {
    let mut out = vec![Vec3::ZERO; count];
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| points[i as usize]);
        let n = (b - a).cross(c - a);
        let mut own = t.map(|i| groups[i as usize]);
        own.sort_unstable();
        for (k, g) in own.iter().enumerate() {
            if k == 0 || own[k - 1] != *g {
                out[*g as usize] += n;
            }
        }
    }
    out.iter().map(|n| n.normalize_or_zero()).collect()
}

impl Softs {
    pub fn object_body(&self, world: &PhysicsWorld, id: ObjectId) -> Option<rp::RigidBodyHandle> {
        self.entries.get(&id).and_then(|e| world.soft_bodies.get(e.handle)).map(|b| b.root_body())
    }

    fn remove(&mut self, physics: &mut PhysicsWorld, id: ObjectId) {
        if let Some(e) = self.entries.remove(&id) {
            physics.remove_soft_body(e.handle);
        }
    }

    /// Makes, changes and drops soft bodies as the scene says. `groups` gives the collision groups of a layer, `body` the
    /// rigid body of an object.
    pub fn sync(
        &mut self,
        physics: &mut PhysicsWorld,
        world: &mut World,
        mut groups: impl FnMut(&str) -> Result<InteractionGroups, String>,
        body: impl Fn(ObjectId) -> Option<rp::RigidBodyHandle>,
    ) -> Result<(), String> {
        let live: Vec<ObjectId> = world.scene.soft_objects();
        let gone: Vec<ObjectId> = self.entries.keys().filter(|id| live.binary_search(id).is_err()).copied().collect();
        for id in gone {
            self.remove(physics, id);
            soft::uninstall(world, id);
        }
        self.failed.retain(|id, _| live.binary_search(id).is_ok());
        let commands = world.physics_mut().soft.take_commands();
        for (id, command) in &commands {
            if *command == SoftCommand::Reset {
                self.remove(physics, *id);
                self.failed.remove(id);
            }
        }
        for &id in &live {
            let Some(o) = world.scene.get(id) else { continue };
            let (Some(spec), Some(mesh)) = (o.soft_body.clone(), o.mesh) else { continue };
            let placed = (o.transform.position, o.transform.rotation);
            let rest = world.assets.rest_mesh(mesh);
            let (scale, rot, pos) = world.scene.world_parts(id);
            let stale = self.entries.get(&id).is_none_or(|e| {
                e.rest != rest
                    || rest == mesh
                    || e.spec.rebuilds(&spec)
                    || (e.scale - scale).abs().max_element() > 1e-3 * scale.max_element()
            });
            let layer = groups(&spec.layer)?;
            if stale {
                if self.failed.get(&id).is_some_and(|f| f.0 == spec && f.1 == rest) {
                    continue;
                }
                self.remove(physics, id);
                match Soft::new(physics, world, id, spec.clone(), layer, &body) {
                    Ok(e) => {
                        self.entries.insert(id, e);
                    }
                    Err(e) => {
                        log::error!("soft body of '{}': {e}", world.scene[id].name);
                        self.failed.insert(id, (spec, rest));
                    }
                }
                continue;
            }
            let Some(e) = self.entries.get_mut(&id) else { continue };
            let Some(b) = physics.soft_bodies.get_mut(e.handle) else { continue };
            if e.spec != spec {
                b.set_material(material(&spec));
                b.set_volume_factor(if spec.kind == SoftKind::Shell { spec.pressure } else { 1.0 });
                b.wake_up();
                e.spec = spec;
            }
            for collider in b.meshes().map(|m| m.collider()) {
                if let Some(c) = physics.colliders.get_mut(collider)
                    && (c.collision_groups() != layer || c.friction() != e.spec.friction || c.restitution() != e.spec.bounciness)
                {
                    c.set_collision_groups(layer);
                    c.set_friction(e.spec.friction);
                    c.set_restitution(e.spec.bounciness);
                }
            }
            // Somebody else moved the object: the whole body goes along as it is.
            if placed != e.placed
                && let Some(root) = physics.bodies.get(b.root_body())
            {
                let to = pose(pos, rot) * (*root.position() * e.offset).inverse();
                for i in 0..b.num_particles() {
                    let at = to.transform_point(b.particle_position(i));
                    b.set_particle_position(i, at);
                }
                b.wake_up();
                e.placed = placed;
            }
        }
        for (id, command) in commands {
            if let Some(e) = self.entries.get_mut(&id) {
                e.obey(physics, world, command, &body);
            }
        }
        Ok(())
    }

    /// Water, zones, and the points that are held. Before the step.
    pub fn push(&mut self, physics: &mut PhysicsWorld, world: &mut World, pulls: &mut BTreeMap<ObjectId, Pull>, dt: f32) {
        let time = world.physics().water_time();
        let gravity = world.physics().gravity;
        let waters: Vec<(u64, Water)> = world.physics().waters().map(|(id, w)| (id, *w)).collect();
        let mut events = Vec::new();
        for (&id, e) in &mut self.entries {
            let Some(b) = physics.soft_bodies.get_mut(e.handle) else { continue };
            b.reset_forces(false);
            for held in &e.held {
                if let Some((to, local)) = held.to
                    && world.scene.contains(to)
                {
                    let at = rv(world.scene.world_matrix(to).transform_point3(local));
                    if at.distance_squared(b.particle_position(held.particle)) > 1e-10 {
                        b.set_particle_kinematic_target(held.particle, at);
                        b.wake_up();
                    }
                }
            }
            let count = b.num_particles().max(1) as f32;
            let share = b.mass() / count;
            let pull = pulls.remove(&id).unwrap_or_default();
            let changed = pull != e.pull;
            e.pull = pull;
            if e.pull != Pull::default() {
                let extra = e.pull.gravity.map_or(Vec3::ZERO, |g| (g.1 - gravity) * e.spec.gravity_scale);
                for i in 0..b.num_particles() {
                    let push = extra + e.pull.push(sv(b.particle_velocity(i)), dt);
                    b.add_particle_force(i, rv(push * share), changed);
                }
            }
            let mut wet = 0.0;
            let mut water_id = 0;
            if !waters.is_empty() {
                let squeezed = if e.volume > 0.0 { b.volume().abs() / e.volume } else { 1.0 };
                let volume = e.displaces * squeezed / count;
                let height = volume.cbrt();
                let (mut drag, mut flow) = (0.0, Vec3::ZERO);
                for i in 0..b.num_particles() {
                    let at = sv(b.particle_position(i));
                    let Some((n, surface)) = water_at(&waters, at, height * 0.5, time) else { continue };
                    let part = ((surface - (at.y - height * 0.5)) / height.max(1e-6)).clamp(0.0, 1.0);
                    let (water_of, water) = &waters[n];
                    wet += part;
                    water_id = *water_of;
                    drag += water.drag * part;
                    flow += water.flow * part;
                    b.add_particle_force(i, rv(-gravity * (water.density * volume * part)), true);
                }
                // The drag is a rate, as for rigid bodies: whatever is wet is held back whole.
                if wet > 0.0 {
                    let (rate, flow) = ((1.0 - (-drag / wet * dt).exp()) / dt, flow / wet);
                    for i in 0..b.num_particles() {
                        b.add_particle_force(i, rv((flow - sv(b.particle_velocity(i))) * (rate * share)), true);
                    }
                }
            }
            let wet = wet / count;
            let (was, is) = (e.wet > WATER_DRY_EPSILON, wet > WATER_DRY_EPSILON);
            if was != is {
                events.push(WaterEvent { object: id, water: if is { water_id } else { e.water }, entered: is });
            }
            (e.wet, e.water) = (wet, water_id);
        }
        for event in events {
            world.physics_mut().push_water_event(event);
        }
    }

    /// Puts the objects and their meshes where the particles went. After the step.
    pub fn write_back(&mut self, physics: &mut PhysicsWorld, world: &mut World) {
        let mut broken = Vec::new();
        for (&id, e) in &mut self.entries {
            let Some(b) = physics.soft_bodies.get(e.handle) else { continue };
            let resting = b.is_sleeping();
            if resting && e.slept {
                continue;
            }
            e.slept = resting;
            let frame = physics.bodies.get(b.root_body()).map(|rb| *rb.position() * e.offset);
            let Some(at) = frame.filter(|p| p.translation.is_finite() && p.rotation.is_finite() && b.center_of_mass().is_finite()) else {
                broken.push(id);
                continue;
            };
            place(world, id, sv(at.translation), sq(at.rotation));
            e.placed = (world.scene[id].transform.position, world.scene[id].transform.rotation);
            let to_local = world.scene.world_matrix(id).inverse();
            let points: Vec<Vec3> = match b.meshes().find(|m| m.is_skinned()) {
                Some(mesh) => mesh.vertices().iter().map(|&p| to_local.transform_point3(sv(p))).collect(),
                None => b.particle_positions().map(|p| to_local.transform_point3(sv(p))).collect(),
            };
            soft::publish(world, id, e.bent(&points));
            let mass = b.mass().max(f32::MIN_POSITIVE);
            let velocity = b.particles().iter().fold(Vec3::ZERO, |v, p| v + sv(p.velocity()) * p.mass()) / mass;
            let volume = if e.volume > 0.0 { b.volume().abs() / e.volume } else { 1.0 };
            let still = velocity.length() < CALM_SPEED;
            e.calm = if still && !resting { e.calm + 1 } else { 0 };
            if e.calm > CALM_STEPS
                && let Some(root) = physics.bodies.get_mut(b.root_body())
            {
                root.sleep();
                e.calm = 0;
            }
            world.physics_mut().soft.set_state(id, SoftState { volume, velocity, resting });
        }
        // Torn apart by numbers that are none: it starts again.
        for id in broken {
            self.remove(physics, id);
        }
    }

    pub fn shift(&mut self, physics: &mut PhysicsWorld, by: Vec3) {
        for e in self.entries.values_mut() {
            e.placed.0 += by;
            if let Some(b) = physics.soft_bodies.get_mut(e.handle) {
                for i in 0..b.num_particles() {
                    let at = b.particle_position(i) + rv(by);
                    b.set_particle_position(i, at);
                }
            }
        }
    }
}

/// Moves an object to a place in the world; its scale stays.
fn place(world: &mut World, id: ObjectId, pos: Vec3, rot: Quat) {
    let (pos, rot) = match world.scene[id].parent() {
        None => (pos, rot),
        Some(p) => {
            (world.scene.world_matrix(p).inverse().transform_point3(pos), (world.scene.rigid_rotation(p).conjugate() * rot).normalize())
        }
    };
    if pos.is_finite() && rot.is_finite() {
        let t = &mut world.scene[id].transform;
        (t.position, t.rotation) = (pos, rot);
    }
}

impl Soft {
    fn new(
        physics: &mut PhysicsWorld,
        world: &mut World,
        id: ObjectId,
        spec: SoftBody,
        groups: InteractionGroups,
        body: &impl Fn(ObjectId) -> Option<rp::RigidBodyHandle>,
    ) -> Result<Self, String> {
        let rest = world.scene[id].mesh.map(|m| world.assets.rest_mesh(m)).ok_or("it has no mesh")?;
        let mesh = world.assets.mesh(rest).ok_or("the mesh is not loaded")?;
        soft::check(mesh, spec.kind)?;
        let (scale, rot, pos) = world.scene.world_parts(id);
        let longest = (mesh.bounds().size() * scale.abs()).max_element();
        let cell = longest / spec.detail.clamp(1, 32) as f32;
        let mesh = soft::tessellate(mesh, scale, cell, soft::MAX_SHELL_TRIANGLES);
        let (vertices, indices, size) = (mesh.vertices.clone(), mesh.indices.clone(), mesh.bounds().size());
        let matrix = world.scene.world_matrix(id);
        let local = |v: &Vertex| Vec3::from_array(v.position);
        let (corners, count) = spark_core::destruction::weld(vertices.iter().map(local), size.max_element() * 4e-5);
        let mut points = vec![Vec3::ZERO; count];
        for (v, &c) in vertices.iter().zip(&corners) {
            points[c as usize] = matrix.transform_point3(local(v));
        }
        if !points.iter().all(|p| p.is_finite()) {
            return Err("the object is scaled to nothing".into());
        }
        // A mirrored object turns its triangles inside out.
        let mirrored = matrix.determinant() < 0.0;
        let faces: Vec<[u32; 3]> = indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| t.map(|i| corners[i as usize]))
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0])
            .map(|t| if mirrored { [t[0], t[2], t[1]] } else { t })
            .collect();
        let holds: f32 = faces.iter().map(|t| t.map(|i| points[i as usize] - pos)).map(|[a, b, c]| a.dot(b.cross(c)) / 6.0).sum();
        let own: Vec<rp::Vector> = points.iter().map(|&p| rv(p)).collect();
        let mut builder = match spec.kind {
            SoftKind::Solid => {
                let solid = SoftBodyBuilder::volumetric(&own, &faces, cell).ok_or("the mesh holds no volume")?;
                let fine = faces.len() <= FINE_CONTACT_TRIANGLES;
                solid.skin(own, faces).skin_collision(fine).particle_radius(cell * if fine { 0.05 } else { 0.01 })
            }
            SoftKind::Shell => {
                let shell = SoftBodyBuilder::trimesh(own, faces).ok_or("the mesh has no triangles")?;
                shell.volume_preservation(true).volume_factor(spec.pressure).particle_radius(longest * 0.01)
            }
        };
        let template = ColliderBuilder::ball(1.0)
            .friction(spec.friction)
            .restitution(spec.bounciness)
            .collision_groups(groups)
            .active_events(ActiveEvents::COLLISION_EVENTS)
            .user_data(u128::from(id.to_bits()));
        builder = builder
            .material(material(&spec))
            .mass(spec.mass)
            .self_contacts(spec.self_collide)
            .gravity_scale(spec.gravity_scale)
            .linear_damping(spec.drag)
            .additional_solver_iterations(EXTRA_SUBSTEPS)
            .additional_pgs_iterations(EXTRA_PASSES)
            .surface_collider(template)
            .user_data(u128::from(id.to_bits()));
        let handle = physics.insert_soft_body(builder);
        let b = physics.soft_bodies.get(handle).ok_or("it could not be made")?;
        let volume = if b.volume_preservation_enabled() || spec.kind == SoftKind::Solid { b.volume().abs() } else { 0.0 };
        let frame = physics.bodies.get(b.root_body()).map(|rb| *rb.position()).unwrap_or_default();

        // Corners that share a place and a normal turn together, so hard edges stay hard.
        let mut seen: HashMap<(u32, [i32; 3]), u32> = HashMap::new();
        let mut group = |v: &Vertex, c: u32| {
            let next = seen.len() as u32;
            *seen.entry((c, v.normal.map(|n| (n * 512.0).round() as i32))).or_insert(next)
        };
        let vertex_groups: Vec<u32> = vertices.iter().zip(&corners).map(|(v, &c)| group(v, c)).collect();
        let at: Vec<Vec3> = vertices.iter().map(local).collect();
        let normals = group_normals(&at, &indices, &vertex_groups, seen.len());
        soft::install(world, id, rest, mesh);
        let t = world.scene[id].transform;
        let mut out = Self {
            handle,
            rest,
            scale,
            offset: frame.inverse() * pose(pos, rot),
            placed: (t.position, t.rotation),
            vertices,
            corners,
            groups: vertex_groups,
            normals,
            indices,
            held: Vec::new(),
            slept: false,
            calm: 0,
            pull: Pull::default(),
            wet: 0.0,
            water: 0,
            volume,
            displaces: holds.abs(),
            spec,
        };
        // Pins of the component hang on the nearest body above.
        let mut above = world.scene[id].parent();
        let owner = loop {
            match above {
                Some(p) if world.scene[p].body.is_none() => above = world.scene[p].parent(),
                other => break other.or(world.scene[id].parent()),
            }
        };
        let grow = scale.abs().max_element();
        for pin in out.spec.pins.clone() {
            out.pin(physics, world, matrix.transform_point3(pin.point), pin.radius * grow, owner, body);
        }
        Ok(out)
    }

    /// The nearest particle is held in any case.
    fn pin(
        &mut self,
        physics: &mut PhysicsWorld,
        world: &World,
        point: Vec3,
        radius: f32,
        to: Option<ObjectId>,
        body: &impl Fn(ObjectId) -> Option<rp::RigidBodyHandle>,
    ) {
        let Some(b) = physics.soft_bodies.get_mut(self.handle) else { return };
        let away: Vec<f32> = b.particle_positions().map(|p| sv(p).distance(point)).collect();
        let nearest = away.iter().copied().fold(f32::INFINITY, f32::min);
        // A dynamic body feels what hangs on it; anything else only leads.
        let rigid = to.filter(|&t| world.scene[t].body.as_ref().is_some_and(|b| b.kind == spark_core::BodyKind::Dynamic)).and_then(body);
        for (i, _) in away.iter().enumerate().filter(|(_, d)| **d <= radius.max(nearest)) {
            if let Some(rigid) = rigid {
                b.attach_particle(i, rigid, &physics.bodies);
                continue;
            }
            b.set_particle_pinned(i, true);
            let local = |t: ObjectId| world.scene.world_matrix(t).inverse().transform_point3(sv(b.particle_position(i)));
            self.held.push(Held { particle: i, to: to.map(|t| (t, local(t))) });
        }
        b.wake_up();
    }

    fn obey(
        &mut self,
        physics: &mut PhysicsWorld,
        world: &World,
        command: SoftCommand,
        body: &impl Fn(ObjectId) -> Option<rp::RigidBodyHandle>,
    ) {
        if let SoftCommand::Pin { point, radius, to } = command {
            if to.is_none_or(|t| world.scene.contains(t)) {
                self.pin(physics, world, point, radius, to, body);
            }
            return;
        }
        let Some(b) = physics.soft_bodies.get_mut(self.handle) else { return };
        let mass = b.mass().max(f32::MIN_POSITIVE);
        match command {
            SoftCommand::Push { impulse, at: None } => b.apply_impulse(rv(impulse / mass), true),
            SoftCommand::Push { impulse, at: Some((point, radius)) } => {
                // The near points share the whole push.
                let part = |p: Vec3| (1.0 - p.distance(point) / radius.max(1e-6)).max(0.0);
                let parts: Vec<f32> = b.particle_positions().map(|p| part(sv(p))).collect();
                let whole: f32 = parts.iter().sum();
                for (i, p) in parts.iter().enumerate().filter(|(_, p)| **p > 0.0) {
                    b.apply_particle_impulse(i, rv(impulse * (p / whole)), true);
                }
            }
            SoftCommand::Velocity(v) => {
                for i in 0..b.num_particles() {
                    b.set_particle_velocity(i, rv(v));
                }
                b.wake_up();
            }
            SoftCommand::Unpin => {
                for i in 0..b.num_particles() {
                    b.detach_particle(i);
                }
                for held in std::mem::take(&mut self.held) {
                    b.set_particle_pinned(held.particle, false);
                }
                b.wake_up();
            }
            SoftCommand::Pin { .. } | SoftCommand::Reset => {}
        }
    }

    /// The drawn vertices when the welded corners are at `points`.
    fn bent(&self, points: &[Vec3]) -> Vec<Vertex> {
        let at: Vec<Vec3> = self.corners.iter().map(|&c| points.get(c as usize).copied().unwrap_or_default()).collect();
        let now = group_normals(&at, &self.indices, &self.groups, self.normals.len());
        let turns: Vec<Quat> = self
            .normals
            .iter()
            .zip(&now)
            .map(|(&a, &b)| if a == Vec3::ZERO || b == Vec3::ZERO { Quat::IDENTITY } else { Quat::from_rotation_arc(a, b) })
            .collect();
        let bend = |((v, &p), &g): ((&Vertex, &Vec3), &u32)| {
            let turn = turns[g as usize];
            let tangent = turn * Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
            Vertex {
                position: p.to_array(),
                normal: (turn * Vec3::from_array(v.normal)).to_array(),
                tangent: tangent.extend(v.tangent[3]).to_array(),
                ..*v
            }
        };
        self.vertices.iter().zip(&at).zip(&self.groups).map(bend).collect()
    }
}

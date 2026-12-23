//! Soft bodies: jelly, rubber, tyres and balloons. The physics backend moves the points; this is what an object says about
//! its softness, what a script asks of it, and the mesh it is drawn as.

use std::collections::BTreeMap;

use spark_reflect::{Reflect, ReflectEnum};

use crate::assets::MeshId;
use crate::mesh::Vertex;
use crate::scene::ObjectId;
use crate::world::World;
use crate::{Vec3, mesh::MeshData};

/// The most triangles a shell may have: every corner of it is a point of the simulation.
pub const MAX_SHELL_TRIANGLES: usize = 8000;

/// What holds the body in shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum SoftKind {
    /// Full of the same stuff: jelly, rubber, flesh.
    #[default]
    #[reflect(name = "solid")]
    Solid,
    /// A skin with air in it: a balloon, a ball, an airbag.
    #[reflect(name = "shell")]
    Shell,
}

/// Points of the body that are held in place.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct SoftPin {
    /// In the space of the object.
    #[reflect(unit = "m", step = 0.05)]
    pub point: Vec3,
    #[reflect(range = 0.0..=1000.0, clamp, unit = "m", step = 0.05)]
    pub radius: f32,
}

impl Default for SoftPin {
    fn default() -> Self {
        Self { point: Vec3::ZERO, radius: 0.25 }
    }
}

/// The `soft_body` component. It takes the place of a `body`.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SoftBody {
    pub kind: SoftKind,
    /// Cells along the longest side. More of them bend in finer folds and cost more.
    #[reflect(range = 1..=32, clamp)]
    pub detail: u32,
    #[reflect(range = 0.001..=1000000.0, clamp, unit = "kg", step = 0.1)]
    pub mass: f32,
    /// How quickly it springs back.
    #[reflect(range = 0.1..=120.0, clamp, unit = "Hz", step = 0.1)]
    pub stiffness: f32,
    /// 0 = wobbles on, 1 = comes back once.
    #[reflect(range = 0.0..=10.0, clamp, step = 0.05)]
    pub damping: f32,
    /// Air in a shell: 1 = as much as it was made with.
    #[reflect(range = 0.0..=10.0, clamp, step = 0.05)]
    pub pressure: f32,
    /// Stretch beyond which it stays bent, as a share of the length; 0 = always comes back.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub plastic: f32,
    #[reflect(range = 0.0..=10.0, clamp, step = 0.05)]
    pub friction: f32,
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub bounciness: f32,
    #[reflect(step = 0.1)]
    pub gravity_scale: f32,
    /// Share of the speed that the air takes, per second.
    #[reflect(range = 0.0..=100.0, clamp, step = 0.05)]
    pub drag: f32,
    /// Its folds do not go through one another.
    pub self_collide: bool,
    /// Collision layer; empty = default.
    pub layer: String,
    /// What is held: by the nearest body above the object, or by the world.
    pub pins: Vec<SoftPin>,
}

impl Default for SoftBody {
    fn default() -> Self {
        Self {
            kind: SoftKind::Solid,
            detail: 5,
            mass: 10.0,
            stiffness: 8.0,
            damping: 0.3,
            pressure: 1.0,
            plastic: 0.0,
            friction: 0.6,
            bounciness: 0.0,
            gravity_scale: 1.0,
            drag: 0.0,
            self_collide: false,
            layer: String::new(),
            pins: Vec::new(),
        }
    }
}

impl SoftBody {
    /// Whether going from `self` to `other` needs a new body instead of new settings.
    pub fn rebuilds(&self, other: &Self) -> bool {
        self.kind != other.kind
            || self.detail != other.detail
            || self.mass != other.mass
            || self.gravity_scale != other.gravity_scale
            || self.drag != other.drag
            || self.self_collide != other.self_collide
            || self.pins != other.pins
    }
}

/// How a soft body is doing, as of the last step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoftState {
    /// Its volume next to the one it was made with; 1 for an open mesh.
    pub volume: f32,
    pub velocity: Vec3,
    pub resting: bool,
}

impl Default for SoftState {
    fn default() -> Self {
        Self { volume: 1.0, velocity: Vec3::ZERO, resting: false }
    }
}

/// What a script asks of a soft body at the next step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SoftCommand {
    /// Pushes the points around `point`, less the farther they are; without a radius the whole body.
    Push {
        impulse: Vec3,
        at: Option<(Vec3, f32)>,
    },
    Velocity(Vec3),
    /// Holds the points around a place of the world, at an object or where they are.
    Pin {
        point: Vec3,
        radius: f32,
        to: Option<ObjectId>,
    },
    Unpin,
    /// Back to the shape it was made with.
    Reset,
}

/// The soft bodies of a world, on the side of the scene.
#[derive(Debug, Default)]
pub struct SoftBodies {
    states: BTreeMap<ObjectId, SoftState>,
    commands: Vec<(ObjectId, SoftCommand)>,
}

impl SoftBodies {
    pub fn state(&self, id: ObjectId) -> SoftState {
        self.states.get(&id).copied().unwrap_or_default()
    }

    pub fn command(&mut self, id: ObjectId, command: SoftCommand) {
        self.commands.push((id, command));
    }

    /// For the backend: what was asked since the last step.
    pub fn take_commands(&mut self) -> Vec<(ObjectId, SoftCommand)> {
        std::mem::take(&mut self.commands)
    }

    /// For the backend, after a step.
    pub fn set_state(&mut self, id: ObjectId, state: SoftState) {
        self.states.insert(id, state);
    }

    pub(crate) fn remove(&mut self, id: ObjectId) {
        self.states.remove(&id);
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Makes an object soft. It needs a mesh; a body it had goes.
pub fn attach(world: &mut World, id: ObjectId, spec: SoftBody) -> Result<(), String> {
    let o = world.scene.get(id).ok_or("soft.attach: the object was destroyed")?;
    let mesh = o.mesh.map(|m| world.assets.rest_mesh(m)).ok_or("soft.attach: the object has no mesh")?;
    if let Some(data) = world.assets.mesh(mesh) {
        check(data, spec.kind).map_err(|e| format!("soft.attach: {e}"))?;
    }
    let o = &mut world.scene[id];
    o.body = None;
    o.soft_body = Some(spec);
    world.physics_mut().soft.command(id, SoftCommand::Reset);
    Ok(())
}

/// Whether a mesh can be this soft.
pub fn check(mesh: &MeshData, kind: SoftKind) -> Result<(), String> {
    match kind {
        SoftKind::Solid if !crate::destruction::is_closed(mesh) => {
            Err("the mesh is open, so nothing says what is inside; close it or use kind = \"shell\"".into())
        }
        SoftKind::Shell if mesh.indices.len() / 3 > MAX_SHELL_TRIANGLES => Err(format!(
            "a shell may have {MAX_SHELL_TRIANGLES} triangles, the mesh has {}; use a simpler one or kind = \"solid\"",
            mesh.indices.len() / 3
        )),
        _ => Ok(()),
    }
}

/// The mesh with no edge longer than `longest`, measured after `scale`: a box has eight corners and could not bend. Both
/// triangles of an edge split it in the same place. It stops at `limit` triangles.
pub fn tessellate(mesh: &MeshData, scale: Vec3, longest: f32, limit: usize) -> MeshData {
    let mut out = mesh.clone();
    out.shape = crate::mesh::ShapeHint::Custom;
    out.indices.truncate(out.indices.len() / 3 * 3);
    out.indices.retain(|&i| (i as usize) < mesh.vertices.len());
    let long = longest * longest;
    for _ in 0..8 {
        let mut middles: std::collections::HashMap<(u32, u32), u32> = Default::default();
        let mut indices = Vec::with_capacity(out.indices.len());
        for t in out.indices.as_chunks::<3>().0 {
            let mut middle = [None; 3];
            for (k, m) in middle.iter_mut().enumerate() {
                let (a, b) = (t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]));
                let (va, vb) = (out.vertices[a as usize], out.vertices[b as usize]);
                let edge = (Vec3::from_array(vb.position) - Vec3::from_array(va.position)) * scale;
                if edge.length_squared() > long {
                    *m = Some(*middles.entry((a, b)).or_insert_with(|| {
                        out.vertices.push(crate::destruction::mix(&va, &vb, 0.5));
                        out.vertices.len() as u32 - 1
                    }));
                }
            }
            // Turned so that the split edges come first.
            let split = middle.iter().flatten().count();
            let first = match split {
                1 => middle.iter().position(Option::is_some),
                2 => middle.iter().position(Option::is_none).map(|k| (k + 1) % 3),
                _ => None,
            }
            .unwrap_or(0);
            let [a, b, c] = [t[first], t[(first + 1) % 3], t[(first + 2) % 3]];
            match (middle[first], middle[(first + 1) % 3], middle[(first + 2) % 3]) {
                (Some(ab), None, None) => indices.extend([a, ab, c, ab, b, c]),
                (Some(ab), Some(bc), None) => indices.extend([ab, b, bc, a, ab, bc, a, bc, c]),
                (Some(ab), Some(bc), Some(ca)) => indices.extend([a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]),
                _ => indices.extend([a, b, c]),
            }
        }
        if middles.is_empty() || indices.len() / 3 > limit {
            break;
        }
        out.indices = indices;
    }
    out
}

/// Draws an object as `data` from now on, a bendable copy of the mesh it was made with.
pub fn install(world: &mut World, id: ObjectId, rest: MeshId, data: MeshData) {
    let mesh = world.assets.add_soft_mesh(id, rest, data);
    world.set_mesh(id, mesh);
}

/// Gives an object that is not soft any more its own mesh back.
pub fn uninstall(world: &mut World, id: ObjectId) {
    world.physics_mut().soft.remove(id);
    let Some(mesh) = world.scene.get(id).and_then(|o| o.mesh) else { return };
    let rest = world.assets.rest_mesh(mesh);
    if rest != mesh {
        world.set_mesh(id, rest);
    }
}

/// Draws the object with these vertices, in its own space.
pub fn publish(world: &mut World, id: ObjectId, vertices: Vec<Vertex>) {
    let Some(mesh) = world.scene.get(id).and_then(|o| o.mesh).filter(|&m| world.assets.owns_cloth_mesh(id, m)) else { return };
    world.assets.update_mesh_vertices(mesh, vertices);
    let bounds = world.assets.mesh_bounds(mesh);
    if let Some(o) = world.scene.get_mut(id) {
        o.local_bounds = bounds;
    }
}

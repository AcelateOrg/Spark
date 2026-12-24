//! Commands: the one way a document changes (ADR 0005, section 2).
//!
//! Every edit of the world made by an editor, an agent or devtools is a [`Command`] applied with
//! [`World::apply`]. Applying returns an [`Applied`] whose `inverse` is a command that restores the previous state
//! (value-based: the inverse of `Delete` re-spawns the captured subtree with the same node ids), so undo is
//! "apply the inverse" and needs no scene snapshot. [`crate::History`] keeps the pairs.
//!
//! Commands address objects by [`NodeId`], never by `ObjectId`. Property paths and values go through the component
//! registry ([`crate::registry`]), so they are validated like in scripts and files.
//!
//! No serde here: the JSON / TOML forms of a command belong to the crates that own those dependencies (devtools,
//! scene files). The enum is the wire format; [`Command::Restore`] and the typed parts of [`NodeDoc`] are exact,
//! in-process forms (a quaternion survives bit for bit, texture handles and velocities are kept) that those crates
//! can encode as they see fit.
//!
//! ```
//! use spark_core::{Command, NodeDoc, SceneDoc, World, glam::Vec3};
//! use spark_reflect::Value;
//!
//! let mut w = World::new();
//! let spawn = Command::Spawn { subtree: SceneDoc::new(NodeDoc::named("Crate")), parent: None, index: None };
//! let id = w.apply(&spawn).unwrap().changed[0].clone();
//! let set = Command::SetProperty { node: id.clone(), path: "transform.position".into(), value: Value::Vec3([1.0, 2.0, 3.0]) };
//! let undo = w.apply(&set).unwrap().inverse;
//! assert_eq!(w.scene[w.find_node(&id).unwrap()].transform.position, Vec3::new(1.0, 2.0, 3.0));
//! w.apply(&undo).unwrap();
//! assert_eq!(w.scene[w.find_node(&id).unwrap()].transform.position, Vec3::ZERO);
//! ```

use std::collections::HashSet;
use std::fmt;

use spark_reflect::{Reflect, ReflectEnum, ReflectError, Value, did_you_mean, split_path};

use crate::anim_graph::AnimMachine;
use crate::assets::MeshId;
use crate::audio::SoundEmitter;
use crate::blocks::Blocks;
use crate::camera::CameraNode;
use crate::camera_rig::CameraRigComponent;
use crate::cloth::Cloth;
use crate::decal::DecalComponent;
use crate::destruction::DestructibleOptions;
use crate::doc::{Environment, MAX_DEPTH, PrefabInstance, asset_path};
use crate::hair::HairComponent;
use crate::material::{MATERIAL_ASSETS, Material};
use crate::mesh::Aabb;
use crate::mesh_source::MeshSource;
use crate::nav::{NavAgent, NavObstacle};
use crate::node_id::NodeId;
use crate::physics::Body;
use crate::physics2d::Body2d;
use crate::reflection_probe::ReflectionProbeComponent;
use crate::registry::{body_exclusive, registry};
use crate::scene::{Light, Object, ObjectId, ScriptComponent, Transform};
use crate::scenery::{FoliageComponent, WaterComponent};
use crate::sequence::Sequence;
use crate::soft::SoftBody;
use crate::solid::Solid;
use crate::terrain::TerrainComponent;
use crate::vehicle::Vehicle;
use crate::world::World;

/// An edit of the world. See the module docs.
// Commands are built one at a time by editors and agents; boxing the subtree would only make construction clumsy.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Creates a subtree. Ids inside are kept (ids that are `None` are generated and written back into
    /// [`Applied::resolved`], so redo recreates the same ids). `index` is the position among the parent's children,
    /// or among the roots of the scene ([`crate::Scene::roots`]) when there is no parent; `None` = the last one.
    Spawn { subtree: SceneDoc, parent: Option<NodeId>, index: Option<usize> },
    /// Deletes a node and its children.
    Delete { node: NodeId },
    /// `path` = `"transform.position"`, `"body.mass"`, `"material.color"`, `"name"`, `"visible"`. The path of a whole
    /// component (`"body"`) replaces it. `node` may be [`NodeId::ENVIRONMENT`] (`"@environment"`): the path is then one
    /// of the scene environment (`"sun.intensity"`, `"fog.color"`, `"ambient"`, `"sky"`, ...). Every other command
    /// rejects that address.
    SetProperty { node: NodeId, path: String, value: Value },
    /// Moves a node under another one (`None` = to the root), keeping its local transform. Cycles are rejected.
    /// `index` is the position among the new parent's children (or among the roots) once the node is removed from
    /// its old place; `None` = the last one. The same parent with another `index` reorders.
    Reparent { node: NodeId, parent: Option<NodeId>, index: Option<usize> },
    /// Adds (or replaces) a component. `None` = defaults. For `mesh` the value is a [`MeshSource`] as a value.
    AddComponent { node: NodeId, component: String, value: Option<Value> },
    /// Removes an optional component.
    RemoveComponent { node: NodeId, component: String },
    /// Puts a component back to a captured state, exactly. This is what the inverse of a transform edit, of a whole
    /// component replacement and of a component removal is; it can also be sent directly.
    Restore { node: NodeId, state: ComponentState },
    /// All or nothing: on the first error the already applied part is rolled back through its inverses.
    Batch(Vec<Command>),
}

impl Command {
    /// Short human description ("Set transform.position"), used as the undo label.
    pub fn label(&self) -> String {
        match self {
            Command::Spawn { subtree, .. } => format!("Create {}", subtree.root.display_name()),
            Command::Delete { node } => format!("Delete {node}"),
            Command::SetProperty { path, .. } => format!("Set {path}"),
            Command::Reparent { .. } => "Reparent".to_string(),
            Command::AddComponent { component, .. } => format!("Add {component}"),
            Command::RemoveComponent { component, .. } => format!("Remove {component}"),
            Command::Restore { state, .. } => format!("Restore {}", state.component()),
            Command::Batch(v) => match v.as_slice() {
                [one] => one.label(),
                _ => format!("{} changes", v.len()),
            },
        }
    }
}

/// What [`World::apply`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    /// Restores the state before the command.
    pub inverse: Command,
    /// Nodes that were created, changed or deleted (for the editor / devtools to refresh).
    pub changed: Vec<NodeId>,
    /// The command with every implicit choice made explicit (generated ids of a `Spawn`); `None` = the command as
    /// given. Redo must use this one.
    pub resolved: Option<Command>,
}

/// Why a command failed. Nothing was changed.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandError {
    NoSuchNode(NodeId),
    /// A `Spawn` would create an id that is already used (in the scene or twice in the subtree).
    DuplicateNode(NodeId),
    /// Not a component of the registry.
    UnknownComponent {
        name: String,
        suggestions: Vec<&'static str>,
    },
    /// The node has no such (optional) component.
    NoSuchComponent {
        node: NodeId,
        component: String,
    },
    /// `transform` and `material` are always there.
    RequiredComponent {
        component: String,
    },
    /// Reparenting would make a node its own ancestor.
    Cycle {
        node: NodeId,
        parent: NodeId,
    },
    /// Path, type, range, read-only: see [`ReflectError`].
    Reflect(ReflectError),
    /// Anything else (a mesh recipe that cannot be built, a bad id).
    Invalid(String),
}

impl CommandError {
    /// Stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            CommandError::NoSuchNode(_) => "no_such_node",
            CommandError::DuplicateNode(_) => "duplicate_node",
            CommandError::UnknownComponent { .. } => "unknown_component",
            CommandError::NoSuchComponent { .. } => "no_such_component",
            CommandError::RequiredComponent { .. } => "required_component",
            CommandError::Cycle { .. } => "cycle",
            CommandError::Reflect(e) => e.code(),
            CommandError::Invalid(_) => "invalid",
        }
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandError::NoSuchNode(n) => write!(f, "no node with id '{n}'"),
            CommandError::DuplicateNode(n) => write!(f, "a node with id '{n}' already exists"),
            CommandError::UnknownComponent { name, suggestions } => {
                write!(f, "unknown component '{name}'")?;
                if !suggestions.is_empty() {
                    write!(f, " (did you mean {}?)", suggestions.join(", "))?;
                }
                Ok(())
            }
            CommandError::NoSuchComponent { node, component } => write!(f, "node '{node}' has no '{component}' component"),
            CommandError::RequiredComponent { component } => write!(f, "'{component}' is always present and cannot be removed"),
            CommandError::Cycle { node, parent } => write!(f, "cannot move '{node}' under '{parent}': it would become its own ancestor"),
            CommandError::Reflect(e) => write!(f, "{e}"),
            CommandError::Invalid(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for CommandError {}

impl From<ReflectError> for CommandError {
    fn from(e: ReflectError) -> Self {
        CommandError::Reflect(e)
    }
}

// ---------------------------------------------------------------------------------------------------------
// The subtree description (minimal; C-14 expands it into the scene file model)

/// A subtree to create, or a captured one. Typed and exact (not `Value`-based): C-14 adds the conversions.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneDoc {
    pub root: NodeDoc,
}

impl SceneDoc {
    pub fn new(root: NodeDoc) -> Self {
        Self { root }
    }
}

/// One node of a [`SceneDoc`]: the node fields, the components and the children, in order.
#[derive(Debug, PartialEq)]
pub struct NodeDoc {
    /// `None` = generate one.
    pub id: Option<NodeId>,
    pub name: String,
    pub visible: bool,
    pub transform: Transform,
    pub material: Material,
    pub body: Option<Body>,
    pub body2d: Option<Body2d>,
    /// The raycast-wheel vehicle of the object (wheels and tuning; inputs and wheel state are runtime).
    pub vehicle: Option<Vehicle>,
    /// The cloth of the object (grid, pins and forces; the simulated particles are runtime).
    pub cloth: Option<Cloth>,
    pub light: Option<Light>,
    /// The particle emitter of the object.
    pub emitter: Option<crate::particles::ParticleSpec>,
    /// The trail ribbon of the object (its samples are runtime).
    pub trail: Option<crate::trail::TrailSpec>,
    /// The curve of the object (`path.follow`, `Mesh.extrude`, authored in a scene).
    pub spline: Option<crate::spline::Spline>,
    /// The animation state machine of the object (the `animator` component).
    pub animator: Option<AnimMachine>,
    pub decal: Option<DecalComponent>,
    pub reflection_probe: Option<ReflectionProbeComponent>,
    pub water: Option<WaterComponent>,
    pub foliage: Option<FoliageComponent>,
    /// Hair or fur on the mesh.
    pub hair: Option<Box<HairComponent>>,
    pub camera_rig: Option<CameraRigComponent>,
    pub destructible: Option<DestructibleOptions>,
    pub terrain_spec: Option<TerrainComponent>,
    pub nav_agent: Option<NavAgent>,
    pub sequence: Option<Sequence>,
    pub sound: Option<SoundEmitter>,
    /// How soft it is, when it is.
    pub soft_body: Option<SoftBody>,
    pub blocks: Option<Blocks>,
    /// The form it is shaped into, when it is a solid.
    pub solid: Option<Solid>,
    pub nav_obstacle: Option<NavObstacle>,
    pub mesh: Option<MeshState>,
    /// The attached script and its props.
    pub script: Option<ScriptComponent>,
    pub camera: Option<CameraNode>,
    /// The tags (valid and without duplicates, as [`Object::set_tags`] makes them).
    pub tags: Vec<String>,
    pub children: Vec<NodeDoc>,
}

// Do not retain a large NodeDoc and Vec::clone frame for each level. Even a legal
// MAX_DEPTH chain can exhaust a worker thread's stack in an unoptimized build.
impl Clone for NodeDoc {
    fn clone(&self) -> Self {
        let shallow = |n: &Self| Self {
            id: n.id.clone(),
            name: n.name.clone(),
            visible: n.visible,
            transform: n.transform,
            material: n.material,
            body: n.body.clone(),
            body2d: n.body2d.clone(),
            vehicle: n.vehicle.clone(),
            cloth: n.cloth.clone(),
            light: n.light,
            emitter: n.emitter.clone(),
            trail: n.trail,
            spline: n.spline.clone(),
            animator: n.animator.clone(),
            decal: n.decal.clone(),
            reflection_probe: n.reflection_probe,
            water: n.water,
            foliage: n.foliage.clone(),
            hair: n.hair.clone(),
            camera_rig: n.camera_rig,
            destructible: n.destructible.clone(),
            terrain_spec: n.terrain_spec.clone(),
            nav_agent: n.nav_agent.clone(),
            sequence: n.sequence.clone(),
            sound: n.sound.clone(),
            soft_body: n.soft_body.clone(),
            blocks: n.blocks.clone(),
            solid: n.solid.clone(),
            nav_obstacle: n.nav_obstacle.clone(),
            mesh: n.mesh.clone(),
            script: n.script.clone(),
            camera: n.camera,
            tags: n.tags.clone(),
            children: Vec::with_capacity(n.children.len()),
        };
        let mut copy = shallow(self);
        if !self.children.is_empty() {
            let mut pending = vec![(self, &mut copy)];
            while let Some((src, dst)) = pending.pop() {
                dst.children.extend(src.children.iter().map(shallow));
                pending.extend(src.children.iter().zip(&mut dst.children).filter(|(child, _)| !child.children.is_empty()));
            }
        }
        copy
    }
}

impl Default for NodeDoc {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            visible: true,
            transform: Transform::default(),
            material: Material::default(),
            body: None,
            body2d: None,
            vehicle: None,
            cloth: None,
            light: None,
            emitter: None,
            trail: None,
            spline: None,
            animator: None,
            decal: None,
            reflection_probe: None,
            water: None,
            foliage: None,
            hair: None,
            camera_rig: None,
            destructible: None,
            terrain_spec: None,
            nav_agent: None,
            sequence: None,
            sound: None,
            soft_body: None,
            blocks: None,
            solid: None,
            nav_obstacle: None,
            mesh: None,
            script: None,
            camera: None,
            tags: Vec::new(),
            children: Vec::new(),
        }
    }
}

impl NodeDoc {
    /// An empty node with a name.
    pub fn named(name: &str) -> Self {
        Self { name: name.to_string(), ..Self::default() }
    }

    /// The state of a component, by its registry name (`None` = unknown).
    pub fn component(&self, name: &str) -> Option<ComponentState> {
        // Every field by name: a new component that is missing here does not compile, instead of being lost quietly when
        // several people edit a scene.
        let Self {
            id: _,
            name: _,
            visible: _,
            tags: _,
            children: _,
            transform,
            material,
            body,
            body2d,
            vehicle,
            cloth,
            light,
            emitter,
            trail,
            spline,
            animator,
            camera,
            script,
            decal,
            reflection_probe,
            water,
            foliage,
            hair,
            camera_rig,
            destructible,
            terrain_spec,
            nav_agent,
            sequence,
            sound,
            soft_body,
            blocks,
            solid,
            nav_obstacle,
            mesh,
        } = self;
        Some(match name {
            "transform" => ComponentState::Transform(*transform),
            "material" => ComponentState::Material(*material),
            "body" => ComponentState::Body(body.clone()),
            "body2d" => ComponentState::Body2d(body2d.clone()),
            "vehicle" => ComponentState::Vehicle(vehicle.clone()),
            "cloth" => ComponentState::Cloth(cloth.clone()),
            "light" => ComponentState::Light(*light),
            "particles" => ComponentState::Particles(emitter.clone()),
            "trail" => ComponentState::Trail(*trail),
            "spline" => ComponentState::Spline(spline.clone()),
            "animator" => ComponentState::Animator(animator.clone()),
            "camera" => ComponentState::Camera(*camera),
            "script" => ComponentState::Script(script.clone()),
            "decal" => ComponentState::Decal(decal.clone()),
            "reflection_probe" => ComponentState::ReflectionProbe(*reflection_probe),
            "water" => ComponentState::Water(*water),
            "foliage" => ComponentState::Foliage(foliage.clone()),
            "hair" => ComponentState::Hair(hair.clone()),
            "camera_rig" => ComponentState::CameraRig(*camera_rig),
            "destructible" => ComponentState::Destructible(destructible.clone()),
            "terrain" => ComponentState::Terrain(terrain_spec.clone()),
            "nav_agent" => ComponentState::NavAgent(nav_agent.clone()),
            "sequence" => ComponentState::Sequence(sequence.clone()),
            "sound" => ComponentState::Sound(sound.clone()),
            "soft_body" => ComponentState::SoftBody(soft_body.clone()),
            "blocks" => ComponentState::Blocks(blocks.clone()),
            "solid" => ComponentState::Solid(solid.clone()),
            "nav_obstacle" => ComponentState::NavObstacle(nav_obstacle.clone()),
            "mesh" => ComponentState::Mesh(mesh.clone()),
            _ => return None,
        })
    }

    fn display_name(&self) -> String {
        match (&self.name[..], &self.id) {
            ("", Some(id)) => id.to_string(),
            ("", None) => "node".to_string(),
            (n, _) => n.to_string(),
        }
    }
}

/// A mesh by recipe, plus the runtime handle it had when captured. `handle` is used when it still points at a mesh
/// with the same recipe (always true within a session, since meshes are never freed individually), which is what
/// makes runtime-only meshes restorable by undo; without a valid handle the recipe is rebuilt.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshDoc {
    pub source: MeshSource,
    pub handle: Option<MeshId>,
}

impl MeshDoc {
    /// A mesh from a recipe only.
    pub fn from_source(source: MeshSource) -> Self {
        Self { source, handle: None }
    }
}

/// The mesh component: the mesh and its level-of-detail meshes (`distance`, mesh).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshState {
    pub mesh: MeshDoc,
    pub lod: Vec<(f32, MeshDoc)>,
}

/// The exact state of one component (or its absence): the argument of [`Command::Restore`].
#[derive(Clone, Debug, PartialEq)]
pub enum ComponentState {
    Transform(Transform),
    Material(Material),
    Body(Option<Body>),
    Body2d(Option<Body2d>),
    Vehicle(Option<Vehicle>),
    Cloth(Option<Cloth>),
    Light(Option<Light>),
    Particles(Option<crate::particles::ParticleSpec>),
    Trail(Option<crate::trail::TrailSpec>),
    Spline(Option<crate::spline::Spline>),
    Animator(Option<AnimMachine>),
    Camera(Option<CameraNode>),
    Script(Option<ScriptComponent>),
    Decal(Option<DecalComponent>),
    ReflectionProbe(Option<ReflectionProbeComponent>),
    Water(Option<WaterComponent>),
    Foliage(Option<FoliageComponent>),
    CameraRig(Option<CameraRigComponent>),
    Destructible(Option<DestructibleOptions>),
    Terrain(Option<TerrainComponent>),
    NavAgent(Option<NavAgent>),
    Sequence(Option<Sequence>),
    Sound(Option<SoundEmitter>),
    SoftBody(Option<SoftBody>),
    Hair(Option<Box<crate::hair::HairComponent>>),
    Blocks(Option<Blocks>),
    Solid(Option<Solid>),
    NavObstacle(Option<NavObstacle>),
    Mesh(Option<MeshState>),
    /// The scene environment, restored through the node address [`NodeId::ENVIRONMENT`] (it is not a node component).
    Environment(Environment),
    /// In-process document metadata restored after the instance's objects have been spawned.
    Prefab(Option<PrefabInstance>),
}

impl ComponentState {
    /// Registry name of the component.
    pub fn component(&self) -> &'static str {
        match self {
            ComponentState::Transform(_) => "transform",
            ComponentState::Material(_) => "material",
            ComponentState::Body(_) => "body",
            ComponentState::Body2d(_) => "body2d",
            ComponentState::Vehicle(_) => "vehicle",
            ComponentState::Cloth(_) => "cloth",
            ComponentState::Light(_) => "light",
            ComponentState::Particles(_) => "particles",
            ComponentState::Trail(_) => "trail",
            ComponentState::Spline(_) => "spline",
            ComponentState::Animator(_) => "animator",
            ComponentState::Camera(_) => "camera",
            ComponentState::Script(_) => "script",
            ComponentState::Decal(_) => "decal",
            ComponentState::ReflectionProbe(_) => "reflection_probe",
            ComponentState::Water(_) => "water",
            ComponentState::Foliage(_) => "foliage",
            ComponentState::Hair(_) => "hair",
            ComponentState::CameraRig(_) => "camera_rig",
            ComponentState::Destructible(_) => "destructible",
            ComponentState::Terrain(_) => "terrain",
            ComponentState::NavAgent(_) => "nav_agent",
            ComponentState::Sequence(_) => "sequence",
            ComponentState::Sound(_) => "sound",
            ComponentState::SoftBody(_) => "soft_body",
            ComponentState::Blocks(_) => "blocks",
            ComponentState::Solid(_) => "solid",
            ComponentState::NavObstacle(_) => "nav_obstacle",
            ComponentState::Mesh(_) => "mesh",
            ComponentState::Environment(_) => "environment",
            ComponentState::Prefab(_) => "prefab",
        }
    }

    /// An optional component that is not there.
    pub fn is_absent(&self) -> bool {
        matches!(
            self,
            ComponentState::Body(None)
                | ComponentState::Body2d(None)
                | ComponentState::Vehicle(None)
                | ComponentState::Cloth(None)
                | ComponentState::Light(None)
                | ComponentState::Particles(None)
                | ComponentState::Trail(None)
                | ComponentState::Spline(None)
                | ComponentState::Animator(None)
                | ComponentState::Camera(None)
                | ComponentState::Script(None)
                | ComponentState::Decal(None)
                | ComponentState::ReflectionProbe(None)
                | ComponentState::Water(None)
                | ComponentState::Foliage(None)
                | ComponentState::CameraRig(None)
                | ComponentState::Destructible(None)
                | ComponentState::Terrain(None)
                | ComponentState::NavAgent(None)
                | ComponentState::Sequence(None)
                | ComponentState::Sound(None)
                | ComponentState::SoftBody(None)
                | ComponentState::Blocks(None)
                | ComponentState::Solid(None)
                | ComponentState::NavObstacle(None)
                | ComponentState::Mesh(None)
                | ComponentState::Prefab(None)
        )
    }
}

// ---------------------------------------------------------------------------------------------------------
// Applying

impl World {
    /// Applies a command to the world. On error nothing has changed. See the module docs.
    pub fn apply(&mut self, cmd: &Command) -> Result<Applied, CommandError> {
        let applied = self.apply_step(cmd);
        // No transient terrain allocations until the outer batch has settled. Its
        // inverses may have re-spawned previously deleted owners during rollback.
        self.sync_terrain_components();
        applied
    }

    fn apply_step(&mut self, cmd: &Command) -> Result<Applied, CommandError> {
        let applied = self.apply_inner(cmd);
        if applied.is_ok() {
            // A scene with a camera node renders from it (ADR 0005, section 5); no camera node = one empty-list check.
            self.scene.sync_camera_from_node();
            // A spawned or edited `particles` component starts (or reaches) its emitter now, so scripts that run
            // before the next frame already find it (`obj:particles():burst(10)`).
            crate::particles::sync(self);
            crate::trail::sync(self);
            // A spawned or edited `animator` component plays now, before the next frame: a script's update runs before
            // the animation step, so the machine of a level it just loaded (or of an object it just spawned) is there
            // when the first frame sets its parameters.
            crate::animation::sync(self);
        }
        applied
    }

    fn apply_inner(&mut self, cmd: &Command) -> Result<Applied, CommandError> {
        match cmd {
            Command::Spawn { parent: Some(p), .. } if p.is_environment() => Err(reserved(p, "Spawn")),
            Command::Delete { node } if node.is_environment() => Err(reserved(node, "Delete")),
            Command::Reparent { node, .. } if node.is_environment() => Err(reserved(node, "Reparent")),
            Command::Reparent { parent: Some(p), .. } if p.is_environment() => Err(reserved(p, "Reparent")),
            Command::AddComponent { node, .. } if node.is_environment() => Err(reserved(node, "AddComponent")),
            Command::RemoveComponent { node, .. } if node.is_environment() => Err(reserved(node, "RemoveComponent")),
            Command::Restore { node, state } if node.is_environment() || matches!(state, ComponentState::Environment(_)) => match state {
                ComponentState::Environment(e) if node.is_environment() => {
                    let before = Environment::of(&self.scene);
                    e.apply_to(&mut self.scene);
                    Ok(applied(Command::Restore { node: node.clone(), state: ComponentState::Environment(before) }, vec![node.clone()]))
                }
                _ => Err(CommandError::Invalid(format!(
                    "Restore of the environment needs the node '{}' and an environment state",
                    NodeId::ENVIRONMENT
                ))),
            },
            Command::SetProperty { node, path, value } if node.is_environment() => self.apply_environment_set(node, path, value),
            Command::Spawn { subtree, parent, index } => self.apply_spawn(subtree, parent.as_ref(), *index),
            Command::Delete { node } => self.apply_delete(node),
            Command::SetProperty { node, path, value } => self.apply_set(node, path, value),
            Command::Reparent { node, parent, index } => self.apply_reparent(node, parent.as_ref(), *index),
            Command::AddComponent { node, component, value } => self.apply_add(node, component, value.as_ref()),
            Command::RemoveComponent { node, component } => self.apply_remove(node, component),
            Command::Restore { node, state: ComponentState::Prefab(instance) } => {
                self.node_object(node)?;
                let before = self.prefabs.remove(node);
                if let Some(instance) = instance {
                    self.register_prefab_instance(node.clone(), instance.clone());
                }
                Ok(applied(Command::Restore { node: node.clone(), state: ComponentState::Prefab(before) }, vec![node.clone()]))
            }
            Command::Restore { node, state } => {
                let oid = self.node_object(node)?;
                let before = self
                    .component_state(oid, state.component())
                    .ok_or_else(|| CommandError::UnknownComponent { name: state.component().to_string(), suggestions: Vec::new() })?;
                self.apply_state(oid, state.clone())?;
                Ok(applied(Command::Restore { node: node.clone(), state: before }, vec![node.clone()]))
            }
            Command::Batch(cmds) => self.apply_batch(cmds),
        }
    }

    /// `SetProperty` on `@environment`: the path is addressed in [`Environment`] (sun, fog, sky, ambient, background).
    /// A leaf write is undone by writing the old value back; a whole `sun` / `fog` / `sky` (or the empty path) by
    /// restoring the exact environment (a whole `sky` drops its cubemap handle, which is not settable).
    fn apply_environment_set(&mut self, node: &NodeId, path: &str, value: &Value) -> Result<Applied, CommandError> {
        let before = Environment::of(&self.scene);
        let (head, rest) = split_path(path);
        let leaf = !path.is_empty() && (!rest.is_empty() || matches!(head, "ambient" | "background"));
        let old = if leaf { before.get(path).ok() } else { None };
        let mut env = before;
        env.set(path, value.clone())?;
        env.apply_to(&mut self.scene);
        let inverse = match old {
            Some(old) => Command::SetProperty { node: node.clone(), path: path.to_string(), value: old },
            None => Command::Restore { node: node.clone(), state: ComponentState::Environment(before) },
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    fn node_object(&self, node: &NodeId) -> Result<ObjectId, CommandError> {
        self.find_node(node).ok_or_else(|| CommandError::NoSuchNode(node.clone()))
    }

    fn apply_batch(&mut self, cmds: &[Command]) -> Result<Applied, CommandError> {
        let mut inverses = Vec::with_capacity(cmds.len());
        let mut changed: Vec<NodeId> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        let mut resolved: Vec<Option<Command>> = Vec::with_capacity(cmds.len());
        for c in cmds {
            match self.apply_step(c) {
                Ok(a) => {
                    inverses.push(a.inverse);
                    for n in a.changed {
                        if seen.insert(n.clone()) {
                            changed.push(n);
                        }
                    }
                    resolved.push(a.resolved);
                }
                Err(e) => {
                    for inv in inverses.iter().rev() {
                        if let Err(e) = self.apply_step(inv) {
                            debug_assert!(false, "an inverse command failed during a batch rollback: {e}");
                            log::error!("a failed batch could not be rolled back completely: {e}");
                        }
                    }
                    return Err(e);
                }
            }
        }
        inverses.reverse();
        let resolved = resolved
            .iter()
            .any(Option::is_some)
            .then(|| Command::Batch(cmds.iter().zip(resolved).map(|(c, r)| r.unwrap_or_else(|| c.clone())).collect()));
        Ok(Applied { inverse: Command::Batch(inverses), changed, resolved })
    }

    // ----- Spawn / Delete -------------------------------------------------------------------------------

    fn apply_spawn(&mut self, subtree: &SceneDoc, parent: Option<&NodeId>, index: Option<usize>) -> Result<Applied, CommandError> {
        let parent_oid = parent.map(|p| self.node_object(p)).transpose()?;
        let above = parent_oid.map_or(0, |p| self.depth(p));
        if above + height(&subtree.root, MAX_DEPTH) > MAX_DEPTH {
            return Err(too_deep());
        }
        // Ids: explicit ones must be unique and free, missing ones are generated.
        let mut doc = subtree.clone();
        let mut used = HashSet::new();
        self.check_ids(&doc.root, &mut used)?;
        let mut generated = false;
        self.fill_ids(&mut doc.root, &mut used, &mut generated);

        let mut root = None;
        let built = self.build_subtree(&doc.root, parent_oid, &mut root);
        let root_oid = match built {
            Ok(o) => o,
            Err(e) => {
                if let Some(r) = root {
                    self.destroy_object(r);
                }
                return Err(e);
            }
        };
        match (parent_oid, index) {
            (Some(p), Some(i)) => self.place_child(p, root_oid, i),
            (None, Some(i)) => {
                self.scene.place_root(root_oid, i);
            }
            _ => {}
        }
        let root_id =
            doc.root.id.clone().or_else(|| self.node_id(root_oid)).ok_or_else(|| CommandError::NoSuchNode(NodeId::environment()))?;
        let mut changed = Vec::new();
        collect_ids(&doc.root, &mut changed);
        let resolved = generated.then(|| Command::Spawn { subtree: doc, parent: parent.cloned(), index });
        Ok(Applied { inverse: Command::Delete { node: root_id }, changed, resolved })
    }

    fn check_ids(&self, n: &NodeDoc, used: &mut HashSet<NodeId>) -> Result<(), CommandError> {
        if let Some(id) = &n.id
            && (self.find_node(id).is_some() || !used.insert(id.clone()))
        {
            return Err(CommandError::DuplicateNode(id.clone()));
        }
        n.children.iter().try_for_each(|c| self.check_ids(c, used))
    }

    fn fill_ids(&mut self, n: &mut NodeDoc, used: &mut HashSet<NodeId>, generated: &mut bool) {
        if n.id.is_none() {
            let id = self.fresh_node_id(&|id| used.contains(id));
            used.insert(id.clone());
            n.id = Some(id);
            *generated = true;
        }
        for c in &mut n.children {
            self.fill_ids(c, used, generated);
        }
    }

    /// Spawn in document pre-order. Keep the first object for rollback even if a descendant fails.
    fn build_subtree(&mut self, n: &NodeDoc, parent: Option<ObjectId>, root: &mut Option<ObjectId>) -> Result<ObjectId, CommandError> {
        let oid = self.build_node(n, parent, root)?;
        let mut pending = Vec::new();
        pending.extend(n.children.iter().rev().map(|child| (child, oid)));
        while let Some((child, parent)) = pending.pop() {
            let id = self.build_node(child, Some(parent), root)?;
            pending.extend(child.children.iter().rev().map(|c| (c, id)));
        }
        Ok(oid)
    }

    /// Build just one object: its stack frame must be released before constructing the next level.
    fn build_node(&mut self, n: &NodeDoc, parent: Option<ObjectId>, root: &mut Option<ObjectId>) -> Result<ObjectId, CommandError> {
        let mut o = Object::empty();
        o.name = n.name.clone();
        o.visible = n.visible;
        o.transform = n.transform;
        o.material = n.material;
        o.body = n.body.clone();
        if let Some(b) = &n.body2d {
            body_exclusive(o.body.is_some(), "a 3D body").and_then(|()| b.validate_shapes()).map_err(|e| e.at("body2d"))?;
            o.body2d = Some(b.clone());
        }
        o.vehicle = n.vehicle.clone();
        o.cloth = n.cloth.clone();
        o.light = n.light;
        o.emitter = n.emitter.clone();
        o.trail = n.trail;
        o.spline = n.spline.clone();
        o.animator = n.animator.clone();
        o.decal = n.decal.clone();
        o.reflection_probe = n.reflection_probe;
        o.water = n.water;
        o.foliage = n.foliage.clone();
        o.hair = n.hair.clone();
        o.camera_rig = n.camera_rig;
        o.destructible = n.destructible.clone();
        o.nav_agent = n.nav_agent.clone();
        o.sequence = n.sequence.clone();
        o.sound = n.sound.clone();
        o.soft_body = n.soft_body.clone();
        o.blocks = n.blocks.clone();
        o.solid = n.solid.clone();
        o.nav_obstacle = n.nav_obstacle.clone();
        o.script = n.script.clone();
        o.camera = n.camera;
        o.tags = n.tags.clone();
        o.parent = parent;
        if let Some(ms) = &n.mesh {
            let (mesh, lod) = self.resolve_mesh_state(ms)?;
            o.mesh = Some(mesh);
            o.lod = lod;
            o.local_bounds = self.assets.mesh_bounds(mesh);
        }
        let oid = self.scene.add(o);
        root.get_or_insert(oid);
        if let Some(id) = n.id.clone() {
            self.bind_node(oid, id);
        }
        if let Some(spec) = &n.terrain_spec {
            self.stage_terrain(oid, Some(spec.clone()))?;
        }
        Ok(oid)
    }

    fn apply_delete(&mut self, node: &NodeId) -> Result<Applied, CommandError> {
        let oid = self.node_object(node)?;
        // The captured subtree is a tree of documents, walked recursively.
        if self.scene_height(oid) > MAX_DEPTH {
            return Err(too_deep());
        }
        let parent = self.scene[oid].parent;
        let parent_id = parent.and_then(|p| self.node_id(p));
        let index = self.sibling_index(oid);
        let doc = self.capture(oid);
        let mut changed = Vec::new();
        collect_ids(&doc, &mut changed);
        let spawn = Command::Spawn { subtree: SceneDoc::new(doc), parent: parent_id, index };
        // A later ordinary Spawn may use these same ids. Only the exact inverse owns the old
        // registrations, including overrides on a deleted child of an otherwise live instance.
        let mut restore: Vec<_> = self
            .prefabs
            .affected(&changed)
            .filter_map(|root| {
                let instance = self.prefab_instance(root)?.clone();
                Some(Command::Restore { node: root.clone(), state: ComponentState::Prefab(Some(instance)) })
            })
            .collect();
        let inverse = if restore.is_empty() {
            spawn
        } else {
            restore.insert(0, spawn);
            Command::Batch(restore)
        };
        // World unlinks members and compacts each affected prefab once. Capture the
        // inverse above first so rollback restores overrides and membership order.
        self.destroy_object(oid);
        Ok(applied(inverse, changed))
    }

    // A terrain component regenerates its helper subtree on spawn. Never give these
    // helpers persistent node ids, include them in undo, or count them toward MAX_DEPTH.
    fn command_children(&self, parent: ObjectId) -> impl DoubleEndedIterator<Item = ObjectId> + '_ {
        self.scene[parent].children.iter().copied().filter(move |&id| {
            let child = &self.scene[id];
            !(child.is_transient() && child.terrain().is_some())
        })
    }

    /// Captures an object and its authored descendants, giving every one of them a node id.
    pub fn capture(&mut self, oid: ObjectId) -> NodeDoc {
        // Pre-order by explicit stack (deep hierarchies must not overflow the stack).
        let mut order: Vec<(ObjectId, usize)> = Vec::new(); // (object, index of the parent entry)
        let mut stack = vec![(oid, usize::MAX)];
        while let Some((o, p)) = stack.pop() {
            order.push((o, p));
            let me = order.len() - 1;
            for c in self.command_children(o).rev() {
                stack.push((c, me));
            }
        }
        let mut docs: Vec<Option<NodeDoc>> = Vec::with_capacity(order.len());
        for (o, _) in &order {
            let id = self.node_id(*o);
            let ob = &self.scene[*o];
            docs.push(Some(NodeDoc {
                id,
                name: ob.name.clone(),
                visible: ob.visible,
                transform: ob.transform,
                material: ob.material,
                body: ob.body.clone(),
                body2d: ob.body2d.clone(),
                vehicle: ob.vehicle.clone(),
                cloth: ob.cloth.clone(),
                light: ob.light,
                emitter: ob.emitter.clone(),
                trail: ob.trail,
                spline: ob.spline.clone(),
                animator: ob.animator.clone(),
                decal: ob.decal.clone(),
                reflection_probe: ob.reflection_probe,
                water: ob.water,
                foliage: ob.foliage.clone(),
                hair: ob.hair.clone(),
                camera_rig: ob.camera_rig,
                destructible: ob.destructible.clone(),
                terrain_spec: ob.terrain_spec.clone(),
                nav_agent: ob.nav_agent.clone(),
                sequence: ob.sequence.clone(),
                sound: ob.sound.clone(),
                soft_body: ob.soft_body.clone(),
                blocks: ob.blocks.clone(),
                solid: ob.solid.clone(),
                nav_obstacle: ob.nav_obstacle.clone(),
                mesh: self.mesh_state(ob),
                script: ob.script.clone(),
                camera: ob.camera,
                tags: ob.tags.clone(),
                children: Vec::new(),
            }));
        }
        // Children have larger indices than their parent: fold from the back; they arrive in reverse order.
        for i in (1..order.len()).rev() {
            let Some(mut d) = docs[i].take() else { continue };
            d.children.reverse();
            if let Some(parent) = docs.get_mut(order[i].1).and_then(Option::as_mut) {
                parent.children.push(d);
            }
        }
        let mut root = docs.get_mut(0).and_then(Option::take).unwrap_or_default();
        root.children.reverse();
        root
    }

    // ----- Properties and components --------------------------------------------------------------------

    fn apply_set(&mut self, node: &NodeId, path: &str, value: &Value) -> Result<Applied, CommandError> {
        let oid = self.node_object(node)?;
        let reg = registry();
        let (head, rest) = split_path(path);
        if head == "material" && MATERIAL_ASSETS.contains(&rest) {
            return self.apply_material_asset(node, oid, rest, value);
        }
        if head == "particles" && rest == "texture" {
            return self.apply_emitter_asset(node, oid, value);
        }
        if head == "trail" && rest == "texture" {
            return self.apply_trail_asset(node, oid, value);
        }
        if head == "light" && crate::doc::LIGHT_ASSETS.contains(&rest) {
            return self.apply_light_asset(node, oid, rest, value);
        }
        let inverse = if reg.component(head).is_some() {
            let before = self
                .component_state(oid, head)
                .ok_or_else(|| CommandError::UnknownComponent { name: head.to_string(), suggestions: Vec::new() })?;
            if before.is_absent() {
                return Err(CommandError::NoSuchComponent { node: node.clone(), component: head.to_string() });
            }
            // Rotations go through Euler angles (not bit-exact) and whole-component writes can drop runtime
            // handles: those are undone by restoring the captured state.
            let exact = head == "transform" || rest.is_empty();
            let old = if exact { None } else { reg.get_prop(&self.scene[oid], path).ok() };
            let old_script = self.script_path(oid);
            if let ComponentState::Terrain(prior) = &before {
                let mut candidate = Object { terrain_spec: prior.clone(), ..Object::empty() };
                reg.set_prop(&mut candidate, path, value.clone())?;
                self.stage_terrain(oid, candidate.terrain_spec)?;
            } else {
                reg.set_prop(&mut self.scene[oid], path, value.clone())?;
            }
            if head == "script" {
                self.script_written(oid, old_script);
            }
            match old {
                Some(old) => Command::SetProperty { node: node.clone(), path: path.to_string(), value: old },
                None => Command::Restore { node: node.clone(), state: before },
            }
        } else {
            let old = reg.get_prop(&self.scene[oid], path)?;
            reg.set_prop(&mut self.scene[oid], path, value.clone())?;
            Command::SetProperty { node: node.clone(), path: path.to_string(), value: old }
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    /// `material.texture` and the like: a project path (a string or an asset value), or nothing.
    fn apply_material_asset(&mut self, node: &NodeId, oid: ObjectId, field: &str, value: &Value) -> Result<Applied, CommandError> {
        let path = || format!("material.{field}");
        let new = match value {
            Value::None => None,
            Value::Str(s) if s.is_empty() => None,
            Value::Str(s) if !s.starts_with("runtime:") => Some(s.as_str()),
            v => Some(asset_path(v).ok_or_else(|| ReflectError::WrongType {
                path: path(),
                expected: "project path of an asset",
                got: value.type_name(),
            })?),
        };
        let before = self.scene[oid].material;
        let old = self.material_asset(&before, field);
        let mut m = before;
        self.set_material_asset(&mut m, field, new).map_err(|e| CommandError::Invalid(format!("{}: {e}", path())))?;
        self.scene[oid].material = m;
        let empty = if field == "shader" { before.shader.is_none() } else { before.texture_slot(field).is_none() };
        let inverse = match (old, empty) {
            (Some(p), _) => Command::SetProperty { node: node.clone(), path: path(), value: Value::Asset(p) },
            (None, true) => Command::SetProperty { node: node.clone(), path: path(), value: Value::None },
            // Made by code: only the handle brings it back.
            (None, false) => Command::Restore { node: node.clone(), state: ComponentState::Material(before) },
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    /// `particles.texture`: a project path (a string or an asset value) or nothing. The component keeps a handle, so
    /// the inverse names the old path, or restores the whole emitter when its texture was made by code.
    fn apply_emitter_asset(&mut self, node: &NodeId, oid: ObjectId, value: &Value) -> Result<Applied, CommandError> {
        let path = || "particles.texture".to_string();
        let new = match value {
            Value::None => None,
            Value::Str(s) if s.is_empty() => None,
            Value::Str(s) if !s.starts_with("runtime:") => Some(s.as_str()),
            v => Some(asset_path(v).ok_or_else(|| ReflectError::WrongType {
                path: path(),
                expected: "project path of an asset",
                got: value.type_name(),
            })?),
        };
        let before = self.scene[oid]
            .emitter
            .clone()
            .ok_or_else(|| CommandError::NoSuchComponent { node: node.clone(), component: "particles".to_string() })?;
        let old = self.emitter_asset(&before, "texture");
        let mut spec = before.clone();
        self.set_emitter_asset(&mut spec, "texture", new).map_err(|e| CommandError::Invalid(format!("{}: {e}", path())))?;
        self.scene[oid].emitter = Some(spec);
        let inverse = match (old, before.texture.is_none()) {
            (Some(p), _) => Command::SetProperty { node: node.clone(), path: path(), value: Value::Asset(p) },
            (None, true) => Command::SetProperty { node: node.clone(), path: path(), value: Value::None },
            // Made by code: only the whole component brings it back.
            (None, false) => Command::Restore { node: node.clone(), state: ComponentState::Particles(Some(before)) },
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    /// `trail.texture`: the same path-or-nothing rule as `particles.texture`.
    fn apply_trail_asset(&mut self, node: &NodeId, oid: ObjectId, value: &Value) -> Result<Applied, CommandError> {
        let path = || "trail.texture".to_string();
        let new = match value {
            Value::None => None,
            Value::Str(s) if s.is_empty() => None,
            Value::Str(s) if !s.starts_with("runtime:") => Some(s.as_str()),
            v => Some(asset_path(v).ok_or_else(|| ReflectError::WrongType {
                path: path(),
                expected: "project path of an asset",
                got: value.type_name(),
            })?),
        };
        let before =
            self.scene[oid].trail.ok_or_else(|| CommandError::NoSuchComponent { node: node.clone(), component: "trail".to_string() })?;
        let old = self.trail_asset(&before, "texture");
        let mut spec = before;
        self.set_trail_asset(&mut spec, "texture", new).map_err(|e| CommandError::Invalid(format!("{}: {e}", path())))?;
        self.scene[oid].trail = Some(spec);
        let inverse = match (old, before.texture.is_none()) {
            (Some(p), _) => Command::SetProperty { node: node.clone(), path: path(), value: Value::Asset(p) },
            (None, true) => Command::SetProperty { node: node.clone(), path: path(), value: Value::None },
            (None, false) => Command::Restore { node: node.clone(), state: ComponentState::Trail(Some(before)) },
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    /// `light.cookie` and `light.profile`: the same path-or-nothing rule as `particles.texture`.
    fn apply_light_asset(&mut self, node: &NodeId, oid: ObjectId, field: &str, value: &Value) -> Result<Applied, CommandError> {
        let path = || format!("light.{field}");
        let new = match value {
            Value::None => None,
            Value::Str(s) if s.is_empty() => None,
            Value::Str(s) if !s.starts_with("runtime:") => Some(s.as_str()),
            v => Some(asset_path(v).ok_or_else(|| ReflectError::WrongType {
                path: path(),
                expected: "project path of an asset",
                got: value.type_name(),
            })?),
        };
        let before =
            self.scene[oid].light.ok_or_else(|| CommandError::NoSuchComponent { node: node.clone(), component: "light".to_string() })?;
        let old = self.light_asset(&before, field);
        let empty = if field == "cookie" { before.cookie.is_none() } else { before.profile.is_none() };
        let mut light = before;
        self.set_light_asset(&mut light, field, new).map_err(|e| CommandError::Invalid(format!("{}: {e}", path())))?;
        self.scene[oid].light = Some(light);
        let inverse = match (old, empty) {
            (Some(p), _) => Command::SetProperty { node: node.clone(), path: path(), value: Value::Asset(p) },
            (None, true) => Command::SetProperty { node: node.clone(), path: path(), value: Value::None },
            (None, false) => Command::Restore { node: node.clone(), state: ComponentState::Light(Some(before)) },
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    fn apply_add(&mut self, node: &NodeId, component: &str, value: Option<&Value>) -> Result<Applied, CommandError> {
        let oid = self.node_object(node)?;
        let info = self.component_info(component)?;
        let before = self
            .component_state(oid, component)
            .ok_or_else(|| CommandError::UnknownComponent { name: component.to_string(), suggestions: Vec::new() })?;
        if component == "mesh" {
            let Some(v) = value else {
                return Err(CommandError::Reflect(ReflectError::ReadOnly { path: "mesh".into() }));
            };
            let source = MeshSource::from_value(v).map_err(|e| CommandError::Reflect(e.at("mesh")))?;
            self.apply_state(oid, ComponentState::Mesh(Some(MeshState { mesh: MeshDoc::from_source(source), lod: Vec::new() })))?;
        } else if component == "terrain" {
            let mut candidate = Object::empty();
            (info.add)(&mut candidate, value).map_err(|e| CommandError::Reflect(e.at(component)))?;
            self.stage_terrain(oid, candidate.terrain_spec)?;
        } else {
            let old_script = self.script_path(oid);
            (info.add)(&mut self.scene[oid], value).map_err(|e| CommandError::Reflect(e.at(component)))?;
            self.scene.reconcile_camera(oid);
            self.script_written(oid, old_script);
        }
        let inverse = if before.is_absent() {
            Command::RemoveComponent { node: node.clone(), component: component.to_string() }
        } else {
            Command::Restore { node: node.clone(), state: before }
        };
        Ok(applied(inverse, vec![node.clone()]))
    }

    fn apply_remove(&mut self, node: &NodeId, component: &str) -> Result<Applied, CommandError> {
        let oid = self.node_object(node)?;
        let info = self.component_info(component)?;
        if info.required {
            return Err(CommandError::RequiredComponent { component: component.to_string() });
        }
        let before = self
            .component_state(oid, component)
            .ok_or_else(|| CommandError::UnknownComponent { name: component.to_string(), suggestions: Vec::new() })?;
        if before.is_absent() {
            return Err(CommandError::NoSuchComponent { node: node.clone(), component: component.to_string() });
        }
        let old_script = self.script_path(oid);
        if component == "terrain" {
            self.stage_terrain(oid, None)?;
        } else {
            (info.remove)(&mut self.scene[oid]);
        }
        self.scene.reconcile_camera(oid);
        self.script_written(oid, old_script);
        Ok(applied(Command::Restore { node: node.clone(), state: before }, vec![node.clone()]))
    }

    fn script_path(&self, oid: ObjectId) -> Option<String> {
        self.scene.get(oid).and_then(|o| o.script()).map(|s| s.path.clone())
    }

    /// Tells the scene what a write to the `script` component did (`old` = the script path before it): a new or
    /// removed script changes the list of scripted objects; a changed path restarts the script; the same path with
    /// other props asks the script host to copy the props into the running instance.
    fn script_written(&mut self, oid: ObjectId, old: Option<String>) {
        let new = self.script_path(oid);
        match (&old, &new) {
            (Some(a), Some(b)) if a == b => self.scene.mark_script_props_changed(oid),
            (Some(_), Some(_)) => self.scene.restart_script(oid),
            _ => self.scene.reconcile_script(oid),
        }
    }

    fn component_info(&self, name: &str) -> Result<&'static crate::registry::ComponentInfo, CommandError> {
        let reg = registry();
        reg.component(name).ok_or_else(|| CommandError::UnknownComponent {
            name: name.to_string(),
            suggestions: did_you_mean(name, reg.components.iter().map(|c| c.name)),
        })
    }

    pub(crate) fn mesh_state(&self, o: &Object) -> Option<MeshState> {
        // The mesh of a solid is made from its component.
        if o.solid.is_some() {
            return None;
        }
        // A soft body is written with the mesh it was made of, not with the bent one.
        let doc = |m: MeshId| {
            let m = self.assets.rest_mesh(m);
            MeshDoc { source: self.assets.mesh_source(m).clone(), handle: Some(m) }
        };
        o.mesh.map(|m| MeshState { mesh: doc(m), lod: o.lod.iter().map(|&(d, m)| (d, doc(m))).collect() })
    }

    /// The exact state of a registry component of an object. `None` for an unknown name.
    pub fn component_state(&self, oid: ObjectId, name: &str) -> Option<ComponentState> {
        let o = self.scene.get(oid)?;
        Some(match name {
            "transform" => ComponentState::Transform(o.transform),
            "material" => ComponentState::Material(o.material),
            "body" => ComponentState::Body(o.body.clone()),
            "body2d" => ComponentState::Body2d(o.body2d.clone()),
            "vehicle" => ComponentState::Vehicle(o.vehicle.clone()),
            "cloth" => ComponentState::Cloth(o.cloth.clone()),
            "light" => ComponentState::Light(o.light),
            "particles" => ComponentState::Particles(o.emitter.clone()),
            "trail" => ComponentState::Trail(o.trail),
            "spline" => ComponentState::Spline(o.spline.clone()),
            "animator" => ComponentState::Animator(o.animator.clone()),
            "camera" => ComponentState::Camera(o.camera),
            "script" => ComponentState::Script(o.script.clone()),
            "decal" => ComponentState::Decal(o.decal.clone()),
            "reflection_probe" => ComponentState::ReflectionProbe(o.reflection_probe),
            "water" => ComponentState::Water(o.water),
            "foliage" => ComponentState::Foliage(o.foliage.clone()),
            "hair" => ComponentState::Hair(o.hair.clone()),
            "camera_rig" => ComponentState::CameraRig(o.camera_rig),
            "destructible" => ComponentState::Destructible(o.destructible.clone()),
            "terrain" => ComponentState::Terrain(o.terrain_spec.clone()),
            "nav_agent" => ComponentState::NavAgent(o.nav_agent.clone()),
            "sequence" => ComponentState::Sequence(o.sequence.clone()),
            "sound" => ComponentState::Sound(o.sound.clone()),
            "soft_body" => ComponentState::SoftBody(o.soft_body.clone()),
            "blocks" => ComponentState::Blocks(o.blocks.clone()),
            "solid" => ComponentState::Solid(o.solid.clone()),
            "nav_obstacle" => ComponentState::NavObstacle(o.nav_obstacle.clone()),
            "mesh" => ComponentState::Mesh(self.mesh_state(o)),
            _ => return None,
        })
    }

    fn apply_state(&mut self, oid: ObjectId, state: ComponentState) -> Result<(), CommandError> {
        match state {
            ComponentState::Transform(t) => self.scene[oid].transform = t,
            ComponentState::Material(m) => self.scene[oid].material = m,
            ComponentState::Body(b) => {
                body_exclusive(b.is_some() && self.scene[oid].body2d.is_some(), "a 2D body").map_err(|e| e.at("body"))?;
                self.scene[oid].body = b;
            }
            ComponentState::Body2d(b) => {
                if let Some(b) = &b {
                    body_exclusive(self.scene[oid].body.is_some(), "a 3D body")
                        .and_then(|()| b.validate_shapes())
                        .map_err(|e| e.at("body2d"))?;
                }
                self.scene[oid].body2d = b;
            }
            ComponentState::Vehicle(v) => self.scene[oid].vehicle = v,
            ComponentState::Cloth(c) => self.scene[oid].cloth = c,
            ComponentState::Light(l) => self.scene[oid].light = l,
            ComponentState::Particles(p) => self.scene[oid].emitter = p,
            ComponentState::Trail(t) => self.scene[oid].trail = t,
            ComponentState::Spline(s) => self.scene[oid].spline = s,
            ComponentState::Animator(a) => self.scene[oid].animator = a,
            ComponentState::Decal(d) => self.scene[oid].decal = d,
            ComponentState::ReflectionProbe(p) => self.scene[oid].reflection_probe = p,
            ComponentState::Water(p) => self.scene[oid].water = p,
            ComponentState::Foliage(p) => self.scene[oid].foliage = p,
            ComponentState::Hair(h) => self.scene[oid].hair = h,
            ComponentState::CameraRig(r) => self.scene[oid].camera_rig = r,
            ComponentState::Destructible(d) => self.scene[oid].destructible = d,
            ComponentState::Terrain(t) => self.stage_terrain(oid, t)?,
            ComponentState::NavAgent(a) => self.scene[oid].nav_agent = a,
            ComponentState::Sequence(s) => self.scene[oid].sequence = s,
            ComponentState::Sound(s) => self.scene[oid].sound = s,
            ComponentState::SoftBody(s) => self.scene[oid].soft_body = s,
            ComponentState::Blocks(b) => self.scene[oid].blocks = b,
            ComponentState::Solid(s) => self.scene[oid].solid = s,
            ComponentState::NavObstacle(o) => self.scene[oid].nav_obstacle = o,
            ComponentState::Camera(c) => {
                self.scene.set_camera_node(oid, c);
            }
            ComponentState::Script(s) => {
                let old = self.script_path(oid);
                self.scene[oid].script = s;
                self.script_written(oid, old);
            }
            // Handled by `apply_inner` (the environment belongs to no object).
            ComponentState::Environment(_) => unreachable!("an environment state is restored through @environment"),
            ComponentState::Prefab(_) => unreachable!("prefab metadata is restored through its instance root"),
            ComponentState::Mesh(None) => {
                let o = &mut self.scene[oid];
                o.mesh = None;
                o.lod.clear();
                o.local_bounds = Aabb::EMPTY;
            }
            ComponentState::Mesh(Some(ms)) => {
                let (mesh, lod) = self.resolve_mesh_state(&ms)?;
                let bounds = self.assets.mesh_bounds(mesh);
                let o = &mut self.scene[oid];
                o.mesh = Some(mesh);
                o.lod = lod;
                o.local_bounds = bounds;
            }
        }
        Ok(())
    }

    fn resolve_mesh_state(&mut self, ms: &MeshState) -> Result<(MeshId, Vec<(f32, MeshId)>), CommandError> {
        let mesh = self.resolve_mesh(&ms.mesh)?;
        let mut lod = Vec::with_capacity(ms.lod.len());
        for (d, m) in &ms.lod {
            lod.push((*d, self.resolve_mesh(m)?));
        }
        Ok((mesh, lod))
    }

    /// The mesh a [`MeshDoc`] stands for: its handle when still valid, an existing mesh with the same recipe, or a
    /// new one built from the recipe.
    fn resolve_mesh(&mut self, d: &MeshDoc) -> Result<MeshId, CommandError> {
        if let Some(h) = d.handle
            && self.assets.mesh(h).is_some()
            && self.assets.mesh_source(h) == &d.source
        {
            return Ok(h);
        }
        if d.source == MeshSource::RuntimeOnly {
            return Err(CommandError::Invalid("a runtime-only mesh (made by code) cannot be rebuilt: it has no recipe".into()));
        }
        if let Some(id) = self.assets.mesh_with_source(&d.source) {
            return Ok(id);
        }
        self.assets.add_mesh_from(&d.source).map_err(CommandError::Invalid)
    }

    // ----- Hierarchy -------------------------------------------------------------------------------------

    fn apply_reparent(&mut self, node: &NodeId, parent: Option<&NodeId>, index: Option<usize>) -> Result<Applied, CommandError> {
        let oid = self.node_object(node)?;
        let new_parent = parent.map(|p| self.node_object(p)).transpose()?;
        if let (Some(p), Some(pid)) = (new_parent, parent) {
            let mut cur = Some(p);
            while let Some(c) = cur {
                if c == oid {
                    return Err(CommandError::Cycle { node: node.clone(), parent: pid.clone() });
                }
                cur = self.scene.get(c).and_then(|o| o.parent);
            }
            if self.depth(p) + self.scene_height(oid) > MAX_DEPTH {
                return Err(too_deep());
            }
        }
        let old_parent = self.scene[oid].parent;
        let old_parent_id = old_parent.and_then(|p| self.node_id(p));
        let old_index = self.sibling_index(oid);
        self.scene.set_parent(oid, new_parent).map_err(CommandError::Invalid)?;
        // A new parent has it last already; the parent it had needs to be told.
        match (new_parent, index.or((old_parent == new_parent).then_some(usize::MAX))) {
            (Some(p), Some(i)) => self.place_child(p, oid, i),
            (None, Some(i)) => {
                self.scene.place_root(oid, i);
            }
            _ => {}
        }
        let inverse = Command::Reparent { node: node.clone(), parent: old_parent_id, index: old_index };
        Ok(applied(inverse, vec![node.clone()]))
    }

    /// Nodes from the root down to this one (a root: 1).
    fn depth(&self, oid: ObjectId) -> usize {
        let (mut n, mut cur) = (0, Some(oid));
        while let Some(o) = cur.and_then(|c| self.scene.get(c)) {
            n += 1;
            cur = o.parent;
        }
        n
    }

    /// Levels of the subtree (1 = no children).
    fn scene_height(&self, oid: ObjectId) -> usize {
        let mut max = 0;
        let mut stack = vec![(oid, 1)];
        while let Some((o, d)) = stack.pop() {
            max = max.max(d);
            stack.extend(self.command_children(o).map(|child| (child, d + 1)));
        }
        max
    }

    /// Position of an object among its siblings: the children of its parent, or the roots of the scene.
    fn sibling_index(&self, oid: ObjectId) -> Option<usize> {
        match self.scene.get(oid)?.parent {
            Some(p) => self.command_children(p).position(|c| c == oid),
            None => self.scene.root_index(oid),
        }
    }

    /// Moves `child` (already a child of `parent`) to `index` among the children (clamped).
    fn place_child(&mut self, parent: ObjectId, child: ObjectId, index: usize) {
        let kids = &mut self.scene[parent].children;
        if let Some(from) = kids.iter().position(|c| *c == child) {
            kids.remove(from);
            let at = if self.scene[parent].terrain_spec.is_some() {
                let next = self.command_children(parent).nth(index);
                let kids = &self.scene[parent].children;
                next.and_then(|id| kids.iter().position(|&child| child == id)).unwrap_or(kids.len())
            } else {
                index.min(self.scene[parent].children.len())
            };
            self.scene[parent].children.insert(at, child);
        }
    }
}

fn too_deep() -> CommandError {
    CommandError::Invalid(format!("the nodes would be nested more than {MAX_DEPTH} levels deep"))
}

/// Levels of a document subtree, counted no further than `limit + 1`.
fn height(n: &NodeDoc, limit: usize) -> usize {
    let mut max = 0;
    let mut stack = vec![(n, 1)];
    while let Some((n, d)) = stack.pop() {
        max = max.max(d);
        if d <= limit {
            stack.extend(n.children.iter().map(|c| (c, d + 1)));
        }
    }
    max
}

fn reserved(node: &NodeId, command: &str) -> CommandError {
    CommandError::Invalid(format!("'{node}' is the scene environment, not a node: only SetProperty (and Restore) accept it, not {command}"))
}

fn applied(inverse: Command, changed: Vec<NodeId>) -> Applied {
    Applied { inverse, changed, resolved: None }
}

fn collect_ids(n: &NodeDoc, out: &mut Vec<NodeId>) {
    out.extend(n.id.iter().cloned());
    for c in &n.children {
        collect_ids(c, out);
    }
}

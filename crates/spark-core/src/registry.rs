//! The component registry over [`Object`] (ADR 0004, ADR 0005).
//!
//! An object is a node (name, visibility, hierarchy) plus a closed set of components: `transform`, `mesh`,
//! `material`, `body`, `body2d`, `vehicle`, `cloth`, `light`, `camera`, `particles`, `animator` and `script` (`script.props` is a
//! free-form map; `tags` is a plain list: see [`FieldDecision::Free`]).
//! [`registry()`] lists them with their field
//! metadata ([`TypeInfo`]) and four accessors each, so that scripts, the inspector, scene files and commands all read
//! and write an object the same way, with the same validation:
//!
//! ```
//! use spark_core::{Object, registry::registry};
//! use spark_reflect::Value;
//!
//! let mut o = Object::empty();
//! o.set_prop("transform.position.y", Value::Float(2.0)).unwrap();
//! assert_eq!(o.get_prop("transform.position.y"), Ok(Value::Float(2.0)));
//! let body = registry().component("body").unwrap();
//! (body.add)(&mut o, None).unwrap(); // a default dynamic body
//! o.set_prop("body.mass", Value::Float(80.0)).unwrap();
//! assert!(o.set_prop("body.mass", Value::Float(0.0)).is_err()); // masses must be greater than 0
//! ```
//!
//! The renderer, the physics sync and the scripting hot paths keep reading the typed fields of `Object` directly;
//! the registry is the dynamic door for everything else. The accessors copy the component (small `Copy`/`Clone`
//! structs), so they are not meant for per-frame work on thousands of objects.
//!
//! Adding a field to `Object` needs a decision here: see [`OBJECT_FIELDS`] and the exhaustive test next to it.

use spark_reflect::{FieldFlags, FieldInfo, FieldType, Reflect, ReflectError, TypeInfo, Value, did_you_mean, split_path};

use crate::anim_graph::AnimMachine;
use crate::assets::MeshId;
use crate::audio::SoundEmitter;
use crate::blocks::Blocks;
use crate::camera::CameraNode;
use crate::camera_rig::CameraRigComponent;
use crate::cloth::{Cloth, ClothMeta};
use crate::decal::DecalComponent;
use crate::destruction::DestructibleOptions;
use crate::hair::HairComponent;
use crate::material::Material;
use crate::mesh::Aabb;
use crate::nav::{NavAgent, NavObstacle};
use crate::particles::ParticleSpec;
use crate::physics::Body;
use crate::physics2d::Body2d;
use crate::reflection_probe::ReflectionProbeComponent;
use crate::scene::{Light, Object, ScriptComponent, Transform};
use crate::scenery::{FoliageComponent, WaterComponent};
use crate::sequence::Sequence;
use crate::soft::SoftBody;
use crate::solid::Solid;
use crate::spline::Spline;
use crate::terrain::TerrainComponent;
use crate::trail::TrailSpec;
use crate::vehicle::Vehicle;

/// Which Luau object the `lua` names of a component's fields belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LuaScope {
    /// Flat names on the object: `obj.position`, `obj.color`, `obj.mass`.
    Object,
    /// Members of a handle returned by the object: `obj.light.intensity` (flat `obj.color` is the material's).
    Handle(&'static str),
    /// Not exposed to Luau (the `camera` component: scripts use the `camera` global).
    None,
}

/// A component of an object and how to reach it.
#[derive(Clone, Copy, Debug)]
pub struct ComponentInfo {
    /// Registry (and file) name: `"body"`.
    pub name: &'static str,
    /// Field metadata (`TypeInfo` of the component struct). A function because a `static` initializer cannot call
    /// `Reflect::type_info()`; see [`ComponentInfo::info`].
    pub type_info: fn() -> &'static TypeInfo,
    /// Always present (`transform`, `material`): cannot be removed.
    pub required: bool,
    /// What the `lua` names of the fields refer to.
    pub lua: LuaScope,
    /// The whole component as a value; `None` = the object has no such component.
    pub get: fn(&Object) -> Option<Value>,
    /// Reads a path below the component (`"shape.radius"`, `"position.x"`; empty = the whole value).
    pub get_path: fn(&Object, &str) -> Result<Value, ReflectError>,
    /// Writes a path below the component with validation (empty path = replace the whole component).
    /// Errors when the object has no such component.
    pub set: fn(&mut Object, &str, Value) -> Result<(), ReflectError>,
    /// Adds the component with the given value, or with defaults for `None`. An existing component is replaced
    /// (like `obj:add_body()`). Fails for components that cannot be created from a value yet (`mesh`).
    pub add: fn(&mut Object, Option<&Value>) -> Result<(), ReflectError>,
    /// Removes the component. `false` when it was not there or is `required`.
    pub remove: fn(&mut Object) -> bool,
}

impl ComponentInfo {
    pub fn info(&self) -> &'static TypeInfo {
        (self.type_info)()
    }
}

/// All components, plus the node-level fields (`name`, `visible`).
#[derive(Debug)]
pub struct Registry {
    /// `TypeInfo` of the node fields: `name`, `visible`.
    pub node: fn() -> &'static TypeInfo,
    pub components: &'static [ComponentInfo],
}

/// The registry of components of [`Object`].
pub fn registry() -> &'static Registry {
    static REGISTRY: Registry = Registry {
        node: NodeProps::type_info,
        components: &[
            component::<Transform>(),
            component::<MeshRef>(),
            component::<Material>(),
            component::<Body>(),
            component::<Body2d>(),
            component::<Vehicle>(),
            component::<Cloth>(),
            component::<Light>(),
            component::<CameraNode>(),
            component::<ParticleSpec>(),
            component::<AnimMachine>(),
            component::<TrailSpec>(),
            component::<Spline>(),
            component::<ScriptComponent>(),
            component::<DecalComponent>(),
            component::<ReflectionProbeComponent>(),
            component::<WaterComponent>(),
            component::<FoliageComponent>(),
            component::<HairComponent>(),
            component::<Blocks>(),
            component::<Solid>(),
            component::<CameraRigComponent>(),
            component::<DestructibleOptions>(),
            component::<TerrainComponent>(),
            component::<NavAgent>(),
            component::<Sequence>(),
            component::<SoundEmitter>(),
            component::<SoftBody>(),
            component::<NavObstacle>(),
        ],
    };
    &REGISTRY
}

impl Registry {
    pub fn component(&self, name: &str) -> Option<&'static ComponentInfo> {
        self.components.iter().find(|c| c.name == name)
    }

    pub fn node_info(&self) -> &'static TypeInfo {
        (self.node)()
    }

    fn node_fields(&self) -> impl Iterator<Item = &'static str> {
        self.node_info().field_names().chain(std::iter::once("tags"))
    }

    /// Names a path can start with: the node fields and the components.
    fn head_names(&self) -> impl Iterator<Item = &'static str> {
        self.node_fields().chain(self.components.iter().map(|c| c.name))
    }

    fn unknown(&self, path: &str) -> ReflectError {
        // A prefab file spells a node override as "leaf/node.name", but a command
        // already targets the leaf. Suggest the root property; never rewrite the edit.
        let (head, rest) = split_path(path);
        let suggestions = match self.node_fields().find(|&field| head == "node" && field == rest) {
            Some(field) => vec![field],
            None => did_you_mean(head, self.head_names()),
        };
        ReflectError::UnknownField { ty: "Object", path: path.to_owned(), suggestions }
    }

    /// `"material.color"`, `"body.mass"`, `"transform.position.x"`, `"name"`, `"visible"`. The empty path is the whole object.
    pub fn get_prop(&self, o: &Object, path: &str) -> Result<Value, ReflectError> {
        if path.is_empty() {
            return Ok(self.snapshot(o));
        }
        let (head, rest) = split_path(path);
        if self.node_info().field(head).is_some() {
            return NodeProps::of(o).get(path);
        }
        if head == "tags" {
            return tags_get(o, rest);
        }
        let c = self.component(head).ok_or_else(|| self.unknown(path))?;
        if rest.is_empty() {
            return Ok((c.get)(o).unwrap_or(Value::None));
        }
        (c.get_path)(o, rest).map_err(|e| e.at(head))
    }

    /// Writes `path` (see [`Registry::get_prop`]) with validation: type, range, finite, read-only.
    pub fn set_prop(&self, o: &mut Object, path: &str, v: Value) -> Result<(), ReflectError> {
        let (head, rest) = split_path(path);
        if self.node_info().field(head).is_some() {
            let mut node = NodeProps::of(o);
            node.set(path, v)?;
            node.apply(o);
            return Ok(());
        }
        if head == "tags" {
            return tags_set(o, rest, &v);
        }
        let c = self.component(head).ok_or_else(|| self.unknown(path))?;
        (c.set)(o, rest, v).map_err(|e| e.at(head))
    }

    /// Node fields and every present component, as one map.
    fn snapshot(&self, o: &Object) -> Value {
        let mut pairs = Vec::new();
        if let Value::Map(node) = NodeProps::of(o).to_value() {
            pairs.extend(node);
        }
        for c in self.components {
            if let Some(v) = (c.get)(o) {
                pairs.push((c.name.to_string(), v));
            }
        }
        if !o.tags.is_empty() {
            pairs.push(("tags".to_string(), tags_value(o)));
        }
        Value::Map(pairs)
    }
}

/// `tags` is not a registry component (it is a list of strings, a plain key of a node in files, ADR 0003) but it is
/// addressed like one by paths and commands: `"tags"` is the whole list, written with a list of strings.
fn tags_value(o: &Object) -> Value {
    Value::List(o.tags.iter().map(|t| Value::Str(t.clone())).collect())
}

fn tags_get(o: &Object, rest: &str) -> Result<Value, ReflectError> {
    if !rest.is_empty() {
        return Err(ReflectError::UnknownField { ty: "tags", path: format!("tags.{rest}"), suggestions: Vec::new() });
    }
    Ok(tags_value(o))
}

fn tags_set(o: &mut Object, rest: &str, v: &Value) -> Result<(), ReflectError> {
    let path = || "tags".to_string();
    if !rest.is_empty() {
        return Err(ReflectError::UnknownField { ty: "tags", path: format!("tags.{rest}"), suggestions: Vec::new() });
    }
    let Value::List(items) = v else {
        return Err(ReflectError::WrongType { path: path(), expected: "list of strings", got: v.type_name() });
    };
    let mut tags = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        match item {
            Value::Str(s) => tags.push(s.as_str()),
            other => {
                return Err(ReflectError::WrongType { path: format!("tags[{i}]"), expected: "string", got: other.type_name() });
            }
        }
    }
    // An invalid tag (empty, too long) is reported as a value outside the allowed range of lengths.
    if let Some(bad) = tags.iter().find(|t| crate::scene::check_tag(t).is_err()) {
        return Err(ReflectError::OutOfRange { path: path(), value: bad.len() as f64, min: 1.0, max: crate::scene::MAX_TAG_LEN as f64 });
    }
    o.set_tags(&tags).map_err(|_| ReflectError::WrongType { path: path(), expected: "list of tags", got: "list" })
}

impl Object {
    /// Reads `"material.color"`, `"body.mass"`, `"transform.position.x"`, `"name"`, ... through the registry.
    pub fn get_prop(&self, path: &str) -> Result<Value, ReflectError> {
        registry().get_prop(self, path)
    }

    /// Writes a property through the registry (validated). Errors name the path and, for unknown names, suggest the
    /// closest ones.
    pub fn set_prop(&mut self, path: &str, value: Value) -> Result<(), ReflectError> {
        registry().set_prop(self, path, value)
    }
}

// ---------------------------------------------------------------------------------------------------------
// What every field of `Object` is

/// What the registry does with a field of [`Object`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldDecision {
    /// Node level (`name`, `visible`): addressed as `"name"` / `"visible"`.
    Node,
    /// Part of the named component.
    Component(&'static str),
    /// A plain list outside the reflection registry (`tags`, a key of the node in files): `FileNode::tags` and the
    /// path `"tags"` of [`Object::get_prop`] / `set_prop` and of commands.
    Free(&'static str),
    /// The hierarchy (`parent`, `children`, the order of the roots): changed with `Scene::set_parent` /
    /// `Scene::place_root` and by the `Reparent` command.
    Hierarchy,
    /// A cache derived from other fields (`local_bounds` from the mesh): never stored or edited.
    Derived,
    /// Runtime state of the engine (`interp`): not data of the document.
    Runtime,
}

/// A decision for every field of [`Object`]. Adding a field to `Object` fails the test
/// `every_object_field_has_a_registry_decision` until the field is listed here.
pub const OBJECT_FIELDS: &[(&str, FieldDecision)] = &[
    ("name", FieldDecision::Node),
    ("transform", FieldDecision::Component("transform")),
    ("mesh", FieldDecision::Component("mesh")),
    ("lod", FieldDecision::Component("mesh")),
    ("material", FieldDecision::Component("material")),
    ("visible", FieldDecision::Node),
    // The stable id is not a property (never set through a path); `crate::node_id` owns it.
    ("node_id", FieldDecision::Runtime),
    ("body", FieldDecision::Component("body")),
    ("body2d", FieldDecision::Component("body2d")),
    ("vehicle", FieldDecision::Component("vehicle")),
    ("terrain", FieldDecision::Runtime),
    ("cloth", FieldDecision::Component("cloth")),
    ("light", FieldDecision::Component("light")),
    ("script", FieldDecision::Component("script")),
    ("camera", FieldDecision::Component("camera")),
    ("emitter", FieldDecision::Component("particles")),
    ("trail", FieldDecision::Component("trail")),
    ("spline", FieldDecision::Component("spline")),
    ("animator", FieldDecision::Component("animator")),
    ("decal", FieldDecision::Component("decal")),
    ("reflection_probe", FieldDecision::Component("reflection_probe")),
    ("water", FieldDecision::Component("water")),
    ("foliage", FieldDecision::Component("foliage")),
    ("hair", FieldDecision::Component("hair")),
    ("camera_rig", FieldDecision::Component("camera_rig")),
    ("destructible", FieldDecision::Component("destructible")),
    ("terrain_spec", FieldDecision::Component("terrain")),
    ("nav_agent", FieldDecision::Component("nav_agent")),
    ("sequence", FieldDecision::Component("sequence")),
    ("sound", FieldDecision::Component("sound")),
    ("soft_body", FieldDecision::Component("soft_body")),
    ("blocks", FieldDecision::Component("blocks")),
    ("solid", FieldDecision::Component("solid")),
    ("nav_obstacle", FieldDecision::Component("nav_obstacle")),
    ("tags", FieldDecision::Free("tags")),
    ("parent", FieldDecision::Hierarchy),
    ("children", FieldDecision::Hierarchy),
    // The order of the roots (`Scene::roots`, `Reparent { parent: None, index }`).
    ("root_seq", FieldDecision::Hierarchy),
    ("local_bounds", FieldDecision::Derived),
    ("interp", FieldDecision::Runtime),
    ("transient", FieldDecision::Runtime),
];

// ---------------------------------------------------------------------------------------------------------
// Node fields as a reflected view

/// The node-level fields of an object, as a reflected struct (a copy: `name` and `visible`).
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct NodeProps {
    /// Name shown in the hierarchy and used by `find(name)`.
    #[reflect(lua = "name")]
    pub name: String,
    /// Drawn (children inherit it being off).
    #[reflect(lua = "visible")]
    pub visible: bool,
}

impl Default for NodeProps {
    fn default() -> Self {
        Self { name: String::new(), visible: true }
    }
}

impl NodeProps {
    fn of(o: &Object) -> Self {
        Self { name: o.name.clone(), visible: o.visible }
    }

    fn apply(self, o: &mut Object) {
        o.name = self.name;
        o.visible = self.visible;
    }
}

// ---------------------------------------------------------------------------------------------------------
// The `mesh` component: a view over `Object::mesh` + `Object::lod`

/// One level of detail: from `distance` meters away the object draws `mesh` instead.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct LodLevel {
    /// Distance from the camera, in meters, from which this mesh is drawn.
    #[reflect(range = 0.0..=f32::MAX, unit = "m", default = 0.0)]
    pub distance: f32,
    /// The mesh drawn (a runtime handle).
    #[reflect(readonly, transient, default = MeshId(0))]
    pub mesh: MeshId,
}

/// The mesh an object draws and its level-of-detail meshes (`Object::mesh`, `Object::lod`). Present when the object
/// has a mesh. Read-only for now: meshes are runtime handles until mesh recipes exist (step C-11).
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct MeshRef {
    /// The mesh drawn (a runtime handle).
    #[reflect(readonly, transient, lua = "mesh", default = MeshId(0))]
    pub mesh: MeshId,
    /// Level of detail: from each distance on the renderer draws that mesh instead of `mesh`.
    #[reflect(readonly, transient, lua = "lod", default = Vec::new())]
    pub lod: Vec<LodLevel>,
}

// ---------------------------------------------------------------------------------------------------------
// Accessors

/// A component stored in an [`Object`]. The accessors in [`ComponentInfo`] are the generic functions below.
trait Component: Reflect + Clone {
    const NAME: &'static str;
    const REQUIRED: bool;
    const LUA: LuaScope = LuaScope::Object;
    /// `false`: every write is refused (`mesh`).
    const WRITABLE: bool = true;

    fn load(o: &Object) -> Option<Self>;
    fn store(self, o: &mut Object);
    fn clear(o: &mut Object) -> bool;
    fn validate(&self, _: &Object) -> Result<(), ReflectError> {
        Ok(())
    }
    /// A new component with default values; `None` = cannot be created without a value.
    fn create() -> Option<Self>;
    /// A component from `add`.
    fn build(v: Option<&Value>) -> Result<Self, ReflectError> {
        match v {
            Some(v) => Self::from_value(v),
            None => Self::create().ok_or(ReflectError::ReadOnly { path: String::new() }),
        }
    }
}

fn absent() -> ReflectError {
    ReflectError::WrongType { path: String::new(), expected: "component", got: "none" }
}

fn c_get<C: Component>(o: &Object) -> Option<Value> {
    C::load(o).map(|c| c.to_value())
}

fn c_get_path<C: Component>(o: &Object, path: &str) -> Result<Value, ReflectError> {
    C::load(o).ok_or_else(absent)?.get(path)
}

fn c_set<C: Component>(o: &mut Object, path: &str, v: Value) -> Result<(), ReflectError> {
    if !C::WRITABLE {
        return Err(ReflectError::ReadOnly { path: path.to_string() });
    }
    let mut c = C::load(o).ok_or_else(absent)?;
    c.set(path, v)?;
    c.validate(o)?;
    c.store(o);
    Ok(())
}

fn c_add<C: Component>(o: &mut Object, v: Option<&Value>) -> Result<(), ReflectError> {
    if !C::WRITABLE {
        return Err(ReflectError::ReadOnly { path: String::new() });
    }
    let c = C::build(v)?;
    c.validate(o)?;
    c.store(o);
    Ok(())
}

fn c_remove<C: Component>(o: &mut Object) -> bool {
    !C::REQUIRED && C::clear(o)
}

const fn component<C: Component>() -> ComponentInfo {
    ComponentInfo {
        name: C::NAME,
        type_info: C::type_info,
        required: C::REQUIRED,
        lua: C::LUA,
        get: c_get::<C>,
        get_path: c_get_path::<C>,
        set: c_set::<C>,
        add: c_add::<C>,
        remove: c_remove::<C>,
    }
}

impl Component for Transform {
    const NAME: &'static str = "transform";
    const REQUIRED: bool = true;
    fn load(o: &Object) -> Option<Self> {
        Some(o.transform)
    }
    fn store(self, o: &mut Object) {
        o.transform = self;
    }
    fn clear(_: &mut Object) -> bool {
        false
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Material {
    const NAME: &'static str = "material";
    const REQUIRED: bool = true;
    fn load(o: &Object) -> Option<Self> {
        Some(o.material)
    }
    fn store(self, o: &mut Object) {
        o.material = self;
    }
    fn clear(_: &mut Object) -> bool {
        false
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Body {
    const NAME: &'static str = "body";
    const REQUIRED: bool = false;
    fn load(o: &Object) -> Option<Self> {
        o.body.clone()
    }
    fn store(self, o: &mut Object) {
        o.body = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.body.take().is_some()
    }
    fn validate(&self, o: &Object) -> Result<(), ReflectError> {
        body_exclusive(o.body2d.is_some(), "a 2D body")
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

pub(crate) fn body_exclusive(conflict: bool, other: &'static str) -> Result<(), ReflectError> {
    if conflict {
        Err(ReflectError::WrongType { path: String::new(), expected: "only one physics body per object", got: other })
    } else {
        Ok(())
    }
}

impl Component for Body2d {
    const NAME: &'static str = "body2d";
    const REQUIRED: bool = false;
    const LUA: LuaScope = LuaScope::None;
    fn load(o: &Object) -> Option<Self> {
        o.body2d.clone()
    }
    fn store(self, o: &mut Object) {
        o.body2d = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.body2d.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
    fn validate(&self, o: &Object) -> Result<(), ReflectError> {
        body_exclusive(o.body.is_some(), "a 3D body")?;
        self.validate_shapes()
    }
}

impl Component for Vehicle {
    const NAME: &'static str = "vehicle";
    const REQUIRED: bool = false;
    // Scripts reach it with `vehicle.of(obj)`, which returns a handle with the input fields and the wheel state.
    const LUA: LuaScope = LuaScope::Handle("vehicle");
    fn load(o: &Object) -> Option<Self> {
        o.vehicle.clone()
    }
    fn store(self, o: &mut Object) {
        o.vehicle = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.vehicle.take().is_some()
    }
    // A vehicle needs a dynamic body, but a scene reader validates every component against `Object::empty()`: the
    // cross-component rule lives where a car is actually attached (`vehicle.attach`), not here.
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Cloth {
    const NAME: &'static str = "cloth";
    const REQUIRED: bool = false;
    // Scripts reach it with `cloth.of(obj)`, which returns the live handle (wind, gust, pins, colliders).
    const LUA: LuaScope = LuaScope::Handle("cloth");
    fn load(o: &Object) -> Option<Self> {
        o.cloth.clone()
    }
    fn store(self, o: &mut Object) {
        o.cloth = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.cloth.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(ClothMeta::default().into())
    }
}

impl Component for Light {
    const NAME: &'static str = "light";
    const REQUIRED: bool = false;
    const LUA: LuaScope = LuaScope::Handle("light");
    fn load(o: &Object) -> Option<Self> {
        o.light
    }
    fn store(self, o: &mut Object) {
        o.light = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.light.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for CameraNode {
    const NAME: &'static str = "camera";
    const REQUIRED: bool = false;
    // Scripts reach the active camera node through the `camera` global; there are no `obj.fov` members.
    const LUA: LuaScope = LuaScope::None;
    fn load(o: &Object) -> Option<Self> {
        o.camera
    }
    fn store(self, o: &mut Object) {
        o.camera = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.camera.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for ParticleSpec {
    const NAME: &'static str = "particles";
    const REQUIRED: bool = false;
    // Scripts reach it through `obj:particles()`, whose handle has `rate`, `count`, `emitting`, `burst` and `remove`.
    const LUA: LuaScope = LuaScope::Handle("particles");
    fn load(o: &Object) -> Option<Self> {
        o.emitter.clone()
    }
    fn store(self, o: &mut Object) {
        o.emitter = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.emitter.take().is_some()
    }
    fn validate(&self, _: &Object) -> Result<(), ReflectError> {
        // `max` is the one limit the registry range cannot state: the engine caps every emitter at `MAX_PARTICLES`.
        if self.max == 0 || self.max as usize > crate::particles::MAX_PARTICLES {
            return Err(ReflectError::OutOfRange {
                path: "max".into(),
                value: f64::from(self.max),
                min: 1.0,
                max: crate::particles::MAX_PARTICLES as f64,
            });
        }
        self.check().map_err(|(path, expected)| ReflectError::WrongType { path, expected, got: "something else" })?;
        Ok(())
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for AnimMachine {
    const NAME: &'static str = "animator";
    const REQUIRED: bool = false;
    // Scripts start one with obj:animate({ ... }) (and read it with obj:animation_state()); the machine itself is
    // authoring data, edited by the inspector, a scene file or a command.
    const LUA: LuaScope = LuaScope::None;
    fn load(o: &Object) -> Option<Self> {
        o.animator.clone()
    }
    fn store(self, o: &mut Object) {
        o.animator = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.animator.take().is_some()
    }
    fn validate(&self, _: &Object) -> Result<(), ReflectError> {
        // The rules of a machine (names, references between states, condition syntax) are not a value range: the error
        // carries the field that is wrong and a reader of the file, the inspector or a command reports the sentence
        // (§AnimMachine::check§). This keeps a bad machine out of the object when it comes in through the registry.
        self.check().map_err(|message| {
            let path = message.split_once(": ").map_or(message.clone(), |(field, _)| field.to_string());
            ReflectError::WrongType { path, expected: "a machine its own rules accept", got: "a machine they reject" }
        })
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for TrailSpec {
    const NAME: &'static str = "trail";
    const REQUIRED: bool = false;
    // Scripts reach it through `trail.attach`, whose handle edits the component.
    const LUA: LuaScope = LuaScope::Handle("trail");
    fn load(o: &Object) -> Option<Self> {
        o.trail
    }
    fn store(self, o: &mut Object) {
        o.trail = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.trail.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Solid {
    const NAME: &'static str = "solid";
    const REQUIRED: bool = false;
    const LUA: LuaScope = LuaScope::Handle("solid");
    fn load(o: &Object) -> Option<Self> {
        o.solid.clone()
    }
    fn store(self, o: &mut Object) {
        o.solid = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.solid.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Blocks {
    const NAME: &'static str = "blocks";
    const REQUIRED: bool = false;
    const LUA: LuaScope = LuaScope::Handle("blocks");
    fn load(o: &Object) -> Option<Self> {
        o.blocks.clone()
    }
    fn store(self, o: &mut Object) {
        o.blocks = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.blocks.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for SoundEmitter {
    const NAME: &'static str = "sound";
    const REQUIRED: bool = false;
    const LUA: LuaScope = LuaScope::Handle("sound");
    fn load(o: &Object) -> Option<Self> {
        o.sound.clone()
    }
    fn store(self, o: &mut Object) {
        o.sound = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.sound.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for SoftBody {
    const NAME: &'static str = "soft_body";
    const REQUIRED: bool = false;
    const LUA: LuaScope = LuaScope::Handle("soft");
    fn load(o: &Object) -> Option<Self> {
        o.soft_body.clone()
    }
    fn store(self, o: &mut Object) {
        o.soft_body = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.soft_body.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Sequence {
    const NAME: &'static str = "sequence";
    const REQUIRED: bool = false;
    // Scripts reach it through `obj:sequence()`, whose handle plays it.
    const LUA: LuaScope = LuaScope::Handle("sequence");
    fn load(o: &Object) -> Option<Self> {
        o.sequence.clone()
    }
    fn store(self, o: &mut Object) {
        o.sequence = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.sequence.take().is_some()
    }
    fn validate(&self, _: &Object) -> Result<(), ReflectError> {
        self.check().map_err(|(path, expected)| ReflectError::WrongType { path, expected, got: "something else" })
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl Component for Spline {
    const NAME: &'static str = "spline";
    const REQUIRED: bool = false;
    // Scripts reach it through `spline.of`, whose handle samples and edits the curve.
    const LUA: LuaScope = LuaScope::Handle("spline");
    fn load(o: &Object) -> Option<Self> {
        o.spline.clone()
    }
    fn store(self, o: &mut Object) {
        o.spline = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.spline.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

// ---------------------------------------------------------------------------------------------------------
// The `script` component: `path` plus free-form `props`

fn script_props_info() -> &'static TypeInfo {
    static INFO: TypeInfo = TypeInfo {
        name: "ScriptProps",
        doc: "Values of the props the script declares, by name. The registry accepts any name; the script host checks them against the script.",
        fields: &[],
    };
    &INFO
}

fn script_info() -> &'static TypeInfo {
    static FIELDS: [FieldInfo; 2] = [
        FieldInfo {
            name: "path",
            ty: FieldType::Str,
            doc: "Game-relative path of the script module (src/door.luau). Changing it restarts the script.",
            default: || Value::Str(String::new()),
            range: None,
            step: None,
            unit: None,
            flags: FieldFlags::NONE,
            lua: None,
        },
        FieldInfo {
            name: "props",
            ty: FieldType::Struct(script_props_info),
            doc: "Initial values of the script's props, by name: `script.props.speed`. A change reaches a running script at its next frame.",
            default: || Value::Map(Vec::new()),
            range: None,
            step: None,
            unit: None,
            flags: FieldFlags::NONE,
            lua: None,
        },
    ];
    static INFO: TypeInfo =
        TypeInfo { name: "ScriptComponent", doc: "A Luau script attached to the object, with its prop values.", fields: &FIELDS };
    &INFO
}

fn check_prop(path: &str, v: &Value) -> Result<(), ReflectError> {
    let finite = |a: &[f32]| if a.iter().all(|x| x.is_finite()) { Ok(()) } else { Err(ReflectError::NotFinite { path: path.to_string() }) };
    match v {
        Value::Float(f) if !f.is_finite() => Err(ReflectError::NotFinite { path: path.to_string() }),
        Value::Vec2(a) => finite(a),
        Value::Vec3(a) => finite(a),
        Value::Vec4(a) | Value::Color(a) => finite(a),
        Value::List(items) => items.iter().enumerate().try_for_each(|(i, x)| check_prop(&format!("{path}[{i}]"), x)),
        Value::Map(pairs) | Value::Enum { fields: pairs, .. } => pairs.iter().try_for_each(|(k, x)| check_prop(&format!("{path}.{k}"), x)),
        _ => Ok(()),
    }
}

fn script_path_value(v: &Value) -> Result<String, ReflectError> {
    match v {
        Value::Str(s) if s.trim().is_empty() => {
            Err(ReflectError::WrongType { path: "path".into(), expected: "a file path", got: "empty string" })
        }
        Value::Str(s) => Ok(s.clone()),
        other => Err(ReflectError::WrongType { path: "path".into(), expected: "string", got: other.type_name() }),
    }
}

/// `script` is reflected by hand: `props` is a free-form map, so `script.props.<name>` addresses any name (the script
/// host validates names and types against what the script declares).
impl Reflect for ScriptComponent {
    fn type_info() -> &'static TypeInfo {
        script_info()
    }
    fn to_value(&self) -> Value {
        ScriptComponent::to_value(self)
    }
    fn from_value(v: &Value) -> Result<Self, ReflectError> {
        let s = ScriptComponent::from_value(v)?;
        script_path_value(&Value::Str(s.path.clone()))?;
        s.props.iter().try_for_each(|(k, x)| check_prop(&format!("props.{k}"), x))?;
        Ok(s)
    }
    fn get(&self, path: &str) -> Result<Value, ReflectError> {
        if path.is_empty() {
            return Ok(ScriptComponent::to_value(self));
        }
        let (head, rest) = split_path(path);
        match (head, rest) {
            ("path", "") => Ok(Value::Str(self.path.clone())),
            ("props", "") => Ok(Value::Map(self.props.clone())),
            ("props", name) => self.props.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).ok_or(ReflectError::UnknownField {
                ty: "script",
                path: path.to_string(),
                suggestions: Vec::new(),
            }),
            _ => Err(unknown_script_field(path)),
        }
    }
    fn set(&mut self, path: &str, v: Value) -> Result<(), ReflectError> {
        if path.is_empty() {
            *self = <Self as Reflect>::from_value(&v)?;
            return Ok(());
        }
        let (head, rest) = split_path(path);
        match (head, rest) {
            ("path", "") => self.path = script_path_value(&v)?,
            ("props", "") => {
                let Value::Map(pairs) = v else {
                    return Err(ReflectError::WrongType { path: "props".into(), expected: "map", got: v.type_name() });
                };
                pairs.iter().try_for_each(|(k, x)| check_prop(&format!("props.{k}"), x))?;
                self.props = pairs;
            }
            ("props", name) => {
                check_prop(path, &v)?;
                match (self.props.iter().position(|(k, _)| k == name), v) {
                    (Some(i), Value::None) => {
                        self.props.remove(i);
                    }
                    (None, Value::None) => {}
                    (Some(i), v) => self.props[i].1 = v,
                    (None, v) => self.props.push((name.to_string(), v)),
                }
            }
            _ => return Err(unknown_script_field(path)),
        }
        Ok(())
    }
}

fn unknown_script_field(path: &str) -> ReflectError {
    ReflectError::UnknownField { ty: "script", path: path.to_string(), suggestions: did_you_mean(split_path(path).0, ["path", "props"]) }
}

impl Component for ScriptComponent {
    const NAME: &'static str = "script";
    const REQUIRED: bool = false;
    // Scripts reach theirs through `obj.script` (the path), `obj:attach_script` and `self.<prop>`.
    const LUA: LuaScope = LuaScope::None;
    fn load(o: &Object) -> Option<Self> {
        o.script.clone()
    }
    fn store(self, o: &mut Object) {
        o.script = Some(self);
    }
    fn clear(o: &mut Object) -> bool {
        o.script.take().is_some()
    }
    fn create() -> Option<Self> {
        None
    }
    fn build(v: Option<&Value>) -> Result<Self, ReflectError> {
        match v {
            Some(v) => <Self as Reflect>::from_value(v),
            None => Err(ReflectError::WrongType { path: "path".into(), expected: "string", got: "none" }),
        }
    }
}

macro_rules! impl_optional_component {
    ($ty:ty, $name:literal, $field:ident) => {
        impl Component for $ty {
            const NAME: &'static str = $name;
            const REQUIRED: bool = false;
            fn load(o: &Object) -> Option<Self> {
                o.$field.clone()
            }
            fn store(self, o: &mut Object) {
                o.$field = Some(self);
            }
            fn clear(o: &mut Object) -> bool {
                o.$field.take().is_some()
            }
            fn create() -> Option<Self> {
                Some(Self::default())
            }
        }
    };
}

impl_optional_component!(DecalComponent, "decal", decal);
impl_optional_component!(ReflectionProbeComponent, "reflection_probe", reflection_probe);
impl_optional_component!(WaterComponent, "water", water);
impl_optional_component!(FoliageComponent, "foliage", foliage);
impl Component for HairComponent {
    const NAME: &'static str = "hair";
    const REQUIRED: bool = false;
    // Scripts reach it through `hair.grow`, whose handle edits the component.
    const LUA: LuaScope = LuaScope::Handle("hair");
    fn load(o: &Object) -> Option<Self> {
        o.hair.as_deref().cloned()
    }
    fn store(self, o: &mut Object) {
        o.hair = Some(Box::new(self));
    }
    fn clear(o: &mut Object) -> bool {
        o.hair.take().is_some()
    }
    fn create() -> Option<Self> {
        Some(Self::default())
    }
}

impl_optional_component!(CameraRigComponent, "camera_rig", camera_rig);
impl_optional_component!(DestructibleOptions, "destructible", destructible);
impl_optional_component!(TerrainComponent, "terrain", terrain_spec);
impl_optional_component!(NavAgent, "nav_agent", nav_agent);
impl_optional_component!(NavObstacle, "nav_obstacle", nav_obstacle);

impl Component for MeshRef {
    const NAME: &'static str = "mesh";
    const REQUIRED: bool = false;
    const WRITABLE: bool = false;
    fn load(o: &Object) -> Option<Self> {
        let mesh = o.mesh?;
        Some(Self { mesh, lod: o.lod.iter().map(|&(distance, mesh)| LodLevel { distance, mesh }).collect() })
    }
    fn store(self, o: &mut Object) {
        // Unreachable while `WRITABLE` is false; kept correct for when meshes get recipes.
        o.mesh = Some(self.mesh);
        o.lod = self.lod.iter().map(|l| (l.distance, l.mesh)).collect();
    }
    fn clear(o: &mut Object) -> bool {
        let had = o.mesh.is_some();
        o.mesh = None;
        o.lod.clear();
        o.local_bounds = Aabb::EMPTY;
        had
    }
    fn create() -> Option<Self> {
        None
    }
}

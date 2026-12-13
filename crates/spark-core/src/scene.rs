use std::fmt::Write as _;

use glam::{EulerRot, Mat4, Quat, Vec3};
use spark_reflect::{Reflect, ReflectEnum, ReflectError, Value};

use crate::anim_graph::AnimMachine;
use crate::assets::{CubemapId, MeshId};
use crate::camera::{Camera, CameraNode};
use crate::camera_rig::CameraRigComponent;
use crate::cloth::Cloth;
use crate::color::Color;
use crate::decal::DecalComponent;
use crate::destruction::DestructibleOptions;
use crate::material::Material;
use crate::math::look_rotation;
use crate::mesh::Aabb;
use crate::nav::{NavAgent, NavObstacle};
use crate::node_id::NodeId;
use crate::particles::ParticleSpec;
use crate::physics::Body;
use crate::physics2d::Body2d;
use crate::reflection_probe::{ProbeEdits, ReflectionProbe, ReflectionProbeComponent};
use crate::spline::Spline;
use crate::terrain::{TerrainComponent, TerrainId};
use crate::trail::TrailSpec;
use crate::vehicle::Vehicle;

pub use spark_types::ObjectId;

/// Local position, rotation and scale of an [Object] (relative to its parent, or the world).
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Transform {
    /// Position in meters.
    #[reflect(unit = "m", lua = "position")]
    pub position: Vec3,
    /// Rotation, reflected as Euler angles in degrees (pitch, yaw, roll; Y-X-Z order). The scripting API
    /// uses radians for the same angles.
    #[reflect(unit = "deg", lua = "rotation")]
    pub rotation: Quat,
    /// Scale per axis (1 = original size).
    #[reflect(lua = "scale")]
    pub scale: Vec3,
}

impl Transform {
    pub const IDENTITY: Self = Self { position: Vec3::ZERO, rotation: Quat::IDENTITY, scale: Vec3::ONE };
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// The `script` component (ADR 0005, section 4): a Luau script attached to an object, with the values of its
/// `props`. In a document it is the map `{ path = "src/door.luau", props = { open_angle = 90 } }`.
///
/// ```
/// use spark_core::scene::ScriptComponent;
/// use spark_reflect::Value;
///
/// let s = ScriptComponent { path: "src/door.luau".into(), props: vec![("speed".into(), Value::Int(2))] };
/// assert_eq!(ScriptComponent::from_value(&s.to_value()).unwrap(), s);
/// ```
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ScriptComponent {
    /// Game-relative path of the script module (`src/door.luau`).
    pub path: String,
    /// Initial values of the script's props, by name (they override the defaults the script declares).
    pub props: Vec<(String, Value)>,
}

impl ScriptComponent {
    pub fn new(path: &str) -> Self {
        Self { path: path.to_string(), props: Vec::new() }
    }

    /// The document form: a map with `path` and, when there are props, `props`.
    pub fn to_value(&self) -> Value {
        let mut pairs = vec![("path".to_string(), Value::Str(self.path.clone()))];
        if !self.props.is_empty() {
            pairs.push(("props".to_string(), Value::Map(self.props.clone())));
        }
        Value::Map(pairs)
    }

    /// Reads the document form. Unknown keys are errors with did-you-mean suggestions.
    pub fn from_value(v: &Value) -> Result<Self, ReflectError> {
        let Value::Map(pairs) = v else {
            return Err(ReflectError::WrongType { path: String::new(), expected: "map", got: v.type_name() });
        };
        let mut s = Self::default();
        let mut has_path = false;
        for (k, val) in pairs {
            match (k.as_str(), val) {
                ("path", Value::Str(p)) => {
                    s.path = p.clone();
                    has_path = true;
                }
                ("path", other) => {
                    return Err(ReflectError::WrongType { path: "path".into(), expected: "string", got: other.type_name() });
                }
                ("props", Value::Map(p)) => s.props = p.clone(),
                ("props", other) => {
                    return Err(ReflectError::WrongType { path: "props".into(), expected: "map", got: other.type_name() });
                }
                _ => {
                    return Err(ReflectError::UnknownField {
                        ty: "script",
                        path: k.clone(),
                        suggestions: spark_reflect::did_you_mean(k, ["path", "props"]),
                    });
                }
            }
        }
        if !has_path {
            return Err(ReflectError::WrongType { path: "path".into(), expected: "string", got: "none" });
        }
        Ok(s)
    }
}

/// Longest tag, in bytes.
pub const MAX_TAG_LEN: usize = 64;

/// A tag is a non-empty string of at most [`MAX_TAG_LEN`] bytes without control characters. Case matters
/// (`"Enemy"` and `"enemy"` are two tags).
pub fn check_tag(tag: &str) -> Result<(), String> {
    if tag.is_empty() {
        return Err("a tag cannot be empty".into());
    }
    if tag.len() > MAX_TAG_LEN {
        return Err(format!(
            "the tag '{}...' is too long ({} bytes, at most {MAX_TAG_LEN})",
            tag.chars().take(16).collect::<String>(),
            tag.len()
        ));
    }
    if tag.chars().any(char::is_control) {
        return Err(format!("the tag {tag:?} contains a control character"));
    }
    Ok(())
}

/// Something in the world: a transform plus an optional mesh.
#[derive(Clone, Debug)]
pub struct Object {
    pub name: String,
    /// Position relative to the parent (or the world if no parent).
    pub transform: Transform,
    pub mesh: Option<MeshId>,
    /// Level of detail: `(distance, mesh)` pairs. From `distance` meters away from the camera on
    /// the renderer draws that mesh instead of `mesh` (the entry with the largest distance that is
    /// reached wins; order does not matter). Picking, physics and bounds use `mesh`.
    pub lod: Vec<(f32, MeshId)>,
    pub material: Material,
    pub visible: bool,
    /// Rigid body simulated by the physics backend (`None` = not physical).
    pub body: Option<Body>,
    /// Planar body. Use either this or `body`, not both.
    pub body2d: Option<Body2d>,
    /// Raycast-wheel vehicle on this object's dynamic body (`None` = none). The physics step reads it, scripts drive it.
    pub vehicle: Option<Vehicle>,
    /// The terrain this object belongs to (`None` = not terrain). Chunks are drawn through it; the terrain's
    /// invisible collider object carries it so the physics backend builds a heightfield. Not saved or reflected.
    pub(crate) terrain: Option<TerrainId>,
    /// Verlet cloth (`None` = none): the `cloth` component, stepped by [`crate::cloth`] and drawn as this object's mesh.
    pub cloth: Option<Cloth>,
    /// Light emitted from the object's position (spot lights shine along -Z).
    pub light: Option<Light>,
    /// Particle emitter (`None` = none): the `particles` component, simulated by [`crate::particles`].
    pub emitter: Option<ParticleSpec>,
    /// Trail ribbon (`None` = none): the `trail` component, sampled by [`crate::trail`].
    pub trail: Option<TrailSpec>,
    /// A curve (`None` = none): the `spline` component, followed by `path.follow` or swept by `Mesh.extrude`.
    pub spline: Option<Spline>,
    /// Animation state machine with its blend spaces and event markers (`None` = none): the `animator` component,
    /// played by [`crate::animation`].
    pub animator: Option<AnimMachine>,
    /// Authored decal projection component.
    pub decal: Option<DecalComponent>,
    /// Authored reflection probe component.
    pub reflection_probe: Option<ReflectionProbeComponent>,
    /// Authored camera rig component.
    pub camera_rig: Option<CameraRigComponent>,
    /// Authored destructible fracture component.
    pub destructible: Option<DestructibleOptions>,
    /// Authored terrain component specification.
    pub terrain_spec: Option<TerrainComponent>,
    /// Authored navigation agent component.
    pub nav_agent: Option<NavAgent>,
    /// Authored navigation obstacle component.
    pub nav_obstacle: Option<NavObstacle>,
    /// Script attached to the object (`None` = none). Changed through [`Scene::set_script`] (or set before
    /// [`Scene::add`]) so that the scene can list the scripted objects in spawn order.
    pub(crate) script: Option<ScriptComponent>,
    /// The `camera` component (`None` = not a camera). Changed through [`Scene::set_camera_node`] (or set before
    /// [`Scene::add`], or by a command) so that the scene knows its camera nodes.
    pub(crate) camera: Option<CameraNode>,
    /// The `tags` component: free labels for finding objects (`find_all_tagged`). Never empty strings, no duplicates,
    /// in the order they were added. Changed with [`Object::set_tags`] / [`Object::add_tag`] / [`Object::remove_tag`].
    pub(crate) tags: Vec<String>,
    /// Stable id for commands and scene files, assigned lazily (see [`crate::node_id`]). Cleared by [`Scene::add`].
    pub(crate) node_id: Option<NodeId>,
    pub(crate) parent: Option<ObjectId>,
    /// Direct children (kept in sync by `Scene::set_parent` / `destroy`).
    pub(crate) children: Vec<ObjectId>,
    /// Place among the root objects: roots are ordered by this number (see [`Scene::roots`]). Set when the object
    /// becomes a root; meaningless while it has a parent.
    pub(crate) root_seq: u64,
    pub(crate) local_bounds: Aabb,
    /// Fixed-step interpolation state of simulated bodies (see [`Interp`]).
    pub(crate) interp: Option<Interp>,
    /// Made by the engine for this run (drawn particles): not part of scene files.
    pub(crate) transient: bool,
}

/// Local pose before and after the last fixed (physics) step. The renderer draws the object
/// in between (`Time::alpha`) so motion is smooth on any refresh rate. Teleports (game code
/// changing `position` / `rotation`) are detected and drawn without interpolation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interp {
    pub prev_position: Vec3,
    pub prev_rotation: Quat,
    pub position: Vec3,
    pub rotation: Quat,
}

impl Object {
    /// Empty object (a group / pivot).
    pub fn empty() -> Self {
        Self {
            name: String::new(),
            transform: Transform::default(),
            mesh: None,
            lod: Vec::new(),
            material: Material::default(),
            visible: true,
            body: None,
            body2d: None,
            vehicle: None,
            terrain: None,
            cloth: None,
            light: None,
            emitter: None,
            trail: None,
            spline: None,
            animator: None,
            decal: None,
            reflection_probe: None,
            camera_rig: None,
            destructible: None,
            terrain_spec: None,
            nav_agent: None,
            nav_obstacle: None,
            script: None,
            camera: None,
            tags: Vec::new(),
            node_id: None,
            parent: None,
            children: Vec::new(),
            root_seq: 0,
            local_bounds: Aabb::EMPTY,
            interp: None,
            transient: false,
        }
    }

    /// Made by the engine for this run (the drawn particles of an emitter): not the game's object. It is not found by
    /// name or tag, not picked, not listed by tools and not saved.
    pub fn is_transient(&self) -> bool {
        self.transient
    }

    /// The camera component, if the object is a camera node.
    pub fn camera(&self) -> Option<&CameraNode> {
        self.camera.as_ref()
    }

    /// The terrain this object belongs to, if any (chunks and the invisible heightfield collider).
    pub fn terrain(&self) -> Option<TerrainId> {
        self.terrain
    }

    /// The tags of the object, in the order they were added.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }

    /// Replaces the tags. Duplicates are dropped (the first one stays); an invalid tag is an error and nothing changes.
    pub fn set_tags<S: AsRef<str>>(&mut self, tags: &[S]) -> Result<(), String> {
        let mut out: Vec<String> = Vec::with_capacity(tags.len());
        for t in tags {
            let t = t.as_ref();
            check_tag(t)?;
            if !out.iter().any(|o| o == t) {
                out.push(t.to_string());
            }
        }
        self.tags = out;
        Ok(())
    }

    /// Adds a tag. `Ok(false)` when it was already there.
    pub fn add_tag(&mut self, tag: &str) -> Result<bool, String> {
        check_tag(tag)?;
        if self.has_tag(tag) {
            return Ok(false);
        }
        self.tags.push(tag.to_string());
        Ok(true)
    }

    /// Removes a tag. `false` when the object did not have it.
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        let before = self.tags.len();
        self.tags.retain(|t| t != tag);
        self.tags.len() != before
    }

    /// Mesh drawn at `distance` meters from the camera: the [`Object::lod`] entry with the
    /// largest distance not above `distance`, or [`Object::mesh`] when none is reached.
    pub fn mesh_at(&self, distance: f32) -> Option<MeshId> {
        self.lod.iter().filter(|(d, _)| *d <= distance).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, m)| *m).or(self.mesh)
    }

    /// Direct children of this object.
    pub fn child_ids(&self) -> &[ObjectId] {
        &self.children
    }

    /// Local matrix drawn this frame: interpolated between the last two fixed steps for
    /// simulated bodies (`alpha` 0..1), the plain local matrix otherwise.
    pub fn render_local_matrix(&self, alpha: f32) -> Mat4 {
        if let Some(i) = &self.interp
            && i.position == self.transform.position
            && i.rotation == self.transform.rotation
        {
            let p = i.prev_position.lerp(i.position, alpha);
            let r = i.prev_rotation.slerp(i.rotation, alpha);
            return Mat4::from_scale_rotation_translation(self.transform.scale, r, p);
        }
        self.local_matrix()
    }

    pub fn parent(&self) -> Option<ObjectId> {
        self.parent
    }

    /// The script attached to this object, if any.
    pub fn script(&self) -> Option<&ScriptComponent> {
        self.script.as_ref()
    }

    /// Stable node id, if one was assigned (see [`crate::World::node_id`]).
    pub fn node_id(&self) -> Option<&NodeId> {
        self.node_id.as_ref()
    }

    /// Mesh bounds in the object's own space (no transform applied).
    pub fn local_bounds(&self) -> Aabb {
        self.local_bounds
    }

    pub fn local_matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.transform.scale, self.transform.rotation, self.transform.position)
    }

    /// Rotates around the object's own X axis.
    pub fn rotate_x(&mut self, angle: f32) {
        self.transform.rotation = (self.transform.rotation * Quat::from_rotation_x(angle)).normalize();
    }

    /// Rotates around the object's own Y axis.
    pub fn rotate_y(&mut self, angle: f32) {
        self.transform.rotation = (self.transform.rotation * Quat::from_rotation_y(angle)).normalize();
    }

    /// Rotates around the object's own Z axis.
    pub fn rotate_z(&mut self, angle: f32) {
        self.transform.rotation = (self.transform.rotation * Quat::from_rotation_z(angle)).normalize();
    }

    pub fn translate(&mut self, delta: Vec3) {
        self.transform.position += delta;
    }

    /// Euler angles in radians (x = pitch, y = yaw, z = roll), applied in Y-X-Z order.
    pub fn euler(&self) -> Vec3 {
        let (y, x, z) = self.transform.rotation.to_euler(EulerRot::YXZ);
        Vec3::new(x, y, z)
    }

    pub fn set_euler(&mut self, angles: Vec3) {
        self.transform.rotation = Quat::from_euler(EulerRot::YXZ, angles.y, angles.x, angles.z);
    }

    /// Turns the object so its -Z axis points at `target` (in parent space).
    pub fn look_at(&mut self, target: Vec3) {
        if target != self.transform.position {
            self.transform.rotation = look_rotation(target - self.transform.position);
        }
    }

    /// Local -Z axis.
    pub fn forward(&self) -> Vec3 {
        self.transform.rotation * Vec3::NEG_Z
    }
}

/// Kind of a [`Light`].
#[derive(Clone, Copy, Debug, PartialEq, ReflectEnum)]
pub enum LightKind {
    /// Shines in all directions.
    #[reflect(name = "point")]
    Point,
    /// Cone along the object's -Z.
    #[reflect(name = "spot")]
    Spot {
        /// Full cone angle in radians (the scripting API uses degrees, 1 to 179).
        #[reflect(
            range = 1.0f32.to_radians()..=179.0f32.to_radians(),
            clamp,
            unit = "rad",
            lua = "angle",
            default = 45f32.to_radians()
        )]
        angle: f32,
        /// 0..1 = blurry edge.
        #[reflect(range = 0.0..=1.0, clamp, step = 0.01, lua = "softness", default = 0.3)]
        softness: f32,
    },
}

/// Point or spot light attached to an object. Reaches exactly `range` meters (smooth falloff).
///
/// The `lua` names of its fields are members of the Luau `obj.light` handle (`obj.light.intensity`), not of the
/// object itself (`obj.color` is the material color).
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Light {
    /// Point or spot (Luau: `light.type`, `"point"` / `"spot"`).
    #[reflect(lua = "type")]
    pub kind: LightKind,
    /// Light color.
    #[reflect(lua = "color")]
    pub color: Color,
    /// Brightness multiplier (0 = off). Must be 0 or more.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.05, lua = "intensity")]
    pub intensity: f32,
    /// Distance in meters where the light has faded out completely. Must be 0.01 m or more.
    #[reflect(range = 0.01..=f32::MAX, clamp, unit = "m", lua = "range")]
    pub range: f32,
    /// Casts shadows (a cube shadow map, see `RenderSettings::light_shadows`).
    #[reflect(lua = "shadows")]
    pub shadows: bool,
}

impl Default for Light {
    /// What `light(true)` / `add_light` give in scripts: a white point light, intensity 1, range 10 m.
    fn default() -> Self {
        Self::point(Color::WHITE, 1.0, 10.0)
    }
}

impl Light {
    /// Upper limit of point / spot lights one frame sends to the shader. This is the size of the per-frame light
    /// storage buffer (16 KiB at 64 bytes per light); a frame with more visible lights keeps the closest and
    /// reports the rest as dropped (see `FrameStats::lights_dropped`).
    pub const MAX_VISIBLE: usize = 256;
    /// Upper limit of `RenderSettings::light_shadows`.
    pub const MAX_SHADOWED: usize = 8;

    pub fn point(color: Color, intensity: f32, range: f32) -> Self {
        Self { kind: LightKind::Point, color, intensity, range, shadows: false }
    }

    pub fn spot(color: Color, intensity: f32, range: f32, angle: f32, softness: f32) -> Self {
        Self { kind: LightKind::Spot { angle, softness }, color, intensity, range, shadows: false }
    }
}

/// Directional light (the sun).
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Sun {
    /// Direction the light travels (points away from the sun).
    pub direction: Vec3,
    /// Light color.
    pub color: Color,
    /// Brightness multiplier.
    pub intensity: f32,
}

impl Default for Sun {
    /// The sun of a new [`Scene`].
    fn default() -> Self {
        Self { direction: Vec3::new(-0.4, -1.0, -0.3), color: Color::WHITE, intensity: 1.0 }
    }
}

/// Linear distance fog.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Fog {
    /// Fog color (distant objects fade into it).
    pub color: Color,
    /// Distance in meters where the fog starts.
    #[reflect(unit = "m")]
    pub near: f32,
    /// Distance in meters where objects are fully fogged.
    #[reflect(unit = "m")]
    pub far: f32,
}

impl Default for Fog {
    /// Gray fog from 10 m to 60 m (the scripting API's `fog(color)` distances).
    fn default() -> Self {
        Self { color: Color::GRAY, near: 10.0, far: 60.0 }
    }
}

/// Sky drawn behind every object (instead of the flat `background` color). It can also light
/// the scene (image-based lighting): see [`Sky::lighting`].
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Sky {
    /// Color straight up; the sky fades to `bottom` straight down (the horizon is halfway).
    pub top: Color,
    /// Color straight down.
    pub bottom: Color,
    /// Optional cubemap (photo or painted sky), drawn over the gradient (a runtime handle).
    #[reflect(readonly, transient)]
    pub cubemap: Option<CubemapId>,
    /// How much of the cubemap covers the gradient, 0..1.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub blend: f32,
    /// Image-based lighting strength. 0 = off (objects use the flat `ambient` color);
    /// above 0 the sky replaces the ambient light (blue from above, ground color from below)
    /// and PBR surfaces reflect it.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.05)]
    pub lighting: f32,
}

impl Sky {
    /// Two-color gradient sky.
    pub fn gradient(top: Color, bottom: Color) -> Self {
        Self { top, bottom, cubemap: None, blend: 1.0, lighting: 0.0 }
    }

    /// Cubemap sky (see [`crate::Assets::load_cubemap`]).
    pub fn cubemap(cubemap: CubemapId) -> Self {
        Self { cubemap: Some(cubemap), ..Self::default() }
    }

    /// Sets the image-based lighting strength (0 = off).
    pub fn with_lighting(mut self, lighting: f32) -> Self {
        self.lighting = lighting.max(0.0);
        self
    }
}

impl Default for Sky {
    fn default() -> Self {
        Self::gradient(Color::rgb(0.38, 0.62, 0.92), Color::rgb(0.22, 0.2, 0.18))
    }
}

/// One bit per physical slot, including fixed bodies and edits not classified yet.
/// Backends read in slot order even when edits arrive out of order or a slot is reused.
/// An immutable query always validates the live component, not just this hint.
#[derive(Clone, Debug, Default)]
struct BodySlots {
    words: Vec<u64>,
}

impl BodySlots {
    fn include(&mut self, index: u32) {
        let word = (index / u64::BITS) as usize;
        if self.words.len() <= word {
            self.words.resize(word + 1, 0);
        }
        self.words[word] |= 1 << (index % u64::BITS);
    }

    fn remove(&mut self, index: u32) {
        if let Some(word) = self.words.get_mut((index / u64::BITS) as usize) {
            *word &= !(1 << (index % u64::BITS));
        }
    }

    fn indices(&self) -> impl Iterator<Item = u32> {
        self.words.iter().enumerate().flat_map(|(i, &word)| {
            let mut remaining = word;
            std::iter::from_fn(move || {
                if remaining == 0 {
                    return None;
                }
                let index = i as u32 * u64::BITS + remaining.trailing_zeros();
                remaining &= remaining - 1;
                Some(index)
            })
        })
    }
}

#[derive(Clone, Debug)]
struct Slot {
    generation: u32,
    object: Option<Object>,
    /// This physical slot is already in Scene::runtime_candidates, possibly pending revalidation.
    listed_for_runtime: bool,
    /// Included in the fixed-step interpolation list until checked after the next edit.
    listed_for_interp: bool,
    /// Only allocated on a mutable borrow of a probe node. Not serialized, like the runtime candidate flag.
    probe_edits: Option<Box<ProbeEdits>>,
}

impl Slot {
    fn has_runtime_component(&self) -> bool {
        self.object.as_ref().is_some_and(|o| o.emitter.is_some() || o.trail.is_some() || o.animator.is_some())
    }

    fn track_body_edit(&mut self, index: u32, candidates: &mut Vec<u32>, bodies: &mut BodySlots) {
        // A retired slot may still have an interpolation list entry. Mark the new generation
        // independently, before deciding whether the interpolation list needs another entry.
        bodies.include(index);
        if !self.listed_for_interp {
            self.listed_for_interp = true;
            candidates.push(index);
        }
    }

    fn has_interp_candidate(&self) -> bool {
        self.object.as_ref().is_some_and(|o| o.body.is_some() || o.body2d.is_some() || o.interp.is_some())
    }

    fn track_runtime(&mut self, index: u32, candidates: &mut Vec<u32>) {
        if !self.listed_for_runtime {
            self.listed_for_runtime = true;
            candidates.push(index);
        }
    }
}

// A handle must not accidentally resolve in another Scene, including a freshly loaded editor document.
// Snapshot installation reserves generations here too: the snapshot may come from another process.
static NEXT_GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// All objects plus camera and lighting.
#[derive(Clone, Debug)]
pub struct Scene {
    slots: Vec<Slot>,
    /// Authored emitters, trails and animators, plus slots exposed mutably since the last sync.
    /// Derived, never part of a snapshot. Slot reuse is resolved against the current generation.
    runtime_candidates: Vec<u32>,
    runtime_revision: u64,
    /// Physical slots with moving bodies or unclassified mutable edits. Interpolation used
    /// to walk every static decoration twice per fixed step, even in a scene with no movers.
    interp_candidates: Vec<u32>,
    body_slots: BodySlots,
    /// Reused by nested subtree removals and retained for the duration of a game frame.
    /// Full handles (including generation); derived state, never serialized.
    retired: Vec<ObjectId>,
    free: Vec<u32>,
    count: usize,
    pub camera: Camera,
    pub sun: Sun,
    pub ambient: Color,
    pub background: Color,
    pub fog: Option<Fog>,
    /// Sky behind everything; `None` = clear to `background`.
    pub sky: Option<Sky>,
    /// Objects that have a script, in the order the scripts were attached (a monotonic sequence number, not the slot
    /// index, so the order does not depend on slot reuse). Sorted by sequence number.
    scripted: Vec<(u64, ObjectId)>,
    script_seq: u64,
    /// Bumped whenever `scripted` changes (the script host compares it to skip work).
    script_epoch: u64,
    /// Objects with a `camera` component, in the order the components were added (empty in nearly every game: the
    /// camera sync points check this first and return).
    camera_nodes: Vec<ObjectId>,
    /// Objects whose script props were changed by a command while the script may be running: the script host copies
    /// the new values into the live instance at its next sync ([`Scene::take_script_props_changed`]).
    script_props_changed: Vec<ObjectId>,
    /// Last number given to a root object ([`Object::root_seq`]).
    root_seq: u64,
    /// Bumped by every change that can reach an object (`get_mut`, `add`, `destroy`, ...): a reader that saw this
    /// number knows the objects are as it left them. See [`Scene::revision`].
    revision: u64,
}

/// Scene revisions come from one process-wide counter, so two scenes never share a number: a reader that remembered a
/// revision cannot mistake a replaced scene for the one it saw.
fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            runtime_candidates: Vec::new(),
            runtime_revision: 0,
            interp_candidates: Vec::new(),
            body_slots: BodySlots::default(),
            retired: Vec::new(),
            free: Vec::new(),
            count: 0,
            camera: Camera::default(),
            sun: Sun::default(),
            ambient: Color::rgb(0.35, 0.38, 0.45),
            background: Color::rgb(0.08, 0.09, 0.12),
            fog: None,
            sky: None,
            scripted: Vec::new(),
            script_seq: 0,
            script_epoch: 0,
            camera_nodes: Vec::new(),
            script_props_changed: Vec::new(),
            root_seq: 0,
            revision: next_revision(),
        }
    }

    /// A number that changes whenever an object may have changed: any mutable access, a spawn or a destroy. Equal
    /// numbers mean the objects (transforms, bodies, hierarchy) are untouched, so derived state such as the physics
    /// backend's copy does not need to be rebuilt. It is conservative: a `get_mut` that writes nothing still bumps it.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Resets scene settings and objects without recycling live or previously issued handles.
    pub(crate) fn reset(&mut self) {
        self.clear_objects();
        let defaults = Self::new();
        self.camera = defaults.camera;
        self.sun = defaults.sun;
        self.ambient = defaults.ambient;
        self.background = defaults.background;
        self.fog = defaults.fog;
        self.sky = defaults.sky;
        self.script_props_changed.clear();
        self.root_seq = 0;
    }

    fn next_root_seq(&mut self) -> u64 {
        self.root_seq += 1;
        self.root_seq
    }

    /// The objects without a parent, in document order: the order they were created or became roots in, unless
    /// [`Scene::place_root`] moved them. This is the order of a scene file and of an editor's hierarchy; it does not
    /// depend on which slots the objects occupy. O(n log n): for tools, not for per-frame code.
    pub fn roots(&self) -> Vec<ObjectId> {
        let mut roots: Vec<(u64, ObjectId)> = self.iter().filter(|(_, o)| o.parent.is_none()).map(|(id, o)| (o.root_seq, id)).collect();
        roots.sort_unstable_by_key(|r| r.0);
        roots.into_iter().map(|r| r.1).collect()
    }

    /// Position of a root object in [`Scene::roots`]; `None` for an object with a parent (or one that does not exist).
    pub fn root_index(&self, id: ObjectId) -> Option<usize> {
        let o = self.get(id).filter(|o| o.parent.is_none())?;
        Some(self.iter().filter(|(_, x)| x.parent.is_none() && x.root_seq < o.root_seq).count())
    }

    /// Moves a root object to `index` among the roots (clamped). Returns false when the object is not a root.
    pub fn place_root(&mut self, id: ObjectId, index: usize) -> bool {
        if !self.get(id).is_some_and(|o| o.parent.is_none()) {
            return false;
        }
        let mut roots = self.roots();
        roots.retain(|r| *r != id);
        roots.insert(index.min(roots.len()), id);
        for r in roots {
            let seq = self.next_root_seq();
            self[r].root_seq = seq;
        }
        true
    }

    /// Objects with a `camera` component, in the order the components were added.
    pub fn camera_nodes(&self) -> &[ObjectId] {
        &self.camera_nodes
    }

    /// The camera node the scene renders with: the first of [`Scene::camera_nodes`] whose component is `active`. `None`
    /// (the usual case) leaves [`Scene::camera`] as the free-standing camera it always was.
    pub fn active_camera_node(&self) -> Option<ObjectId> {
        self.camera_nodes.iter().copied().find(|id| self.get(*id).and_then(|o| o.camera.as_ref()).is_some_and(|c| c.active))
    }

    /// Adds, replaces (`Some`) or removes (`None`) the camera component of an object. Returns false if the object does
    /// not exist. Does not move [`Scene::camera`]: call [`Scene::sync_camera_from_node`].
    pub fn set_camera_node(&mut self, id: ObjectId, camera: Option<CameraNode>) -> bool {
        let Some(o) = self.get_mut(id) else { return false };
        o.camera = camera;
        self.reconcile_camera(id);
        true
    }

    /// Makes the list of camera nodes agree with the object (after a component was written through the registry).
    pub(crate) fn reconcile_camera(&mut self, id: ObjectId) {
        let has = self.get(id).is_some_and(|o| o.camera.is_some());
        let listed = self.camera_nodes.contains(&id);
        match (has, listed) {
            (true, false) => self.camera_nodes.push(id),
            (false, true) => self.camera_nodes.retain(|c| *c != id),
            _ => {}
        }
    }

    /// World scale, rotation and position. A zero (or tiny) scale has no rotation in the matrix: it comes from the chain of
    /// parents then, never NaN.
    pub fn world_parts(&self, id: ObjectId) -> (Vec3, Quat, Vec3) {
        let m = self.world_matrix(id);
        let axes = [m.x_axis, m.y_axis, m.z_axis].map(|a| a.truncate().length());
        if axes.iter().all(|l| *l > 1e-6) {
            return m.to_scale_rotation_translation();
        }
        (Vec3::from_array(axes), self.rigid_rotation(id), m.w_axis.truncate())
    }

    /// Rotations composed through the hierarchy, without scale or shear. Compound bodies use this as their rigid frame.
    pub fn rigid_rotation(&self, id: ObjectId) -> Quat {
        let mut rotation = Quat::IDENTITY;
        let mut cur = Some(id);
        while let Some(o) = cur.and_then(|c| self.get(c)) {
            rotation = o.transform.rotation * rotation;
            cur = o.parent;
        }
        rotation.normalize()
    }

    /// World position and rotation of an object (its scale is ignored).
    fn world_pose(&self, id: ObjectId) -> (Vec3, Quat) {
        let Some(o) = self.get(id) else { return (Vec3::ZERO, Quat::IDENTITY) };
        if o.parent.is_none() {
            return (o.transform.position, o.transform.rotation);
        }
        let (_, rotation, position) = self.world_parts(id);
        (position, rotation)
    }

    /// Camera node -> [`Scene::camera`]: when there is an active camera node, the render camera takes its world pose
    /// and lens. Returns whether it did. With no camera nodes this is one empty-list check.
    pub fn sync_camera_from_node(&mut self) -> bool {
        if self.camera_nodes.is_empty() {
            return false;
        }
        let Some(id) = self.active_camera_node() else { return false };
        let (position, rotation) = self.world_pose(id);
        let Some(lens) = self[id].camera else { return false };
        self.camera.position = position;
        self.camera.rotation = rotation;
        lens.apply_to(&mut self.camera);
        true
    }

    /// [`Scene::camera`] -> camera node: after the free camera was changed (the Luau `camera` global), the active
    /// camera node takes its pose (in the parent's space) and lens, so that the scene file and the screen agree.
    /// Returns whether there was a node. With no camera nodes this is one empty-list check.
    pub fn sync_camera_to_node(&mut self) -> bool {
        if self.camera_nodes.is_empty() {
            return false;
        }
        let Some(id) = self.active_camera_node() else { return false };
        let cam = self.camera;
        let (position, rotation) = match self[id].parent {
            None => (cam.position, cam.rotation),
            Some(p) => {
                let parent = self.world_matrix(p);
                let (_, parent_rotation, _) = self.world_parts(p);
                (parent.inverse().transform_point3(cam.position), (parent_rotation.inverse() * cam.rotation).normalize())
            }
        };
        let o = &mut self[id];
        o.transform.position = position;
        o.transform.rotation = rotation;
        if let Some(lens) = &mut o.camera {
            lens.fov = cam.fov;
            lens.near = cam.near;
            lens.far = cam.far;
            lens.ortho = cam.ortho;
        }
        true
    }

    /// Objects with a script as `(sequence number, object)`, ordered by when the script was attached. A script that is
    /// replaced or re-attached gets a new, larger number.
    pub fn scripted(&self) -> &[(u64, ObjectId)] {
        &self.scripted
    }

    /// Changes whenever [`Scene::scripted`] does.
    pub fn script_epoch(&self) -> u64 {
        self.script_epoch
    }

    fn register_script(&mut self, id: ObjectId) {
        self.script_seq += 1;
        self.scripted.push((self.script_seq, id));
        self.script_epoch += 1;
    }

    fn unregister_script(&mut self, id: ObjectId) {
        self.scripted.retain(|(_, o)| *o != id);
        self.script_epoch += 1;
    }

    /// Attaches, replaces (`Some`) or removes (`None`) the script of an object. Returns false if the object does not
    /// exist. Attaching again counts as a new script: the script host restarts it.
    pub fn set_script(&mut self, id: ObjectId, script: Option<ScriptComponent>) -> bool {
        let Some(o) = self.get_mut(id) else { return false };
        let had = o.script.is_some();
        let has = script.is_some();
        o.script = script;
        if had {
            self.unregister_script(id);
        }
        if has {
            self.register_script(id);
        }
        true
    }

    /// Makes the list of scripted objects agree with the object (after the component was added or removed through the
    /// registry). A script that was there and still is keeps its place (and its running instance).
    pub(crate) fn reconcile_script(&mut self, id: ObjectId) {
        let has = self.get(id).is_some_and(|o| o.script.is_some());
        let listed = self.scripted.iter().any(|(_, o)| *o == id);
        match (has, listed) {
            (true, false) => self.register_script(id),
            (false, true) => self.unregister_script(id),
            _ => {}
        }
    }

    /// Starts the script of an object again (a new script as far as the script host is concerned): a changed path.
    pub(crate) fn restart_script(&mut self, id: ObjectId) {
        if self.get(id).is_some_and(|o| o.script.is_some()) {
            self.unregister_script(id);
            self.register_script(id);
        }
    }

    /// Remembers that the props of the object's script changed (see [`Scene::take_script_props_changed`]).
    pub(crate) fn mark_script_props_changed(&mut self, id: ObjectId) {
        if !self.script_props_changed.contains(&id) {
            self.script_props_changed.push(id);
        }
    }

    /// The objects whose script props were changed by commands since the last call (the script host applies them to
    /// the running instances). Empty, and free, in nearly every frame.
    pub fn take_script_props_changed(&mut self) -> Vec<ObjectId> {
        std::mem::take(&mut self.script_props_changed)
    }

    /// Script host -> document: replaces the prop values of the object's script component with what the running
    /// instance holds now, so that a capture (a scene save) keeps what the script changed. Unlike a write through the
    /// registry this does not restart the script and is not reported by [`Scene::take_script_props_changed`] (the
    /// values come from the instance). Returns false when the object has no script.
    pub fn store_script_props(&mut self, id: ObjectId, props: Vec<(String, Value)>) -> bool {
        match self.get_mut(id).and_then(|o| o.script.as_mut()) {
            Some(s) => {
                s.props = props;
                true
            }
            None => false,
        }
    }

    /// Adds an object. Prefer `World::spawn`, which also sets mesh bounds.
    pub fn add(&mut self, mut object: Object) -> ObjectId {
        self.revision = next_revision();
        #[allow(deprecated)] // `try_update` is newer than our Rust 1.89 minimum.
        let generation = NEXT_GENERATION
            .fetch_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |n| n.checked_add(1))
            .expect("object handle generation space exhausted");
        self.count += 1;
        object.children.clear();
        object.node_id = None; // ids are bound by `World` (a cloned object must not share one)
        let parent = object.parent.filter(|p| self.contains(*p));
        object.parent = parent;
        if parent.is_none() {
            object.root_seq = self.next_root_seq();
        }
        let id = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.generation = generation;
            slot.object = Some(object);
            ObjectId::from_raw(index, slot.generation)
        } else {
            self.slots.push(Slot {
                generation,
                object: Some(object),
                listed_for_runtime: false,
                listed_for_interp: false,
                probe_edits: None,
            });
            ObjectId::from_raw(self.slots.len() as u32 - 1, generation)
        };
        let slot = &mut self.slots[id.index() as usize];
        if slot.has_runtime_component() {
            slot.track_runtime(id.index(), &mut self.runtime_candidates);
        }
        if slot.has_interp_candidate() {
            slot.track_body_edit(id.index(), &mut self.interp_candidates, &mut self.body_slots);
        }
        if let Some(p) = parent {
            self[p].children.push(id);
        }
        if self[id].script.is_some() {
            self.register_script(id);
        }
        if self[id].camera.is_some() {
            self.camera_nodes.push(id);
        }
        id
    }

    /// Remove a subtree of a standalone scene. In a game always use [`crate::World::destroy_object`]
    /// so subsystem state and resources belonging to these handles are retired too.
    pub fn destroy_collect(&mut self, id: ObjectId) -> Vec<ObjectId> {
        let mut roots = std::slice::from_ref(&id);
        let batch = self.destroy_subtrees(&mut roots, |_, _| (), |_, _, ()| (), |_, _| false);
        self.retired.split_off(batch.start)
    }

    pub(crate) fn retired(&self) -> &[ObjectId] {
        &self.retired
    }

    pub(crate) fn truncate_retirements(&mut self, start: usize) {
        self.retired.truncate(start);
    }

    /// The visitor gets the object exactly once and passes its result to that object's children.
    /// Consume roots in order through the next subtree that requires an immediate cleanup;
    /// its separate runtime helpers must retire before the subsequent roots reuse their slots.
    pub(crate) fn destroy_subtrees<T: Copy>(
        &mut self,
        roots: &mut &[ObjectId],
        seed: impl Fn(&Scene, Option<ObjectId>) -> T,
        mut visit: impl FnMut(ObjectId, &Object, T) -> T,
        needs_cleanup: impl Fn(ObjectId, &Object) -> bool,
    ) -> std::ops::Range<usize> {
        let start = self.retired.len();
        let mut stack = Vec::new();
        let mut parents = Vec::new();
        let mut scripts = 0;
        let mut cameras = false;
        while let Some((&root, tail)) = roots.split_first() {
            *roots = tail;
            let Some(parent) = self.get(root).map(Object::parent) else { continue };
            let mut flush = false;
            if let Some(p) = parent {
                parents.push(p);
            }
            stack.push((root, seed(self, parent)));
            while let Some((id, parent_state)) = stack.pop() {
                let slot = &mut self.slots[id.index() as usize];
                if slot.generation != id.generation() {
                    continue;
                }
                let Some(object) = slot.object.take() else { continue };
                self.body_slots.remove(id.index());
                slot.probe_edits = None;
                scripts += u64::from(object.script.is_some());
                cameras |= object.camera.is_some();
                if !flush && !roots.is_empty() {
                    flush = needs_cleanup(id, &object);
                }
                let state = visit(id, &object, parent_state);
                stack.extend(object.children.into_iter().map(|child| (child, state)));
                self.free.push(id.index());
                self.count -= 1;
                self.retired.push(id);
            }
            if flush {
                break;
            }
        }
        let end = self.retired.len();
        if start == end {
            return start..end;
        }
        self.revision = next_revision();
        // Hundreds of siblings can be replaced at once. Compact each surviving parent and
        // each ordered index once instead of retaining once for every removed descendant.
        parents.sort_unstable();
        parents.dedup();
        for p in parents {
            let Some(parent) = self.get_mut(p) else { continue };
            let mut children = std::mem::take(&mut parent.children);
            children.retain(|&child| self.contains(child));
            self[p].children = children;
        }
        let slots = &self.slots;
        let live =
            |id: &ObjectId| slots.get(id.index() as usize).is_some_and(|slot| slot.generation == id.generation() && slot.object.is_some());
        if cameras {
            self.camera_nodes.retain(live);
        }
        if scripts != 0 {
            self.scripted.retain(|(_, id)| live(id));
            self.script_epoch += scripts;
        }
        self.script_props_changed.retain(live);
        start..end
    }

    /// Removes an object and all its children. Returns false if it did not exist.
    /// Crate-internal removal helper; external callers must always use [`crate::World::destroy_object`]
    /// so every `ObjectId` side-table across all subsystems is purged atomically.
    #[cfg(test)]
    pub(crate) fn destroy(&mut self, id: ObjectId) -> bool {
        !self.destroy_collect(id).is_empty()
    }

    /// Removes all objects (camera and lighting stay). Every old [`ObjectId`] becomes invalid.
    pub fn clear_objects(&mut self) {
        self.revision = next_revision();
        self.free.clear();
        self.retired.clear();
        self.script_props_changed.clear();
        self.runtime_candidates.clear();
        self.interp_candidates.clear();
        self.body_slots.words.clear();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            slot.object = None;
            slot.probe_edits = None;
            slot.listed_for_runtime = false;
            slot.listed_for_interp = false;
            self.free.push(i as u32);
        }
        self.free.reverse();
        self.count = 0;
        self.camera_nodes.clear();
        if !self.scripted.is_empty() {
            self.scripted.clear();
            self.script_epoch += 1;
        }
    }

    pub fn contains(&self, id: ObjectId) -> bool {
        self.get(id).is_some()
    }

    /// The live object in slot index (what ObjectId::index / the scene dump report), if any.
    pub fn id_of_index(&self, index: u32) -> Option<ObjectId> {
        let s = self.slots.get(index as usize)?;
        s.object.as_ref().map(|_| ObjectId::from_raw(index, s.generation))
    }

    pub fn get(&self, id: ObjectId) -> Option<&Object> {
        self.slots.get(id.index() as usize).filter(|s| s.generation == id.generation()).and_then(|s| s.object.as_ref())
    }

    fn probe_before_draw(&self, id: ObjectId) -> Option<ReflectionProbe> {
        let node = self.get(id)?;
        let spec = node.reflection_probe?;
        // The box is measured in world metres, even when its owner is nested under a scaled rig.
        // Resolve the hierarchy only for actual probes, not on every transform write.
        node.visible.then(|| spec.at(self.world_position(id)))
    }

    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut Object> {
        self.object_for_edit::<true>(id)
    }

    /// Edit only the local pose. A pose still invalidates world-space queries and probe
    /// history, but cannot add or remove a body, emitter, trail or animator.
    pub fn transform_mut(&mut self, id: ObjectId) -> Option<&mut Transform> {
        Some(&mut self.object_for_edit::<false>(id)?.transform)
    }

    fn object_for_edit<const COMPONENTS: bool>(&mut self, id: ObjectId) -> Option<&mut Object> {
        let previous = self.revision;
        self.revision = next_revision();
        let before = self.probe_before_draw(id);
        let slot = self.slots.get_mut(id.index() as usize).filter(|s| s.generation == id.generation())?;
        slot.object.as_ref()?;
        if COMPONENTS {
            // Callers of get_mut (including IndexMut) can replace components.
            slot.track_runtime(id.index(), &mut self.runtime_candidates);
            slot.track_body_edit(id.index(), &mut self.interp_candidates, &mut self.body_slots);
        } else if self.runtime_revision == previous {
            // Never bless a pending component change from a previous unrestricted borrow.
            self.runtime_revision = self.revision;
        }
        if before.is_some() || slot.probe_edits.is_some() {
            slot.probe_edits.get_or_insert_default().begin(before, self.revision);
        }
        slot.object.as_mut()
    }

    /// Last incompatible local probe edit, even if a component was removed and reattached on the
    /// same node between draws. The renderer separately checks the interpolated world-space centre.
    pub fn reflection_probe_revision(&self, id: ObjectId) -> u64 {
        let Some(slot) = self.slots.get(id.index() as usize).filter(|s| s.generation == id.generation()) else { return 0 };
        slot.probe_edits.as_ref().map_or(0, |edits| edits.compatible_since(self.probe_before_draw(id)))
    }

    /// The same order as Scene::iter, restricted to objects the three runtime sync passes need.
    /// Check direct edits only after the mutable borrow ended. The first pass prunes plain
    /// transforms and dead slots; subsequent passes reuse that work until another scene edit.
    pub(crate) fn runtime_objects(&mut self) -> impl Iterator<Item = (ObjectId, &Object)> {
        if self.runtime_revision != self.revision {
            self.runtime_candidates.retain(|&index| {
                let slot = &mut self.slots[index as usize];
                slot.listed_for_runtime = slot.has_runtime_component();
                slot.listed_for_runtime
            });
            self.runtime_candidates.sort_unstable();
            self.runtime_revision = self.revision;
        }
        let slots = &self.slots;
        self.runtime_candidates.iter().filter_map(move |&index| {
            let slot = &slots[index as usize];
            Some((ObjectId::from_raw(index, slot.generation), slot.object.as_ref()?))
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = (ObjectId, &Object)> {
        self.slots.iter().enumerate().filter_map(|(i, s)| s.object.as_ref().map(|o| (ObjectId::from_raw(i as u32, s.generation), o)))
    }

    /// Objects carrying a 3D or 2D body, in [`Scene::iter`] order, including helper bodies.
    /// Reads direct edits immediately, even between fixed steps or when physics is paused.
    pub fn body_objects(&self) -> impl Iterator<Item = (ObjectId, &Object)> {
        self.body_slots.indices().filter_map(|index| {
            let slot = &self.slots[index as usize];
            let object = slot.object.as_ref()?;
            (object.body.is_some() || object.body2d.is_some()).then_some((ObjectId::from_raw(index, slot.generation), object))
        })
    }

    /// The objects of the game: [`Scene::iter`] without the engine's own helpers ([`Object::is_transient`]). Use
    /// it for anything a game or a tool lists, finds or picks.
    pub fn objects(&self) -> impl Iterator<Item = (ObjectId, &Object)> {
        self.iter().filter(|(_, o)| !o.transient)
    }

    /// First object of the game with this name (engine helpers are not found).
    pub fn find(&self, name: &str) -> Option<ObjectId> {
        self.objects().find(|(_, o)| o.name == name).map(|(id, _)| id)
    }

    pub fn children(&self, id: ObjectId) -> Vec<ObjectId> {
        self.get(id).map(|o| o.children.clone()).unwrap_or_default()
    }

    /// Called before every fixed step: remembers the pose of every moving body.
    pub fn begin_interp_step(&mut self) {
        self.interp_candidates.retain(|&index| {
            let slot = &mut self.slots[index as usize];
            let Some(o) = slot.object.as_mut() else {
                slot.listed_for_interp = false;
                return false;
            };
            let kind = o.body.as_ref().map(|b| b.kind).or_else(|| o.body2d.as_ref().map(|b| b.kind));
            // Reuse the edit classification already needed for interpolation. Static bodies
            // stay queryable after leaving the interpolation list; plain decorations do not.
            if kind.is_none() {
                self.body_slots.remove(index);
            }
            let moving = kind.is_some_and(|kind| kind != crate::physics::BodyKind::Static);
            o.interp = moving.then_some(Interp {
                prev_position: o.transform.position,
                prev_rotation: o.transform.rotation,
                position: o.transform.position,
                rotation: o.transform.rotation,
            });
            slot.listed_for_interp = moving;
            moving
        });
    }

    /// Called after every fixed step (physics included): stores the new pose of moving bodies.
    pub fn end_interp_step(&mut self) {
        for &index in &self.interp_candidates {
            let Some(o) = self.slots[index as usize].object.as_mut() else { continue };
            if let Some(i) = &mut o.interp {
                i.position = o.transform.position;
                i.rotation = o.transform.rotation;
            }
        }
    }

    /// Number of slots (live + free). Object indices are `0..capacity()`.
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// World matrix and effective visibility of every object, indexed by `ObjectId::index`, in
    /// one O(n) pass (parents first). Simulated bodies are interpolated by `alpha` (see
    /// [`Object::render_local_matrix`]). The renderer calls this once per frame.
    pub fn compute_world_transforms(&self, alpha: f32, matrices: &mut Vec<Mat4>, visible: &mut Vec<bool>) {
        let n = self.slots.len();
        matrices.clear();
        matrices.resize(n, Mat4::IDENTITY);
        visible.clear();
        visible.resize(n, false);
        let mut stack: Vec<(u32, Mat4, bool)> = Vec::with_capacity(64);
        for (i, slot) in self.slots.iter().enumerate() {
            let Some(o) = &slot.object else { continue };
            if o.parent.is_some() {
                continue;
            }
            stack.push((i as u32, Mat4::IDENTITY, true));
            while let Some((idx, parent_m, parent_vis)) = stack.pop() {
                let Some(o) = self.slots[idx as usize].object.as_ref() else { continue };
                let m = parent_m * o.render_local_matrix(alpha);
                let vis = parent_vis && o.visible;
                matrices[idx as usize] = m;
                visible[idx as usize] = vis;
                for c in &o.children {
                    stack.push((c.index(), m, vis));
                }
            }
        }
    }

    /// Attaches `child` to `parent` (keeps the child's local transform), or detaches with `None`.
    pub fn set_parent(&mut self, child: ObjectId, parent: Option<ObjectId>) -> Result<(), String> {
        if !self.contains(child) {
            return Err("set_parent: child object does not exist".into());
        }
        if let Some(p) = parent {
            if !self.contains(p) {
                return Err("set_parent: parent object does not exist".into());
            }
            let mut cur = Some(p);
            while let Some(c) = cur {
                if c == child {
                    return Err("set_parent: would create a cycle (parent is a child of this object)".into());
                }
                cur = self.get(c).and_then(|o| o.parent);
            }
        }
        let old = self[child].parent;
        if old == parent {
            return Ok(());
        }
        if let Some(o) = old.and_then(|o| self.get_mut(o)) {
            o.children.retain(|c| *c != child);
        }
        match parent {
            Some(p) => self[p].children.push(child),
            // Detached: the last of the roots.
            None => {
                let seq = self.next_root_seq();
                self[child].root_seq = seq;
            }
        }
        self[child].parent = parent;
        Ok(())
    }

    /// Object-to-world matrix including all parents.
    pub fn world_matrix(&self, id: ObjectId) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(c) = cur {
            let Some(o) = self.get(c) else { break };
            m = o.local_matrix() * m;
            cur = o.parent;
            depth += 1;
            if depth > self.slots.len() {
                break; // cycle guard (set_parent prevents cycles)
            }
        }
        m
    }

    pub fn world_position(&self, id: ObjectId) -> Vec3 {
        self.world_matrix(id).transform_point3(Vec3::ZERO)
    }

    /// World-space bounds of the object's own mesh (children not included).
    pub fn world_bounds(&self, id: ObjectId) -> Aabb {
        match self.get(id) {
            Some(o) => o.local_bounds.transform(&self.world_matrix(id)),
            None => Aabb::EMPTY,
        }
    }

    /// Visible itself and all parents visible.
    pub fn is_visible(&self, id: ObjectId) -> bool {
        let mut cur = Some(id);
        while let Some(c) = cur {
            match self.get(c) {
                Some(o) if o.visible => cur = o.parent,
                _ => return false,
            }
        }
        true
    }

    /// Moves the object by a world-space offset (works with parents).
    pub fn translate_world(&mut self, id: ObjectId, delta: Vec3) {
        let local = match self.get(id).and_then(|o| o.parent) {
            Some(p) => self.world_matrix(p).inverse().transform_vector3(delta),
            None => delta,
        };
        if let Some(o) = self.get_mut(id) {
            o.transform.position += local;
        }
    }

    /// Moves the object up/down so its bottom rests on top of `target`. X/Z stay the same.
    pub fn place_on(&mut self, id: ObjectId, target: ObjectId) -> Result<(), String> {
        let top = self.world_bounds(target);
        if top.is_empty() {
            return Err("place_on: target has no mesh (no bounds)".into());
        }
        if !self.contains(id) {
            return Err("place_on: object does not exist".into());
        }
        let own = self.world_bounds(id);
        let bottom = if own.is_empty() { self.world_position(id).y } else { own.min.y };
        self.translate_world(id, Vec3::new(0.0, top.max.y - bottom, 0.0));
        Ok(())
    }

    /// Machine readable dump (JSON) of the camera and every object: for tests, CI and AI tools.
    pub fn dump_json(&self) -> String {
        self.dump_json_for_aspect(16.0 / 9.0)
    }

    /// Player diagnostics use the requested output size rather than a fixed widescreen projection.
    pub(crate) fn dump_json_for_aspect(&self, aspect: f32) -> String {
        fn esc(s: &str) -> String {
            let mut o = String::with_capacity(s.len() + 2);
            for ch in s.chars() {
                match ch {
                    '"' => o.push_str("\\\""),
                    '\\' => o.push_str("\\\\"),
                    c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                    c => o.push(c),
                }
            }
            o
        }
        fn v(x: Vec3) -> String {
            let f = |n: f32| if n.is_finite() { format!("{n:.4}") } else { "null".into() };
            format!("[{},{},{}]", f(x.x), f(x.y), f(x.z))
        }
        let c = &self.camera;
        let mut out = format!(
            "{{\"camera\":{{\"position\":{},\"forward\":{},\"fov\":{:.2},\"ortho\":{}}},\"objects\":[",
            v(c.position),
            v(c.forward()),
            c.fov,
            c.ortho.map_or("null".into(), |o| format!("{o:.3}"))
        );
        let (mut mats, mut vis) = (Vec::new(), Vec::new());
        self.compute_world_transforms(1.0, &mut mats, &mut vis);
        let view_proj = c.projection(aspect) * c.view();
        for (n, (id, o)) in self.objects().enumerate() {
            let i = id.index() as usize;
            let b = o.local_bounds.transform(&mats[i]);
            let e = o.euler();
            let in_view = if b.is_empty() { "null".to_string() } else { (vis[i] && bounds_in_view(&view_proj, &b)).to_string() };
            let tags = o.tags.iter().map(|t| format!("\"{}\"", esc(t))).collect::<Vec<_>>().join(",");
            let script = o.script.as_ref().map_or("null".into(), |s| format!("\"{}\"", esc(&s.path)));
            // The components that draw or act besides mesh, light and script, so a diagnosis does not call an emitter or
            // a cloth "nothing to draw".
            let components = [
                ("particles", o.emitter.is_some()),
                ("animator", o.animator.is_some()),
                ("cloth", o.cloth.is_some()),
                ("vehicle", o.vehicle.is_some()),
            ]
            .iter()
            .filter(|(_, on)| *on)
            .map(|(name, _)| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(",");
            let _ = write!(
                out,
                "{}{{\"id\":{},\"node_id\":{},\"name\":\"{}\",\"parent\":{},\"mesh\":{},\"position\":{},\"world_position\":{},\"rotation_deg\":{},\"scale\":{},\"visible\":{},\"bounds\":{},\"body\":{},\"body2d\":{},\"light\":{},\"in_view\":{},\"tags\":[{}],\"script\":{},\"components\":[{}]}}",
                if n > 0 { "," } else { "" },
                id.index(),
                o.node_id.as_ref().map_or("null".into(), |n| format!("\"{n}\"")),
                esc(&o.name),
                o.parent.map_or("null".into(), |p| p.index().to_string()),
                o.mesh.map_or("null".into(), |m| m.0.to_string()),
                v(o.transform.position),
                v(mats[i].w_axis.truncate()),
                v(Vec3::new(e.x.to_degrees(), e.y.to_degrees(), e.z.to_degrees())),
                v(o.transform.scale),
                vis[i],
                if b.is_empty() { "null".into() } else { format!("[{},{}]", v(b.min), v(b.max)) },
                o.body.as_ref().map_or("null".into(), |b| format!("{{\"kind\":\"{}\",\"velocity\":{}}}", b.kind.name(), v(b.velocity))),
                o.body2d.as_ref().map_or("null".into(), |b| format!(
                    "{{\"kind\":\"{}\",\"velocity\":{}}}",
                    b.kind.name(),
                    v(b.velocity.extend(0.0))
                )),
                o.light.is_some(),
                in_view,
                tags,
                script,
                components
            );
        }
        out.push_str("]}");
        out
    }

    /// Human/AI readable dump of the whole scene.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let c = &self.camera;
        let _ = writeln!(
            out,
            "Scene: {} objects | camera pos {} forward {} fov {:.0}",
            self.count,
            fmt_v(c.position),
            fmt_v(c.forward()),
            c.fov
        );
        let (mut mats, mut vis) = (Vec::new(), Vec::new());
        self.compute_world_transforms(1.0, &mut mats, &mut vis);
        // An explicit stack: deep hierarchies cannot overflow the real one.
        let mut stack: Vec<(ObjectId, usize)> = self.roots().into_iter().rev().map(|r| (r, 0)).collect();
        while let Some((id, depth)) = stack.pop() {
            let Some(o) = self.get(id) else { continue };
            self.dump_object(&mut out, id, o, depth, &mats[id.index() as usize]);
            stack.extend(o.children.iter().rev().map(|c| (*c, depth + 1)));
        }
        out
    }

    fn dump_object(&self, out: &mut String, id: ObjectId, o: &Object, depth: usize, world: &Mat4) {
        let name = if o.name.is_empty() { format!("#{}", id.index()) } else { format!("\"{}\" #{}", o.name, id.index()) };
        let e = o.euler();
        let b = o.local_bounds.transform(world);
        let indent = "  ".repeat(depth.min(64));
        let bounds = if b.is_empty() { "none".to_string() } else { format!("{}..{}", fmt_v(b.min), fmt_v(b.max)) };
        let _ = writeln!(
            out,
            "{}- {} mesh={} pos {} rot(deg) {} scale {} world-bounds {}{}",
            indent,
            name,
            o.mesh.map(|m| m.0.to_string()).unwrap_or_else(|| "-".into()),
            fmt_v(o.transform.position),
            fmt_v(Vec3::new(e.x.to_degrees(), e.y.to_degrees(), e.z.to_degrees())),
            fmt_v(o.transform.scale),
            bounds,
            if o.visible { "" } else { " HIDDEN" }
        );
        if let Some(l) = &o.light {
            let kind = match l.kind {
                LightKind::Point => "point".to_string(),
                LightKind::Spot { angle, .. } => format!("spot {:.0}deg", angle.to_degrees()),
            };
            let _ = writeln!(out, "{indent}  light: {kind} range {:.1} intensity {:.2}", l.range, l.intensity);
        }
    }
}

/// Whether a world-space box touches the view frustum: false when all its corners lie outside one clip plane.
fn bounds_in_view(view_proj: &Mat4, b: &Aabb) -> bool {
    let clip: Vec<glam::Vec4> = b.corners().iter().map(|c| *view_proj * c.extend(1.0)).collect();
    let outside = |f: fn(glam::Vec4) -> f32| clip.iter().all(|&p| f(p) < 0.0);
    !(outside(|p| p.x + p.w)
        || outside(|p| p.w - p.x)
        || outside(|p| p.y + p.w)
        || outside(|p| p.w - p.y)
        || outside(|p| p.z)
        || outside(|p| p.w - p.z))
}

fn fmt_v(v: Vec3) -> String {
    format!("({:.2}, {:.2}, {:.2})", v.x, v.y, v.z)
}

impl std::ops::Index<ObjectId> for Scene {
    type Output = Object;
    fn index(&self, id: ObjectId) -> &Object {
        self.get(id).unwrap_or_else(|| panic!("object #{} does not exist (destroyed?)", id.index()))
    }
}

impl std::ops::IndexMut<ObjectId> for Scene {
    fn index_mut(&mut self, id: ObjectId) -> &mut Object {
        self.get_mut(id).unwrap_or_else(|| panic!("object #{} does not exist (destroyed?)", id.index()))
    }
}
/// The slot bookkeeping of a Scene that no game API exposes: every slot with its generation (so an old
/// ObjectId stays invalid after the objects are replaced), the free list, and the ordering tables behind
/// Scene::scripted and Scene::camera_nodes. See crate::snapshot.
#[derive(Clone, Debug)]
pub(crate) struct SceneSlots {
    /// One entry per slot, in slot order: the generation it holds and its object (None = free).
    pub(crate) slots: Vec<(u32, Option<Object>)>,
    /// Free slots in the order the next Scene::add takes them.
    pub(crate) free: Vec<u32>,
    pub(crate) scripted: Vec<(u64, ObjectId)>,
    pub(crate) script_seq: u64,
    pub(crate) script_epoch: u64,
    pub(crate) camera_nodes: Vec<ObjectId>,
    pub(crate) root_seq: u64,
}

impl Scene {
    /// The slot bookkeeping a snapshot carries. The objects are cloned; the scene's camera, sun and
    /// environment are not part of it (the caller restores those).
    pub(crate) fn take_slots(&self) -> SceneSlots {
        SceneSlots {
            slots: self.slots.iter().map(|s| (s.generation, s.object.clone())).collect(),
            free: self.free.clone(),
            scripted: self.scripted.clone(),
            script_seq: self.script_seq,
            script_epoch: self.script_epoch,
            camera_nodes: self.camera_nodes.clone(),
            root_seq: self.root_seq,
        }
    }

    /// Installs slot bookkeeping from a snapshot: every object goes back to its original slot and generation, so
    /// ObjectIds taken before the snapshot resolve again and ones taken after it do not. The caller is responsible
    /// for a consistent SceneSlots (the snapshot validates its own); the object count follows the slots. The scene's
    /// camera, sun, ambient, background, fog and sky are left alone.
    pub(crate) fn put_slots(&mut self, state: SceneSlots) {
        // Only reserve after the whole snapshot has passed validation. A free slot also carries a stale
        // handle that must never become live again. Rewinding an older snapshot cannot lower the counter.
        if let Some(max) = state.slots.iter().map(|(generation, _)| *generation).max() {
            NEXT_GENERATION.fetch_max(max + 1, std::sync::atomic::Ordering::Relaxed);
        }
        self.revision = next_revision();
        let count = state.slots.iter().filter(|(_, o)| o.is_some()).count();
        self.slots = state
            .slots
            .into_iter()
            .map(|(generation, object)| Slot { generation, object, listed_for_runtime: false, listed_for_interp: false, probe_edits: None })
            .collect();
        self.runtime_candidates.clear();
        self.interp_candidates.clear();
        self.body_slots.words.clear();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.has_runtime_component() {
                slot.track_runtime(index as u32, &mut self.runtime_candidates);
            }
            if slot.has_interp_candidate() {
                slot.track_body_edit(index as u32, &mut self.interp_candidates, &mut self.body_slots);
            }
        }
        self.retired.clear();
        self.free = state.free;
        self.count = count;
        self.scripted = state.scripted;
        self.script_seq = state.script_seq;
        self.script_epoch = state.script_epoch;
        self.camera_nodes = state.camera_nodes;
        self.script_props_changed.clear();
        self.root_seq = state.root_seq;
    }

    /// The per-object values Scene::dump_json derives from its world transform pass, indexed by ObjectId::index:
    /// the world position, the world-space bounds, the effective visibility and in_view (None = the dump's null: no
    /// bounds, or the object and its parents are not visible). crate::snapshot uses it so that the canonical state
    /// text agrees with the dump byte for byte, including the interpolation the renderer sees.
    pub(crate) fn state_rows(&self) -> Vec<(Vec3, Aabb, bool, Option<bool>)> {
        let (mut mats, mut vis) = (Vec::new(), Vec::new());
        self.compute_world_transforms(1.0, &mut mats, &mut vis);
        let view_proj = self.camera.projection(16.0 / 9.0) * self.camera.view();
        self.slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let Some(o) = slot.object.as_ref() else {
                    return (Vec3::ZERO, Aabb::EMPTY, false, None);
                };
                let bounds = o.local_bounds.transform(&mats[i]);
                let in_view = if bounds.is_empty() { None } else { Some(vis[i] && bounds_in_view(&view_proj, &bounds)) };
                (mats[i].w_axis.truncate(), bounds, vis[i], in_view)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_probe_history_uses_world_metres_under_a_scaled_parent() {
        for typed in [false, true] {
            for (scale, step, compatible) in [(0.01, 3.0, true), (100.0, 0.03, false)] {
                let mut scene = Scene::new();
                let parent = scene.add(Object::empty());
                scene[parent].transform.scale = Vec3::splat(scale);
                let child = scene.add(Object::empty());
                scene.set_parent(child, Some(parent)).unwrap();
                scene[child].reflection_probe = Some(ReflectionProbeComponent {
                    size: Vec3::splat(4.0),
                    update: crate::reflection_probe::ProbeUpdate::Always,
                    ..Default::default()
                });
                let previous = scene.reflection_probe_revision(child);
                for x in [step, 0.0] {
                    if typed {
                        scene.transform_mut(child).unwrap().position.x = x;
                    } else {
                        scene[child].transform.position.x = x;
                    }
                }
                assert_eq!(scene.reflection_probe_revision(child) == previous, compatible, "parent scale {scale}");
            }
        }
    }

    #[test]
    fn lod_picks_the_farthest_reached_level() {
        let mut o = Object::empty();
        o.mesh = Some(MeshId(0));
        o.lod = vec![(40.0, MeshId(2)), (10.0, MeshId(1))]; // any order
        assert_eq!(o.mesh_at(0.0), Some(MeshId(0)));
        assert_eq!(o.mesh_at(9.9), Some(MeshId(0)));
        assert_eq!(o.mesh_at(10.0), Some(MeshId(1)));
        assert_eq!(o.mesh_at(39.0), Some(MeshId(1)));
        assert_eq!(o.mesh_at(1000.0), Some(MeshId(2)));
        assert_eq!(Object::empty().mesh_at(5.0), None);
    }
    use crate::physics::{Body, BodyKind};

    #[test]
    fn runtime_sync_tracks_direct_edits_reused_slots_and_restored_scenes_without_collecting_empty_spawns() {
        use crate::{Command, NodeDoc, SceneDoc, World};

        let mut world = World::new();
        let spawn = Command::Spawn { subtree: SceneDoc::new(NodeDoc::default()), parent: None, index: None };
        for _ in 0..128 {
            world.apply(&spawn).unwrap();
            assert!(world.scene.runtime_candidates.is_empty(), "assigning a node id should not grow the next sync");
        }
        let first = world.scene.id_of_index(0).unwrap();
        let last = world.scene.id_of_index(127).unwrap();
        world.scene[last].trail = Some(Default::default());
        world.scene.get_mut(first).unwrap().emitter = Some(Default::default());
        world.scene[first].name.push('a');
        let mut copy = world.scene.clone();
        world.apply(&spawn).unwrap(); // unrelated command must synchronize direct edits before the next frame
        assert!(world.particles.get(first).is_some() && world.trails.get(last).is_some());
        assert_eq!(world.scene.runtime_candidates, [first.index(), last.index()]);
        world.scene[first].emitter = None;
        world.scene[last].trail = None;
        world.apply(&spawn).unwrap();
        assert!(world.particles.get(first).is_none());
        assert!(!world.trails.get(last).unwrap().emitting);
        assert!(world.scene.runtime_candidates.is_empty());

        let mut object = Object::empty();
        object.animator = Some(Default::default());
        let animated = copy.add(object);
        let owners = |scene: &mut Scene| scene.runtime_objects().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(owners(&mut copy), [first, last, animated]);
        let saved = copy.take_slots();
        assert!(copy.destroy(first));
        let next = copy.add(Object::empty());
        assert_eq!(next.index(), first.index());
        assert_eq!(owners(&mut copy), [last, animated]);
        copy[next].trail = Some(Default::default());
        assert_eq!(owners(&mut copy), [next, last, animated]);
        copy.clear_objects();
        assert!(owners(&mut copy).is_empty());
        copy.put_slots(saved);
        assert_eq!(owners(&mut copy), [first, last, animated]);
    }

    #[test]
    fn clear_objects_invalidates_ids() {
        let mut s = Scene::new();
        let a = s.add(Object::empty());
        s.clear_objects();
        assert!(!s.contains(a));
        let b = s.add(Object::empty());
        assert_eq!(b.index(), a.index());
        assert!(!s.contains(a) && s.contains(b));
    }

    #[test]
    fn hierarchy_index_and_destroy() {
        let mut s = Scene::new();
        let root = s.add(Object::empty());
        let mut last = root;
        for _ in 0..10_000 {
            let mut o = Object::empty();
            o.transform.position = Vec3::X;
            o.parent = Some(last);
            last = s.add(o);
        }
        assert_eq!(s.children(root).len(), 1);
        let (mut m, mut v) = (Vec::new(), Vec::new());
        s.compute_world_transforms(1.0, &mut m, &mut v);
        assert!((m[last.index() as usize].w_axis.x - 10_000.0).abs() < 1e-2);
        assert!((s.world_position(last).x - m[last.index() as usize].w_axis.x).abs() < 1e-2);
        let other = s.add(Object::empty());
        s.set_parent(last, Some(other)).unwrap();
        assert_eq!(s.children(other), vec![last]);
        assert!(s.destroy(root)); // deep chain: no stack overflow
        assert_eq!(s.len(), 2);
        let json = s.dump_json();
        assert!(json.starts_with("{\"camera\"") && json.ends_with("]}"));
        assert!(s.destroy(other));
        assert!(s.is_empty());
    }

    /// The dump tells an agent what the camera sees: in front, behind and far to the side, plus tags and scripts.
    #[test]
    fn the_dump_reports_camera_visibility_tags_and_scripts() {
        let mut s = Scene::new();
        s.camera.position = Vec3::ZERO;
        s.camera.rotation = Quat::IDENTITY; // looks along -Z
        let mut add = |name: &str, at: Vec3| {
            let mut o = Object::empty();
            o.name = name.into();
            o.transform.position = at;
            o.local_bounds = Aabb { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) };
            if name == "ahead" {
                o.add_tag("target").unwrap();
            }
            s.add(o)
        };
        add("ahead", Vec3::new(0.0, 0.0, -5.0));
        add("behind", Vec3::new(0.0, 0.0, 5.0));
        add("aside", Vec3::new(-100.0, 0.0, -5.0));
        let hidden = add("hidden", Vec3::new(0.0, 0.0, -5.0));
        s[hidden].visible = false;
        s.add(Object::empty());
        let json: serde_json::Value = serde_json::from_str(&s.dump_json()).unwrap();
        let by = |n: &str| json["objects"].as_array().unwrap().iter().find(|o| o["name"] == n).unwrap().clone();
        assert_eq!(by("ahead")["in_view"], true);
        assert_eq!(by("behind")["in_view"], false);
        assert_eq!(by("aside")["in_view"], false);
        assert_eq!(by("hidden")["in_view"], false, "an invisible object is not in view");
        assert_eq!(by("")["in_view"], serde_json::Value::Null, "no bounds, no answer");
        assert_eq!(by("ahead")["tags"], serde_json::json!(["target"]));
        assert_eq!(by("behind")["script"], serde_json::Value::Null);
    }

    #[test]
    fn transform_edits_preserve_sparse_indices_and_pending_component_changes() {
        let mut scene = Scene::new();
        let ids: Vec<_> = (0..576).map(|_| scene.add(Object::empty())).collect();
        assert_eq!(scene.runtime_objects().count(), 0);
        let revision = scene.revision();
        for (i, &id) in ids.iter().enumerate() {
            scene.transform_mut(id).unwrap().position.x = i as f32;
        }
        assert_ne!(scene.revision(), revision);
        assert_eq!(scene.runtime_revision, scene.revision());
        assert!(scene.runtime_candidates.is_empty());
        assert!(scene.interp_candidates.is_empty());
        assert!(scene.body_slots.indices().next().is_none());

        // A generic borrow can add a component just before a pose edit. Its dirty bit
        // must survive; moving bodies still interpolate and static bodies remain queryable.
        let (mover, fixed) = (ids[4], ids[90]);
        scene[mover].body = Some(Body::dynamic());
        scene[fixed].body = Some(Body::fixed());
        scene[fixed].emitter = Some(Default::default());
        scene.transform_mut(fixed).unwrap().position.y = 5.0;
        assert_eq!(scene.runtime_objects().map(|(id, _)| id).collect::<Vec<_>>(), [fixed]);
        scene.begin_interp_step();
        scene.transform_mut(mover).unwrap().position.x = 8.0;
        scene.transform_mut(fixed).unwrap().position.y = 10.0;
        scene.end_interp_step();
        assert_eq!(scene[mover].render_local_matrix(0.5).w_axis.x, 6.0);
        assert_eq!(scene.interp_candidates, [mover.index()]);
        assert_eq!(scene.body_objects().map(|(id, _)| id).collect::<Vec<_>>(), [mover, fixed]);
        assert!(scene.destroy(mover));
        let next = scene.add(Object::empty());
        assert_eq!(mover.index(), next.index());
        assert!(scene.transform_mut(mover).is_none());
        assert_eq!(scene[next].transform, Transform::IDENTITY);
    }

    #[test]
    fn body_index_keeps_slot_order_across_direct_edits_reuse_and_rewind() {
        let mut scene = Scene::new();
        let ids: Vec<_> = (0..130).map(|_| scene.add(Object::empty())).collect();
        for &id in ids.iter().rev() {
            scene[id].visible = false;
        }
        scene[ids[128]].body2d = Some(Body2d::default());
        scene[ids[64]].body = Some(Body::dynamic());
        scene[ids[63]].body = Some(Body::fixed());
        scene[ids[0]].body2d = Some(Body2d::new(crate::physics::BodyKind::Static));
        let bodies = |s: &Scene| s.body_objects().map(|(id, _)| id).collect::<Vec<_>>();
        let original = [ids[0], ids[63], ids[64], ids[128]];
        assert_eq!(bodies(&scene), original);
        scene.begin_interp_step();
        assert_eq!(scene.body_slots.indices().collect::<Vec<_>>(), [0, 63, 64, 128]);
        assert_eq!(bodies(&scene), original);
        let saved = scene.take_slots();

        // No step between these operations: both solvers may be queried immediately.
        scene[ids[63]].body = None;
        *scene.get_mut(ids[128]).unwrap() = Object::empty();
        assert!(scene.destroy(ids[64]));
        let mut replacement = Object::empty();
        replacement.body2d = Some(Body2d::default());
        let next = scene.add(replacement);
        assert_eq!(next.index(), ids[64].index());
        assert_ne!(next, ids[64]);
        assert_eq!(bodies(&scene), [ids[0], next]);
        scene.clear_objects();
        assert!(bodies(&scene).is_empty());
        scene.put_slots(saved);
        assert_eq!(bodies(&scene), original);
    }

    #[test]
    fn interpolation_tracks_body_edits_reuse_and_snapshot_restore() {
        let mut scene = Scene::new();
        for _ in 0..128 {
            scene.add(Object::empty());
        }
        let mover = scene.add(Object::empty());
        scene[mover].body2d = Some(Default::default());
        let snapshot = scene.take_slots();
        scene.begin_interp_step();
        assert_eq!(scene.interp_candidates, [mover.index()]);
        scene[mover].transform.position.x = 2.0;
        scene.end_interp_step();
        assert_eq!(scene[mover].render_local_matrix(0.5).w_axis.x, 1.0);
        scene[mover].body2d = None;
        scene.begin_interp_step();
        assert!(scene.interp_candidates.is_empty());
        assert_eq!(scene[mover].render_local_matrix(0.5).w_axis.x, 2.0);
        scene[mover].body = Some(Body::dynamic());
        scene.begin_interp_step();
        assert!(scene.destroy(mover));
        let next = scene.add(Object::empty());
        assert_eq!(next.index(), mover.index());
        scene.end_interp_step();
        scene.begin_interp_step();
        assert!(scene.interp_candidates.is_empty());
        scene.put_slots(snapshot);
        scene.begin_interp_step();
        assert_eq!(scene.interp_candidates, [mover.index()]);
        scene[mover].transform.position.x = 6.0;
        scene.end_interp_step();
        assert_eq!(scene[mover].render_local_matrix(0.5).w_axis.x, 3.0);
    }

    #[test]
    fn interpolation_and_teleport() {
        let mut s = Scene::new();
        let mut o = Object::empty();
        o.body = Some(Body::dynamic());
        let id = s.add(o);
        s.begin_interp_step();
        s[id].transform.position = Vec3::new(1.0, 0.0, 0.0); // what physics would do
        s.end_interp_step();
        let half = s[id].render_local_matrix(0.5).w_axis.x;
        assert!((half - 0.5).abs() < 1e-5);
        s[id].transform.position = Vec3::new(10.0, 0.0, 0.0); // teleport by game code: no smear
        assert_eq!(s[id].render_local_matrix(0.5).w_axis.x, 10.0);
    }

    #[test]
    fn roots_keep_document_order_whatever_the_slots_are() {
        let mut s = Scene::new();
        let named = |s: &mut Scene, n: &str| {
            let mut o = Object::empty();
            o.name = n.into();
            s.add(o)
        };
        let names = |s: &Scene| s.roots().iter().map(|r| s[*r].name.clone()).collect::<Vec<_>>().join(" ");
        let (a, b, c) = (named(&mut s, "a"), named(&mut s, "b"), named(&mut s, "c"));
        assert_eq!(names(&s), "a b c");
        // A new root that reuses the slot of a destroyed one is still the last root.
        s.destroy(a);
        let d = named(&mut s, "d");
        assert_eq!(d.index(), a.index());
        assert_eq!(names(&s), "b c d");
        assert_eq!((s.root_index(b), s.root_index(c), s.root_index(d)), (Some(0), Some(1), Some(2)));
        // Moving roots around; the index is clamped.
        assert!(s.place_root(d, 0));
        assert_eq!(names(&s), "d b c");
        assert!(s.place_root(d, 99));
        assert_eq!(names(&s), "b c d");
        assert!(s.place_root(c, 0));
        assert_eq!(names(&s), "c b d");
        // A child is not a root; detached it becomes the last one.
        s.set_parent(b, Some(c)).unwrap();
        assert_eq!(names(&s), "c d");
        assert_eq!(s.root_index(b), None);
        assert!(!s.place_root(b, 0));
        s.set_parent(b, None).unwrap();
        assert_eq!(names(&s), "c d b");
        assert!(s.dump().find("\"c\"").unwrap() < s.dump().find("\"d\"").unwrap());
    }

    #[test]
    fn destroyed_object_returns_none() {
        let mut s = Scene::new();
        let a = s.add(Object::empty());
        assert!(s.get(a).is_some());
        assert!(s.destroy(a));
        assert!(s.get(a).is_none());
        assert!(s.get_mut(a).is_none());
    }

    #[test]
    fn set_parent_cycle_detected() {
        let mut s = Scene::new();
        let a = s.add(Object::empty());
        let b = s.add(Object::empty());
        s.set_parent(b, Some(a)).unwrap();
        // a is parent of b, so making a a child of b would create a cycle
        let err = s.set_parent(a, Some(b));
        assert!(err.is_err());
        assert!(err.unwrap_err().contains("cycle"));
    }

    #[test]
    fn interpolation_teleport_detection() {
        let mut s = Scene::new();
        let mut obj = Object::empty();
        obj.body = Some(Body { kind: BodyKind::Dynamic, ..Default::default() });
        let id = s.add(obj);
        s.begin_interp_step();
        s.end_interp_step();
        // Teleport: change position after end_interp_step
        s[id].transform.position = Vec3::new(100.0, 0.0, 0.0);
        // render_local_matrix should NOT interpolate (teleport detected)
        let m = s[id].render_local_matrix(0.5);
        let p = m.w_axis.truncate();
        assert_eq!(p, Vec3::new(100.0, 0.0, 0.0));
    }

    #[test]
    fn interpolation_normal_motion() {
        let mut s = Scene::new();
        let mut obj = Object::empty();
        obj.body = Some(Body { kind: BodyKind::Dynamic, ..Default::default() });
        obj.transform.position = Vec3::new(0.0, 0.0, 0.0);
        let id = s.add(obj);
        s.begin_interp_step();
        // Simulate physics moving the object
        s[id].transform.position = Vec3::new(10.0, 0.0, 0.0);
        s.end_interp_step();
        // At alpha=0.5, should be at (5, 0, 0)
        let m = s.get(id).unwrap().render_local_matrix(0.5);
        let p = m.w_axis.truncate();
        assert!((p.x - 5.0).abs() < 1e-3, "expected 5.0, got {}", p.x);
    }
}

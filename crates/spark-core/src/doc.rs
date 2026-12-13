//! The scene document: the format-independent model of a `.scene` / `.prefab` file (ADR 0003), plus
//! [`capture`] (world -> document) and [`instantiate`] (document -> world).
//!
//! The document is **flat**, like the file: a list of [`FileNode`]s in depth-first pre-order, each naming its
//! parent by id. Components are kept as reflection [`Value`]s in their file/inspector form (rotations as Euler angles
//! in degrees, spot angles in radians as the registry stores them; the TOML crate converts units and spellings), so
//! the document can carry what the engine does not interpret yet (`camera`, `script`, prefab overrides) and a file can
//! be read, validated and written without a `World`. The exact, typed subtree form of [`crate::command`]
//! ([`crate::SceneDoc`], [`crate::NodeDoc`]) stays what in-process undo uses; `instantiate` goes through it.
//!
//! ```
//! use spark_core::{World, doc::{capture, instantiate}};
//! use spark_reflect::Value;
//!
//! let mut w = World::new();
//! let a = w.spawn_empty();
//! w.scene[a].name = "Door".into();
//! let file = capture(&mut w);
//! assert_eq!(file.nodes.len(), 1);
//! assert_eq!(file.nodes[0].name, "Door");
//!
//! let mut other = World::new();
//! instantiate(&file, &mut other).unwrap();
//! assert_eq!(capture(&mut other), file);
//! ```
//!
//! Nothing here parses or prints text and there is no serde: that is `spark-scene`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use spark_reflect::{FieldFlags, FieldType, Reflect, ReflectEnum, ReflectError, TypeInfo, Unit, Value, did_you_mean};

use crate::color::Color;
use crate::command::{Command, CommandError, MeshDoc, MeshState, NodeDoc, SceneDoc};
use crate::material::{MATERIAL_ASSETS, Material};
use crate::mesh_source::MeshSource;
use crate::node_id::NodeId;
use crate::particles::ParticleSpec;
use crate::registry::registry;
use crate::scene::{Fog, Object, ObjectId, Scene, ScriptComponent, Sky, Sun};
use crate::world::World;

/// Registry components whose file form is a plain map instead of a table of declared fields: `script` (free-form
/// props, [`ScriptComponent`]). A document keeps it as a plain map and writes it back unchanged; [`instantiate`]
/// attaches it. (`tags` is the plain key `FileNode::tags`.)
pub const RESERVED_COMPONENTS: &[&str] = &["script"];

/// Every component name a file may use, in canonical order (the registry's).
pub fn component_names() -> Vec<&'static str> {
    registry().components.iter().map(|c| c.name).collect()
}

/// Position of a component in the canonical order (unknown names last).
pub fn component_rank(name: &str) -> usize {
    component_names().iter().position(|n| *n == name).unwrap_or(usize::MAX)
}

/// `.scene` (a level) or `.prefab` (a reusable subtree): the header table that is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Scene,
    Prefab,
}

impl FileKind {
    /// Name of the header table: `scene` / `prefab`.
    pub fn header(self) -> &'static str {
        match self {
            FileKind::Scene => "scene",
            FileKind::Prefab => "prefab",
        }
    }
}

/// Scene-level lighting and background (`[environment]`). Today these live on [`Scene`], not on objects.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Environment {
    pub ambient: Color,
    pub background: Color,
    pub sun: Sun,
    pub fog: Option<Fog>,
    pub sky: Option<Sky>,
}

impl Default for Environment {
    /// The environment of a new [`Scene`]. Changing it is a breaking change of the file format (ADR 0003).
    fn default() -> Self {
        Self::of(&Scene::new())
    }
}

impl Environment {
    pub fn of(scene: &Scene) -> Self {
        Self { ambient: scene.ambient, background: scene.background, sun: scene.sun, fog: scene.fog, sky: scene.sky }
    }

    pub fn apply_to(&self, scene: &mut Scene) {
        scene.ambient = self.ambient;
        scene.background = self.background;
        scene.sun = self.sun;
        scene.fog = self.fog;
        scene.sky = self.sky;
    }
}

/// How deep nodes may be nested in a document (a root has depth 1). Documents are trees that are walked recursively; far
/// below any stack limit, far above any real scene.
pub const MAX_DEPTH: usize = 256;

/// One `[[node]]` of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct FileNode {
    /// Unique in the file.
    pub id: NodeId,
    /// `None` = a root.
    pub parent: Option<NodeId>,
    pub name: String,
    pub visible: bool,
    /// Prefab instance (`prefab = "prefabs/door.prefab"`). In a file as written this node is the instance and its
    /// components and `overrides` are what differs from the prefab; after expanding (`spark_scene::expand`) it is the
    /// root of the instance with everything applied, and its [`FileNode::member`] is set.
    pub prefab: Option<String>,
    /// A child added in a scene that attaches inside a prefab instance: `parent` is the instance and this is the key of
    /// the node of the prefab (`parent = "door1/leaf"` in the file; a path of ids through nested instances,
    /// `"door1/handle/knob"`, for a node of a nested prefab, see [`NodeId::path`]). `None` = attaches to `parent` itself.
    pub parent_in: Option<NodeId>,
    /// Set on the nodes of an expanded prefab instance (and by [`capture`] on the live ones): which instance and which
    /// node of the prefab this is. Never written to a file.
    pub member: Option<PrefabMember>,
    /// Components explicitly replaced as a whole on this instance member, not inherited field by field.
    /// Carried only on expanded or captured nodes.
    pub replaced_components: Vec<String>,
    /// The `tags` list (the `tags` component of the object).
    pub tags: Vec<String>,
    /// Present components by registry name (`transform`, `mesh`, `material`, `body`, `light`) or reserved name, as
    /// complete values (every field there), in canonical order ([`component_rank`]). The mesh is a recipe:
    /// a [`MeshSource`] value that may carry a `lod` list (see [`mesh_to_value`]).
    pub components: Vec<(String, Value)>,
    /// Prefab overrides: `"<node in the prefab>/<component>.<field>"` (the node is an id of the prefab, or a path of
    /// ids through nested instances: `"handle/knob/material.color"`) -> value in the same form as the component's
    /// fields (a color is a `Color`, a rotation is in degrees, ...), or `"<node>/<component>"` -> the whole component.
    /// `<component>` may be `node` for the `name` and `visible` of a prefab node. Applied by `spark_scene::expand`.
    pub overrides: Vec<(String, Value)>,
}

/// Which node of which prefab instance an object is (see [`FileNode::member`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefabMember {
    /// Id (in the document or the world) of the instance's root node.
    pub instance: NodeId,
    /// Key of the node inside the prefab: its id in the prefab file, or for a node that belongs to a nested instance the
    /// path of ids through the instances (`"handle/knob"`, see [`NodeId::path`]). The prefab's root is its own id.
    pub node: NodeId,
}

/// A live prefab instance: remembered by the [`World`] so that a save can compare it with its prefab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefabInstance {
    /// The prefab file, as written in the scene (`"prefabs/door.prefab"`).
    pub path: String,
    /// `(node id in the prefab, node id in the world)` for every node of the instance, the root first.
    pub members: Vec<(NodeId, NodeId)>,
    /// Explicit whole-component replacements, keyed by world node ID.
    pub replaced_components: HashMap<NodeId, Vec<String>>,
}

/// The prefab instances of a [`World`], by the world id of their root. Entries are validated against the scene on every
/// read (an instance whose root was destroyed is gone), like the id table.
#[derive(Clone, Debug, Default)]
pub struct PrefabTable {
    map: HashMap<NodeId, PrefabInstance>,
    /// World node -> instance root. A reused id must not inherit the previous object's membership.
    owners: HashMap<NodeId, NodeId>,
}

impl PrefabTable {
    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.owners.clear();
    }

    pub(crate) fn remove(&mut self, root: &NodeId) -> Option<PrefabInstance> {
        let instance = self.map.remove(root)?;
        for (_, id) in &instance.members {
            self.owners.remove(id);
        }
        Some(instance)
    }

    /// Release ownership immediately. A surviving root needs a single compaction after the
    /// whole operation, even when hundreds of members of the same instance disappear.
    pub(crate) fn unlink(&mut self, id: &NodeId) -> Option<NodeId> {
        let root = self.owners.remove(id)?;
        if root == *id {
            self.remove(id);
            return None;
        }
        self.map.get_mut(&root)?.replaced_components.remove(id);
        Some(root)
    }

    pub(crate) fn compact(&mut self, roots: BTreeSet<NodeId>) {
        for root in roots {
            if let Some(instance) = self.map.get_mut(&root) {
                instance.members.retain(|(_, id)| self.owners.get(id) == Some(&root));
            }
        }
    }

    pub(crate) fn forget_many<'a>(&mut self, ids: impl IntoIterator<Item = &'a NodeId>) {
        let roots = ids.into_iter().filter_map(|id| self.unlink(id)).collect();
        self.compact(roots);
    }

    /// Snapshot affected instances once per deletion, before any part of the subtree disappears.
    pub(crate) fn affected<'a>(&'a self, ids: &'a [NodeId]) -> impl Iterator<Item = &'a NodeId> {
        let mut seen = HashSet::new();
        ids.iter().filter_map(|id| self.owners.get(id)).filter(move |root| seen.insert(*root))
    }
}

impl World {
    /// Remembers an instance made from `path` (see [`instantiate`]); `members[0]` is the root.
    pub fn register_prefab_instance(&mut self, root: NodeId, instance: PrefabInstance) {
        // Runtime removal eagerly unlinks roots. Reserve the defensive sweep for raw arena
        // edits; scanning all earlier instances on every ordinary insertion was quadratic.
        let count = self.prefabs.map.len();
        if count > 32 && count > self.scene.len().saturating_mul(2) {
            let dead: Vec<NodeId> = self.prefabs.map.keys().filter(|k| self.find_node(k).is_none()).cloned().collect();
            for k in dead {
                self.prefabs.remove(&k);
            }
        }
        self.prefabs.remove(&root);
        self.prefabs.forget_many(instance.members.iter().map(|(_, id)| id));
        for (_, id) in &instance.members {
            self.prefabs.owners.insert(id.clone(), root.clone());
        }
        self.prefabs.map.insert(root, instance);
    }

    /// The live prefab instances: `(root id, instance)`, in no particular order.
    pub fn prefab_instances(&self) -> Vec<(&NodeId, &PrefabInstance)> {
        self.prefabs.map.iter().filter(|(k, _)| self.find_node(k).is_some()).collect()
    }

    /// The instance whose root has this node id.
    pub fn prefab_instance(&self, root: &NodeId) -> Option<&PrefabInstance> {
        self.find_node(root).and_then(|_| self.prefabs.map.get(root))
    }
}

impl FileNode {
    /// A visible, unnamed node with the always-present components at their defaults.
    pub fn new(id: NodeId) -> Self {
        let o = Object::empty();
        let components = registry()
            .components
            .iter()
            .filter(|c| c.required)
            .filter_map(|c| (c.get)(&o).map(|v| (c.name.to_string(), round_angles(c.info(), strip_transient(c.info(), v, false)))))
            .collect();
        Self {
            id,
            parent: None,
            name: String::new(),
            visible: true,
            prefab: None,
            parent_in: None,
            member: None,
            replaced_components: Vec::new(),
            tags: Vec::new(),
            components,
            overrides: Vec::new(),
        }
    }

    pub fn component(&self, name: &str) -> Option<&Value> {
        self.components.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Adds or replaces a component, keeping the canonical order.
    pub fn set_component(&mut self, name: &str, value: Value) {
        match self.components.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = value,
            None => {
                self.components.push((name.to_string(), value));
                self.sort_components();
            }
        }
    }

    pub fn sort_components(&mut self) {
        self.components.sort_by_key(|(n, _)| component_rank(n));
    }
}

/// A whole `.scene` or `.prefab`.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneFile {
    pub kind: FileKind,
    /// `name` of the header table (empty = none).
    pub name: String,
    /// The leading `# ...` comment block, one entry per line, kept verbatim (the only comments that survive a save).
    pub comment: Vec<String>,
    /// Scenes only; a prefab has none.
    pub environment: Environment,
    /// The cubemap of the sky, by path (`[environment.sky] cubemap = "assets/sky.png"`).
    pub sky_cubemap: Option<String>,
    /// Depth-first pre-order (parent before children); siblings keep their order.
    pub nodes: Vec<FileNode>,
}

impl SceneFile {
    pub fn new(kind: FileKind) -> Self {
        Self { kind, name: String::new(), comment: Vec::new(), environment: Environment::default(), sky_cubemap: None, nodes: Vec::new() }
    }

    pub fn node(&self, id: &NodeId) -> Option<&FileNode> {
        self.nodes.iter().find(|n| &n.id == id)
    }

    /// Duplicate ids, parents that do not exist, parent cycles and nesting beyond [`MAX_DEPTH`]. Empty = a well-formed
    /// tree.
    pub fn check_structure(&self) -> Vec<StructureIssue> {
        let mut issues = Vec::new();
        // Each id maps to its earliest node; later nodes with the same id are the duplicates.
        let mut earliest: HashMap<&NodeId, usize> = HashMap::new();
        for (i, n) in self.nodes.iter().enumerate() {
            if earliest.contains_key(&n.id) {
                issues.push(StructureIssue { index: i, error: StructureError::DuplicateId(n.id.clone()) });
            } else {
                earliest.insert(&n.id, i);
            }
        }
        for (i, n) in self.nodes.iter().enumerate() {
            if let Some(p) = &n.parent
                && !earliest.contains_key(p)
            {
                issues.push(StructureIssue { index: i, error: StructureError::DanglingParent { node: n.id.clone(), parent: p.clone() } });
            }
        }
        for (i, n) in self.nodes.iter().enumerate() {
            // A node is part of a cycle when walking up its parents leads back to it; report the first one only.
            let mut cur = n.parent.as_ref().and_then(|p| earliest.get(p).copied());
            let mut least = i;
            let mut steps = 0;
            while let Some(c) = cur {
                if steps + 1 == MAX_DEPTH && c != i {
                    // A cycle further up is reported on its own nodes.
                    let cyclic = {
                        let mut seen = std::collections::HashSet::new();
                        let mut at = Some(c);
                        loop {
                            match at {
                                Some(a) if seen.insert(a) => at = self.nodes[a].parent.as_ref().and_then(|p| earliest.get(p).copied()),
                                Some(_) => break true,
                                None => break false,
                            }
                        }
                    };
                    if !cyclic {
                        issues.push(StructureIssue { index: i, error: StructureError::TooDeep(n.id.clone()) });
                        issues.sort_by_key(|i| i.index);
                        return issues;
                    }
                }
                if c == i {
                    if least == i {
                        issues.push(StructureIssue { index: i, error: StructureError::Cycle(n.id.clone()) });
                    }
                    break;
                }
                least = least.min(c);
                steps += 1;
                if steps > self.nodes.len() {
                    break;
                }
                cur = self.nodes[c].parent.as_ref().and_then(|p| earliest.get(p).copied());
            }
        }
        issues.sort_by_key(|i| i.index);
        issues
    }
}

/// A problem with the shape of the node list; `index` is the position in [`SceneFile::nodes`].
#[derive(Clone, Debug, PartialEq)]
pub struct StructureIssue {
    pub index: usize,
    pub error: StructureError,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StructureError {
    /// Two nodes have this id (reported on the later one).
    DuplicateId(NodeId),
    DanglingParent {
        node: NodeId,
        parent: NodeId,
    },
    /// The node is its own ancestor.
    Cycle(NodeId),
    /// More than [`MAX_DEPTH`] nodes are nested in each other.
    TooDeep(NodeId),
}

impl fmt::Display for StructureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StructureError::DuplicateId(id) => write!(f, "duplicate node id '{id}': ids must be unique in a file"),
            StructureError::DanglingParent { node, parent } => write!(f, "node '{node}' has parent '{parent}', but no node has that id"),
            StructureError::TooDeep(id) => write!(f, "node '{id}' is nested more than {MAX_DEPTH} levels deep"),
            StructureError::Cycle(id) => write!(f, "node '{id}' is its own ancestor (the parent links form a cycle)"),
        }
    }
}

impl std::error::Error for StructureError {}

// ---------------------------------------------------------------------------------------------------------
// Components as values

/// A component that cannot be read from a value.
#[derive(Clone, Debug, PartialEq)]
pub enum ComponentError {
    /// Not a registry component and not reserved.
    Unknown { name: String, suggestions: Vec<&'static str> },
    /// A field is wrong (type, range, unknown name, runtime-only).
    Invalid(ReflectError),
}

impl fmt::Display for ComponentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ComponentError::Unknown { name, suggestions } => {
                write!(f, "unknown component '{name}'")?;
                if !suggestions.is_empty() {
                    write!(f, "; did you mean {}?", suggestions.join(" or "))?;
                }
                Ok(())
            }
            ComponentError::Invalid(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ComponentError {}

/// The reference an asset value carries: a project path (`tex/wall.png`, the alias) or a stable asset id
/// (`guid:<32 hex>`, see [`crate::AssetGuid::reference`]); `None` for a runtime handle (`runtime:texture/3`) and for
/// anything else. Both spellings are asset values: loading resolves the reference, so a renamed file keeps working.
pub fn asset_path(v: &Value) -> Option<&str> {
    match v {
        Value::Asset(s) if !s.is_empty() && !s.starts_with("runtime:") => Some(s),
        _ => None,
    }
}

/// Takes one asset field of a component value out as a project path: the typed value holds a handle. A plain string
/// counts as a path. `None` when the field is absent or names a runtime handle.
fn take_asset_path(v: &mut Value, field: &str) -> Option<String> {
    let Value::Map(pairs) = v else { return None };
    let mut path = None;
    pairs.retain(|(k, val)| {
        if k != field {
            return true;
        }
        path = match val {
            Value::Str(s) if !s.is_empty() => Some(s.clone()),
            other => asset_path(other).map(str::to_string),
        };
        path.is_none()
    });
    path
}

/// Only these components keep a texture handle at runtime. Authored fields
/// such as decal.texture are plain strings and must survive normalization
/// directly, not reappear as a duplicate field after the default value.
fn take_texture_path(component: &str, value: &mut Value) -> Option<String> {
    match component {
        "particles" | "trail" => take_asset_path(value, "texture"),
        _ => None,
    }
}

/// Takes the assets given as paths ([`MATERIAL_ASSETS`]) out of a material value: the typed [`Material`] holds handles.
/// A plain string counts as a path.
fn take_material_paths(v: &mut Value) -> Vec<(&'static str, String)> {
    let Value::Map(pairs) = v else { return Vec::new() };
    let mut out = Vec::new();
    pairs.retain(|(k, val)| {
        let Some(field) = MATERIAL_ASSETS.iter().find(|f| *f == k) else { return true };
        let path = match val {
            Value::Str(s) if !s.is_empty() => Some(s.as_str()),
            other => asset_path(other),
        };
        if let Some(p) = path {
            out.push((*field, p.to_string()));
        }
        path.is_none()
    });
    out
}

impl World {
    /// Sets one asset field of a material ([`MATERIAL_ASSETS`]) from an asset reference (a project path or
    /// `guid:<hex>`), loading the file. `None` clears it.
    pub fn set_material_asset(&mut self, material: &mut Material, field: &str, path: Option<&str>) -> Result<(), String> {
        if field == "shader" {
            material.shader = path.map(|p| self.assets.load_shader_ref(p)).transpose()?;
            return Ok(());
        }
        let texture = path.map(|p| self.assets.load_texture_ref(p)).transpose()?;
        match field {
            "texture" => material.texture = texture,
            "normal_map" => material.normal_map = texture,
            "orm_map" => material.orm_map = texture,
            "emissive_map" => material.emissive_map = texture,
            "sheen_color_map" => material.sheen_color_map = texture,
            "sheen_roughness_map" => material.sheen_roughness_map = texture,
            other => return Err(format!("a material has no asset field '{other}'")),
        }
        Ok(())
    }

    /// The project path of one asset field of a material; `None` when it is empty or was made by code.
    pub fn material_asset(&self, material: &Material, field: &str) -> Option<String> {
        match field {
            "shader" => material.shader.and_then(|s| self.assets.shader_path(s)),
            "texture" => material.texture.and_then(|t| self.assets.texture_path(t)),
            "normal_map" => material.normal_map.and_then(|t| self.assets.texture_path(t)),
            "orm_map" => material.orm_map.and_then(|t| self.assets.texture_path(t)),
            "emissive_map" => material.emissive_map.and_then(|t| self.assets.texture_path(t)),
            "sheen_color_map" => material.sheen_color_map.and_then(|t| self.assets.texture_path(t)),
            "sheen_roughness_map" => material.sheen_roughness_map.and_then(|t| self.assets.texture_path(t)),
            _ => None,
        }
    }

    /// The reference a saved material should carry for one asset field: `guid:<hex>` when the persisted import cache
    /// knows the file, else its project path, else `None`. This is what makes a save keep writing paths until the
    /// project has run `spark assets --update`.
    pub fn material_asset_ref(&self, material: &Material, field: &str) -> Option<String> {
        match field {
            "shader" => material.shader.and_then(|s| self.assets.shader_ref(s)),
            "texture" => material.texture.and_then(|t| self.assets.texture_ref(t)),
            "normal_map" => material.normal_map.and_then(|t| self.assets.texture_ref(t)),
            "orm_map" => material.orm_map.and_then(|t| self.assets.texture_ref(t)),
            "emissive_map" => material.emissive_map.and_then(|t| self.assets.texture_ref(t)),
            "sheen_color_map" => material.sheen_color_map.and_then(|t| self.assets.texture_ref(t)),
            "sheen_roughness_map" => material.sheen_roughness_map.and_then(|t| self.assets.texture_ref(t)),
            _ => None,
        }
    }

    /// A material as a document holds it: assets as their reference where they have one.
    pub fn material_value(&self, material: &Material) -> Value {
        let mut v = material.to_value();
        if let Value::Map(pairs) = &mut v {
            for (k, val) in pairs.iter_mut().filter(|(k, _)| MATERIAL_ASSETS.contains(&k.as_str())) {
                if let Some(p) = self.material_asset_ref(material, k) {
                    *val = Value::Asset(p);
                }
            }
        }
        v
    }

    /// Sets the texture of a particle emitter from a project path, loading the file. `None` clears it.
    pub fn set_emitter_asset(&mut self, spec: &mut ParticleSpec, field: &str, path: Option<&str>) -> Result<(), String> {
        if field != "texture" {
            return Err(format!("a particle emitter has no asset field '{field}'"));
        }
        spec.texture = path.map(|p| self.assets.load_texture(p)).transpose()?;
        Ok(())
    }

    /// The project path of the texture of an emitter; `None` when it has none or it was made by code.
    pub fn emitter_asset(&self, spec: &ParticleSpec, field: &str) -> Option<String> {
        (field == "texture").then(|| spec.texture.and_then(|t| self.assets.texture_path(t))).flatten()
    }

    /// An emitter as a document holds it: the texture as its project path where it has one.
    pub fn emitter_value(&self, spec: &ParticleSpec) -> Value {
        let mut v = spec.to_value();
        if let Value::Map(pairs) = &mut v {
            for (k, val) in pairs.iter_mut().filter(|(k, _)| *k == "texture") {
                if let Some(p) = self.emitter_asset(spec, k) {
                    *val = Value::Asset(p);
                }
            }
        }
        v
    }

    /// Sets the texture of a trail from a project path, loading the file. `None` clears it.
    pub fn set_trail_asset(&mut self, spec: &mut crate::trail::TrailSpec, field: &str, path: Option<&str>) -> Result<(), String> {
        if field != "texture" {
            return Err(format!("a trail has no asset field '{field}'"));
        }
        spec.texture = path.map(|p| self.assets.load_texture(p)).transpose()?;
        Ok(())
    }

    /// The project path of the texture of a trail; `None` when it has none or it was made by code.
    pub fn trail_asset(&self, spec: &crate::trail::TrailSpec, field: &str) -> Option<String> {
        if field == "texture" { spec.texture.and_then(|t| self.assets.texture_path(t)) } else { None }
    }

    /// A trail as a document holds it: the texture as its project path where it has one.
    pub fn trail_value(&self, spec: &crate::trail::TrailSpec) -> Value {
        let mut v = spec.to_value();
        if let Value::Map(pairs) = &mut v {
            for (k, val) in pairs.iter_mut().filter(|(k, _)| *k == "texture") {
                if let Some(p) = self.trail_asset(spec, k) {
                    *val = Value::Asset(p);
                }
            }
        }
        v
    }
}

/// Removes the runtime-only fields (`transient`) of a component value. With `keep_handles` a handle that is set
/// (an `Asset` value, e.g. `runtime:texture/3`) stays, so that a save can report it.
pub fn strip_transient(info: &TypeInfo, v: Value, keep_handles: bool) -> Value {
    match v {
        Value::Map(pairs) => Value::Map(
            pairs
                .into_iter()
                .filter(|(k, val)| {
                    let transient = info.field(k).is_some_and(|f| f.flags.contains(FieldFlags::TRANSIENT));
                    !transient || asset_path(val).is_some() || (keep_handles && matches!(val, Value::Asset(_)))
                })
                .collect(),
        ),
        other => other,
    }
}

/// Angles in a document have at most 4 decimals of a degree. An Euler angle recovered from a quaternion carries `f32`
/// noise (`29.999994`), and without this a document would not equal the one captured after a save and load, and two
/// saves of the same scene could differ. `-0` becomes `0`.
pub fn round_degrees(x: f32) -> f32 {
    let r = ((f64::from(x) * 1e4).round() / 1e4) as f32;
    if r == 0.0 { 0.0 } else { r }
}

/// Rounds the fields measured in degrees (`unit = "deg"`, i.e. `transform.rotation`) with [`round_degrees`].
fn round_angles(info: &TypeInfo, v: Value) -> Value {
    let Value::Map(pairs) = v else { return v };
    let r = round_degrees;
    Value::Map(
        pairs
            .into_iter()
            .map(|(k, val)| {
                let deg = info.field(&k).is_some_and(|f| f.unit == Some(Unit::Degrees));
                let val = match (deg, val) {
                    (true, Value::Float(x)) => Value::Float(f64::from(r(x as f32))),
                    (true, Value::Vec2(a)) => Value::Vec2(a.map(r)),
                    (true, Value::Vec3(a)) => Value::Vec3(a.map(r)),
                    (true, Value::Vec4(a)) => Value::Vec4(a.map(r)),
                    (_, other) => other,
                };
                (k, val)
            })
            .collect(),
    )
}

/// Whether the field is a handle to something that exists only at run time (no file form).
pub fn is_handle_field(ty: &FieldType) -> bool {
    match ty {
        FieldType::Asset(_) => true,
        FieldType::Option(inner) => is_handle_field(inner),
        _ => false,
    }
}

/// The mesh component as a value: the recipe's enum value, plus a `lod` field (a list of `{distance, mesh}` maps)
/// when there are level-of-detail meshes.
pub fn mesh_to_value(source: &MeshSource, lod: &[(f32, MeshSource)]) -> Value {
    match source.to_value() {
        Value::Enum { variant, mut fields } => {
            if !lod.is_empty() {
                let levels = lod
                    .iter()
                    .map(|(d, s)| Value::Map(vec![("distance".into(), Value::Float(f64::from(*d))), ("mesh".into(), s.to_value())]))
                    .collect();
                fields.push(("lod".into(), Value::List(levels)));
            }
            Value::Enum { variant, fields }
        }
        other => other,
    }
}

/// Reads a mesh component value (see [`mesh_to_value`]): the recipe and the level-of-detail recipes.
pub fn mesh_from_value(v: &Value) -> Result<(MeshSource, Vec<(f32, MeshSource)>), ReflectError> {
    let bad = |path: &str, got: &Value| ReflectError::WrongType {
        path: path.to_string(),
        expected: "list of {distance, mesh}",
        got: got.type_name(),
    };
    let Value::Enum { variant, fields } = v else {
        return MeshSource::from_value(v).map(|s| (s, Vec::new()));
    };
    let recipe = Value::Enum { variant: variant.clone(), fields: fields.iter().filter(|(k, _)| k != "lod").cloned().collect() };
    let source = MeshSource::from_value(&recipe)?;
    let mut lod = Vec::new();
    if let Some((_, levels)) = fields.iter().find(|(k, _)| k == "lod") {
        let Value::List(levels) = levels else { return Err(bad("lod", levels)) };
        for (i, level) in levels.iter().enumerate() {
            let at = format!("lod[{i}]");
            let Value::Map(pairs) = level else { return Err(bad(&at, level)) };
            if let Some((k, _)) = pairs.iter().find(|(k, _)| k != "distance" && k != "mesh") {
                let candidates = ["distance", "mesh"];
                return Err(ReflectError::UnknownField {
                    ty: "lod level",
                    path: format!("{at}.{k}"),
                    suggestions: did_you_mean(k, candidates),
                });
            }
            let distance = match level.field("distance") {
                Some(Value::Float(d)) if d.is_finite() && *d >= 0.0 => *d as f32,
                Some(Value::Int(d)) if *d >= 0 => *d as f32,
                Some(Value::Float(d)) => {
                    return Err(if d.is_finite() {
                        ReflectError::OutOfRange { path: format!("{at}.distance"), value: *d, min: 0.0, max: f64::from(f32::MAX) }
                    } else {
                        ReflectError::NotFinite { path: format!("{at}.distance") }
                    });
                }
                Some(Value::Int(d)) => {
                    return Err(ReflectError::OutOfRange {
                        path: format!("{at}.distance"),
                        value: *d as f64,
                        min: 0.0,
                        max: f64::from(f32::MAX),
                    });
                }
                Some(other) => {
                    return Err(ReflectError::WrongType { path: format!("{at}.distance"), expected: "float", got: other.type_name() });
                }
                None => return Err(ReflectError::WrongType { path: format!("{at}.distance"), expected: "float", got: "none" }),
            };
            let mesh =
                level.field("mesh").ok_or(ReflectError::WrongType { path: format!("{at}.mesh"), expected: "mesh recipe", got: "none" })?;
            lod.push((distance, MeshSource::from_value(mesh).map_err(|e| e.at(&format!("{at}.mesh")))?));
        }
    }
    Ok((source, lod))
}

/// Validates a component value against the registry and returns it complete and normalized (missing fields filled
/// with the defaults, integers widened where a float is expected, runtime-only fields removed). Reserved components
/// (`camera`, `script`) are only required to be maps. This is what both reading a file and [`instantiate`] use.
pub fn normalize_component(name: &str, v: &Value) -> Result<Value, ComponentError> {
    let reg = registry();
    if name == "script" {
        return ScriptComponent::from_value(v).map(|s| s.to_value()).map_err(ComponentError::Invalid);
    }
    let Some(info) = reg.component(name) else {
        return Err(ComponentError::Unknown { name: name.to_string(), suggestions: did_you_mean(name, component_names()) });
    };
    if name == "mesh" {
        let (source, lod) = mesh_from_value(v).map_err(ComponentError::Invalid)?;
        return Ok(mesh_to_value(&source, &lod));
    }
    let mut o = Object::empty();
    let mut v = v.clone();
    let mut paths: Vec<(String, String)> = Vec::new();
    if name == "material" {
        paths.extend(take_material_paths(&mut v).into_iter().map(|(f, p)| (f.to_string(), p)));
    }
    if let Some(p) = take_texture_path(name, &mut v) {
        paths.push(("texture".to_string(), p));
    }
    let res = if info.required { (info.set)(&mut o, "", v) } else { (info.add)(&mut o, Some(&v)) };
    res.map_err(ComponentError::Invalid)?;
    let Some(full) = (info.get)(&o) else {
        return Err(ComponentError::Invalid(ReflectError::WrongType { path: name.to_string(), expected: info.name, got: "none" }));
    };
    let mut out = strip_transient(info.info(), full, false);
    if let Value::Map(pairs) = &mut out {
        pairs.extend(paths.into_iter().map(|(k, p)| (k, Value::Asset(p))));
    }
    Ok(round_angles(info.info(), out))
}

// ---------------------------------------------------------------------------------------------------------
// World -> document

/// The whole scene as a document: environment and every object (all roots, in document order, depth-first), with the
/// node id of each (assigned now for objects that had none). Runtime-only parts are kept as handles
/// (`runtime:...` assets, [`MeshSource::RuntimeOnly`] meshes) so that a save can name them instead of dropping them.
pub fn capture(world: &mut World) -> SceneFile {
    let roots: Vec<ObjectId> = world.scene.roots();
    let mut file = capture_roots(world, &roots);
    file.environment = Environment::of(&world.scene);
    file.sky_cubemap = world.scene.sky.and_then(|s| s.cubemap).and_then(|c| world.assets.cubemap_ref(c));
    // A handle that has a reference (a project path or a stable id) is the reference.
    if let (Some(_), Some(sky)) = (&file.sky_cubemap, &mut file.environment.sky) {
        sky.cubemap = None;
    }
    file
}

/// The subtrees of `roots` as a document (no environment): what a host sends to clients when it spawns a networked
/// object, in the same format as files. A root keeps its parent's node id (the receiver attaches it there when it has
/// that node). Transient objects are left out, as in [`capture`].
pub fn capture_subtrees(world: &mut World, roots: &[ObjectId]) -> SceneFile {
    capture_roots(world, roots)
}

fn capture_roots(world: &mut World, roots: &[ObjectId]) -> SceneFile {
    let mut file = SceneFile::new(FileKind::Scene);
    // Live prefab instances: world node id -> (instance root, node in the prefab), and the path of each root.
    let mut member_of = HashMap::new();
    let mut prefab_path: HashMap<NodeId, String> = HashMap::new();
    for (root, inst) in world.prefab_instances() {
        prefab_path.insert(root.clone(), inst.path.clone());
        for (pnode, wid) in &inst.members {
            if world.find_node(wid).is_some() {
                let member = PrefabMember { instance: root.clone(), node: pnode.clone() };
                member_of.insert(wid.clone(), (member, inst.replaced_components.get(wid).cloned().unwrap_or_default()));
            }
        }
    }
    let mut stack: Vec<ObjectId> = roots.iter().rev().copied().filter(|r| world.scene.get(*r).is_some_and(|o| !o.transient)).collect();
    while let Some(oid) = stack.pop() {
        let Some(id) = world.node_id(oid) else { continue };
        let obj = world.scene[oid].clone();
        let parent = obj.parent().and_then(|p| world.node_id(p));
        // What the engine made for this run is not part of the file, at any depth (with its own children).
        stack.extend(obj.child_ids().iter().rev().copied().filter(|c| !world.scene[*c].transient));
        let mut node = FileNode::new(id);
        node.parent = parent;
        node.name = obj.name.clone();
        node.visible = obj.visible;
        if let Some((member, replaced)) = member_of.remove(&node.id) {
            node.member = Some(member);
            node.replaced_components = replaced;
        }
        node.prefab = prefab_path.get(&node.id).cloned();
        node.components.clear();
        for c in registry().components {
            if c.name == "mesh" {
                // A cloth draws into a mesh it makes itself: that mesh is rebuilt from `[node.cloth]` when the scene
                // loads, so it is not part of the document (and has no recipe to write).
                let cloth_mesh = obj.cloth.as_ref().is_some_and(|cloth| cloth.mesh.is_some() && cloth.mesh == obj.mesh);
                if cloth_mesh {
                    continue;
                }
                if let Some(ms) = world.mesh_state(&obj) {
                    let lod: Vec<(f32, MeshSource)> = ms.lod.iter().map(|(d, m)| (*d, m.source.clone())).collect();
                    node.components.push(("mesh".into(), mesh_to_value(&ms.mesh.source, &lod)));
                }
            } else if let Some(v) = (c.get)(&obj) {
                let v = match c.name {
                    "material" => world.material_value(&obj.material),
                    "particles" => obj.emitter.map_or(v, |spec| world.emitter_value(&spec)),
                    "trail" => obj.trail.map_or(v, |spec| world.trail_value(&spec)),
                    _ => v,
                };
                let v = if RESERVED_COMPONENTS.contains(&c.name) { v } else { round_angles(c.info(), strip_transient(c.info(), v, true)) };
                node.components.push((c.name.to_string(), v));
            }
        }
        node.tags = obj.tags.clone();
        file.nodes.push(node);
    }
    file
}

// ---------------------------------------------------------------------------------------------------------
// Document -> world

/// What [`instantiate`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Instantiated {
    /// Ids of the root nodes, in file order.
    pub roots: Vec<NodeId>,
    /// Number of objects created.
    pub count: usize,
    /// Parts of the document that were ignored because they were not expanded (prefab instances: see `spark_scene::expand`). A `script` is attached (the script host
    /// starts it on its next frame).
    pub warnings: Vec<String>,
    /// Removes what was created (the environment is not restored).
    pub undo: Command,
    /// The old objects of a staged replace ([`instantiate_staged`]): still in the scene, without node ids, until
    /// [`finish_replacing`]. Empty otherwise.
    pub replaced: Vec<ObjectId>,
}

/// Why a document could not be instantiated. The world is unchanged.
#[derive(Clone, Debug, PartialEq)]
pub enum InstantiateError {
    Structure(StructureError),
    Component {
        node: NodeId,
        component: String,
        error: ComponentError,
    },
    /// A node id is already used in the world, a mesh recipe cannot be built, ...
    Spawn(CommandError),
}

impl fmt::Display for InstantiateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstantiateError::Structure(e) => write!(f, "{e}"),
            InstantiateError::Component { node, component, error } => write!(f, "node '{node}', {component}: {error}"),
            InstantiateError::Spawn(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for InstantiateError {}

/// Creates the objects of `doc` in `world` (additive: existing objects stay; use a fresh or cleared world to
/// replace). All or nothing. A scene file also sets the environment. Node ids are kept, so an id that is already used
/// in the world is an error.
pub fn instantiate(doc: &SceneFile, world: &mut World) -> Result<Instantiated, InstantiateError> {
    instantiate_replacing(doc, world, &[])
}

/// [`instantiate`] that first deletes the subtrees rooted at `replace` (the nodes of the scene being replaced), in the
/// same all-or-nothing step: when the document cannot be instantiated the old objects are still there. The ids of the
/// deleted nodes are free for the document to use.
pub fn instantiate_replacing(doc: &SceneFile, world: &mut World, replace: &[NodeId]) -> Result<Instantiated, InstantiateError> {
    instantiate_replacing_at(doc, world, replace, None, None)
}

/// [`instantiate_replacing`] that puts the roots of `doc` under `parent` (a node of the world; `None` = the scene's
/// roots) starting at position `first_index` among its children (`None` = at the end). This is how a reloaded prefab instance
/// takes the place of the old one.
pub fn instantiate_replacing_at(
    doc: &SceneFile,
    world: &mut World,
    replace: &[NodeId],
    parent: Option<&NodeId>,
    first_index: Option<usize>,
) -> Result<Instantiated, InstantiateError> {
    let mut done = instantiate_staged_at(doc, world, replace, parent, first_index)?;
    finish_replacing(world, std::mem::take(&mut done.replaced));
    Ok(done)
}

/// [`instantiate_replacing`] in two steps: the new objects are created, the old ones stay (without node ids) in
/// [`Instantiated::replaced`] until [`finish_replacing`]. In between, a caller can let the old objects say goodbye (the
/// `on_destroy` of their scripts) while they still exist.
pub fn instantiate_staged(doc: &SceneFile, world: &mut World, replace: &[NodeId]) -> Result<Instantiated, InstantiateError> {
    instantiate_staged_at(doc, world, replace, None, None)
}

/// [`instantiate_staged`] with the place of [`instantiate_replacing_at`]. While the old objects still exist, a new root
/// put at `first_index` comes before them, so once they are removed it stands exactly where they stood.
pub fn instantiate_staged_at(
    doc: &SceneFile,
    world: &mut World,
    replace: &[NodeId],
    parent: Option<&NodeId>,
    first_index: Option<usize>,
) -> Result<Instantiated, InstantiateError> {
    instantiate_with_placement(doc, world, replace, RootPlacement::At { parent, first_index })
}

/// Replaces disjoint subtrees of a live scene in one transaction. Every root of `doc`
/// replaces the live root with the same ID and takes its place among its siblings.
/// The environment and unrelated objects are left intact.
pub fn instantiate_replacing_in_place(doc: &SceneFile, world: &mut World) -> Result<Instantiated, InstantiateError> {
    if doc.kind != FileKind::Prefab {
        return Err(InstantiateError::Spawn(CommandError::Invalid("replacing in place requires a subtree document".into())));
    }
    let roots: Vec<_> = doc.nodes.iter().filter(|node| node.parent.is_none()).map(|node| node.id.clone()).collect();
    let mut done = instantiate_with_placement(doc, world, &roots, RootPlacement::InPlace)?;
    finish_replacing(world, std::mem::take(&mut done.replaced));
    Ok(done)
}

enum RootPlacement<'a> {
    At { parent: Option<&'a NodeId>, first_index: Option<usize> },
    InPlace,
}

fn instantiate_with_placement(
    doc: &SceneFile,
    world: &mut World,
    replace: &[NodeId],
    placement: RootPlacement<'_>,
) -> Result<Instantiated, InstantiateError> {
    if let Some(issue) = doc.check_structure().into_iter().next() {
        return Err(InstantiateError::Structure(issue.error));
    }
    // A document that fails (a bad component in its last node, a failed spawn) leaves nothing it loaded behind.
    let mark = world.assets.mark();
    let done = build_staged(doc, world, replace, placement);
    match &done {
        Err(_) => world.assets.rollback(mark),
        // A level: what its file loaded goes with it ([`finish_replacing`] unloads the old level's).
        Ok(d) if doc.kind == FileKind::Scene => {
            if !d.replaced.is_empty() {
                world.assets.retiring = Some(world.assets.take_level_assets());
            }
            world.assets.note_level_assets(mark);
        }
        Ok(_) => {}
    }
    // A level that carries `animator` components starts their machines now: a script's update runs before the
    // animation step, so its first frame must already see the machine ([`crate::animation::sync`]).
    if done.is_ok() {
        crate::animation::sync(world);
    }
    done
}

/// Textures retained by live scene objects when a level or a streaming cell is unloaded.
/// Particle and trail textures can be in use before their first drawable exists.
pub fn textures_in_use(scene: &Scene) -> HashSet<crate::assets::TextureId> {
    scene.iter().flat_map(|(_, object)| object_textures(object)).collect()
}

pub(crate) fn object_textures(object: &Object) -> impl Iterator<Item = crate::assets::TextureId> {
    object.material.textures().chain(object.emitter.and_then(|e| e.texture)).chain(object.trail.and_then(|t| t.texture))
}

/// After a level was replaced: the textures, models and cubemaps its file loaded that nothing uses any more (and game
/// code did not load itself) are unloaded; the ones the new level or an object still uses stay with the new level.
fn unload_old_level(world: &mut World, old: crate::assets::LevelAssets) {
    let mut used = textures_in_use(&world.scene);
    used.extend(world.particles.tail_textures(&world.scene).map(|(_, texture)| texture));
    let sky = world.scene.sky.as_ref().and_then(|s| s.cubemap);
    let mut kept = crate::assets::LevelAssets::default();
    // Models first: they take their own textures with them. Recheck pins acquired in on_destroy
    // between staging the replacement and actually retiring the old level.
    for m in old.models {
        if world.assets.model_is_pinned(m) || world.assets.model_texture_in_use(m, &used) || crate::animation::free_model(world, m).is_err()
        {
            kept.models.push(m);
        }
    }
    for t in old.textures {
        if used.contains(&t) || world.assets.texture_is_pinned(t) || world.assets.texture_is_embedded(t) {
            kept.textures.push(t);
        } else {
            // A model unloaded above may already have returned this slot to the free list.
            world.assets.free_texture(t);
        }
    }
    for c in old.cubemaps {
        if Some(c) == sky || world.assets.cubemap_is_pinned(c) || !world.assets.free_cubemap(c) {
            kept.cubemaps.push(c);
        }
    }
    world.assets.keep_for_level(kept);
}

fn build_staged(
    doc: &SceneFile,
    world: &mut World,
    replace: &[NodeId],
    placement: RootPlacement<'_>,
) -> Result<Instantiated, InstantiateError> {
    let cubemap = match &doc.sky_cubemap {
        Some(p) => Some(
            world
                .assets
                .load_cubemap_ref(p)
                .map_err(|e| InstantiateError::Spawn(CommandError::Invalid(format!("environment.sky.cubemap: {e}"))))?,
        ),
        None => None,
    };
    let mut warnings = Vec::new();
    let mut docs: Vec<Option<NodeDoc>> = Vec::with_capacity(doc.nodes.len());
    for n in &doc.nodes {
        docs.push(Some(node_doc(n, world, &mut warnings)?));
    }
    // A document may not introduce a 33rd collision layer. Check every layer it carries against the world's
    // authoritative table before anything is spawned: a failed load leaves the world alone.
    let mut new3d: Vec<String> = Vec::new();
    let mut new2d: Vec<String> = Vec::new();
    for d in docs.iter().filter_map(Option::as_ref) {
        if let Some(body) = &d.body {
            let name = crate::physics::layer_name(&body.layer).to_string();
            if !new3d.contains(&name) {
                new3d.push(name);
            }
        }
        if let Some(body) = &d.body2d {
            let name = crate::physics::layer_name(&body.layer).to_string();
            if !new2d.contains(&name) {
                new2d.push(name);
            }
        }
    }
    let names3d: Vec<&str> = new3d.iter().map(String::as_str).collect();
    let names2d: Vec<&str> = new2d.iter().map(String::as_str).collect();
    world.physics.check_new_layers(&names3d).map_err(|e| InstantiateError::Spawn(CommandError::Invalid(e)))?;
    world.physics2d.check_new_layers(&names2d).map_err(|e| InstantiateError::Spawn(CommandError::Invalid(e)))?;
    // Tree shape: children lists in file order.
    let index: HashMap<&NodeId, usize> = doc.nodes.iter().enumerate().map(|(i, n)| (&n.id, i)).collect();
    let parent_of: Vec<Option<usize>> = doc.nodes.iter().map(|n| n.parent.as_ref().map(|p| index[p])).collect();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); doc.nodes.len()];
    let mut roots = Vec::new();
    for (i, p) in parent_of.iter().enumerate() {
        match p {
            Some(p) => kids[*p].push(i),
            None => roots.push(i),
        }
    }
    let mut order = Vec::with_capacity(doc.nodes.len());
    let mut stack: Vec<usize> = roots.iter().rev().copied().collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        stack.extend(kids[i].iter().rev().copied());
    }
    // Children come after their parent in `order`: fold from the back (they arrive reversed).
    let mut root_docs = Vec::new();
    for &i in order.iter().rev() {
        let Some(mut d) = docs[i].take() else { continue };
        d.children.reverse();
        match parent_of[i] {
            Some(p) => {
                if let Some(parent) = docs.get_mut(p).and_then(Option::as_mut) {
                    parent.children.push(d);
                }
            }
            None => root_docs.push(d),
        }
    }
    root_docs.reverse();
    let root_ids: Vec<NodeId> = root_docs.iter().filter_map(|d| d.id.clone()).collect();
    // The old subtrees step aside instead of being deleted through commands: their node ids are released, the objects
    // stay (with their handles and state) until the new ones exist. No capture is made, so hierarchies of any depth can
    // be replaced, and a document that fails while being built gives the old objects back exactly as they were.
    let old_roots: Vec<ObjectId> = replace.iter().filter_map(|n| world.find_node(n)).collect();
    let steps = match placement {
        RootPlacement::At { parent, first_index } => root_docs
            .into_iter()
            .enumerate()
            .map(|(k, d)| Command::Spawn { subtree: SceneDoc::new(d), parent: parent.cloned(), index: first_index.map(|i| i + k) })
            .collect(),
        RootPlacement::InPlace => in_place_steps(world, root_docs, &old_roots).map_err(InstantiateError::Spawn)?,
    };
    let released = release_node_ids(world, &old_roots);
    // The batch only spawns new objects. Keep the old registrations out of both the tentative
    // bindings and their rollback; neither may invalidate an instance still owned by the old scene.
    let mut prefabs = std::mem::take(&mut world.prefabs);
    let applied = match world.apply(&Command::Batch(steps)) {
        Ok(a) => a,
        Err(e) => {
            for (oid, id) in released {
                world.bind_node(oid, id);
            }
            world.prefabs = prefabs;
            return Err(InstantiateError::Spawn(e));
        }
    };
    // Only successful replacements retire previous memberships, including stale names
    // reused by an additive load. Keep the saved table untouched until the batch commits.
    prefabs.forget_many(released.iter().map(|(_, id)| id).chain(&applied.changed));
    world.prefabs = prefabs;
    // The document loaded: its layer names now belong to the world, where they stay after its bodies die.
    world.physics.claim_layers(&names3d);
    world.physics2d.claim_layers(&names2d);
    if doc.kind == FileKind::Scene {
        doc.environment.apply_to(&mut world.scene);
        if let (Some(c), Some(sky)) = (cubemap, &mut world.scene.sky) {
            sky.cubemap = Some(c);
        }
    }
    // Expanded prefab instances are remembered, so that a save can write them as instances again.
    let mut member_lists = HashMap::<&NodeId, Vec<_>>::new();
    let mut replacements = HashMap::<&NodeId, HashMap<_, _>>::new();
    for n in &doc.nodes {
        if let Some(member) = &n.member {
            member_lists.entry(&member.instance).or_default().push((member.node.clone(), n.id.clone()));
            if !n.replaced_components.is_empty() {
                replacements.entry(&member.instance).or_default().insert(n.id.clone(), n.replaced_components.clone());
            }
        }
    }
    for n in &doc.nodes {
        let Some(path) = &n.prefab else { continue };
        if !n.member.as_ref().is_some_and(|m| m.instance == n.id) {
            continue;
        }
        let members = member_lists.remove(&n.id).unwrap_or_default();
        let replaced_components = replacements.remove(&n.id).unwrap_or_default();
        world.register_prefab_instance(n.id.clone(), PrefabInstance { path: path.clone(), members, replaced_components });
    }
    Ok(Instantiated { roots: root_ids, count: doc.nodes.len(), warnings, undo: applied.inverse, replaced: old_roots })
}

fn in_place_steps(world: &mut World, docs: Vec<NodeDoc>, old_roots: &[ObjectId]) -> Result<Vec<Command>, CommandError> {
    let old: HashSet<ObjectId> = old_roots.iter().copied().collect();
    let mut placements = Vec::with_capacity(docs.len());
    // Enumerate all sibling positions once. Replacing many instances under the same parent must not scan its
    // children from the start for each root.
    let positions: HashMap<_, _> = world.scene.roots().into_iter().enumerate().map(|(i, root)| (root, i)).collect();
    let mut child_positions = HashMap::new();
    let mut parents = HashSet::new();
    for doc in docs {
        let Some(id) = doc.id.as_ref() else { continue };
        let root = world.find_node(id).ok_or_else(|| CommandError::NoSuchNode(id.clone()))?;
        let parent = world.scene[root].parent();
        let mut ancestor = parent;
        while let Some(above) = ancestor {
            if old.contains(&above) {
                return Err(CommandError::Invalid(format!("replacement roots overlap at '{id}'")));
            }
            ancestor = world.scene[above].parent();
        }
        let index = if let Some(p) = parent {
            if parents.insert(p) {
                child_positions.extend(world.scene[p].child_ids().iter().copied().enumerate().map(|(i, child)| (child, i)));
            }
            child_positions[&root]
        } else {
            positions[&root]
        };
        placements.push((parent.and_then(|p| world.node_id(p)), index, doc));
    }
    // All old objects stay until the entire batch succeeds. Make room for earlier new siblings.
    placements.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let mut counts = HashMap::new();
    Ok(placements
        .into_iter()
        .map(|(parent, index, doc)| {
            let preceding = counts.entry(parent.clone()).or_insert(0usize);
            let step = Command::Spawn { subtree: SceneDoc::new(doc), parent, index: Some(index + *preceding) };
            *preceding += 1;
            step
        })
        .collect())
}

/// Removes the old objects of a staged replace.
pub fn finish_replacing(world: &mut World, replaced: Vec<ObjectId>) {
    let retiring = world.assets.retiring.take();
    if replaced.is_empty() {
        return;
    }
    world.destroy_objects(&replaced);
    world.scene.sync_camera_from_node();
    if let Some(old) = retiring {
        unload_old_level(world, old);
    }
}

/// Takes the node ids of the subtrees at `roots` away (the objects stay) and returns them, to bind again on failure.
fn release_node_ids(world: &mut World, roots: &[ObjectId]) -> Vec<(ObjectId, NodeId)> {
    let mut released = Vec::new();
    let mut stack = roots.to_vec();
    while let Some(oid) = stack.pop() {
        let Some(o) = world.scene.get_mut(oid) else { continue };
        if let Some(id) = o.node_id.take() {
            world.nodes.unbind(oid, Some(&id));
            released.push((oid, id));
        }
        stack.extend(o.children.iter().copied());
    }
    released
}

fn node_doc(n: &FileNode, world: &mut World, warnings: &mut Vec<String>) -> Result<NodeDoc, InstantiateError> {
    let fail = |component: &str, error: ComponentError| InstantiateError::Component {
        node: n.id.clone(),
        component: component.to_string(),
        error,
    };
    let mut d = NodeDoc { id: Some(n.id.clone()), name: n.name.clone(), visible: n.visible, ..NodeDoc::default() };
    let mut o = Object::empty();
    let reg = registry();
    for (name, v) in &n.components {
        if name == "script" {
            d.script = Some(ScriptComponent::from_value(v).map_err(|e| fail(name, ComponentError::Invalid(e)))?);
            continue;
        }
        let Some(info) = reg.component(name) else {
            return Err(fail(name, ComponentError::Unknown { name: name.clone(), suggestions: did_you_mean(name, component_names()) }));
        };
        if name == "mesh" {
            let (source, lod) = mesh_from_value(v).map_err(|e| fail(name, ComponentError::Invalid(e)))?;
            d.mesh = Some(MeshState {
                mesh: MeshDoc::from_source(source),
                lod: lod.into_iter().map(|(dist, s)| (dist, MeshDoc::from_source(s))).collect(),
            });
            continue;
        }
        let mut v = v.clone();
        let paths = if name == "material" { take_material_paths(&mut v) } else { Vec::new() };
        let texture = take_texture_path(name, &mut v);
        let res = if info.required { (info.set)(&mut o, "", v) } else { (info.add)(&mut o, Some(&v)) };
        res.map_err(|e| fail(name, ComponentError::Invalid(e)))?;
        if let Some(path) = texture {
            match name.as_str() {
                "trail" => {
                    let mut spec = o.trail.ok_or_else(|| {
                        fail(
                            name,
                            ComponentError::Invalid(ReflectError::WrongType { path: "texture".into(), expected: "a trail", got: "none" }),
                        )
                    })?;
                    world
                        .set_trail_asset(&mut spec, "texture", Some(&path))
                        .map_err(|e| InstantiateError::Spawn(CommandError::Invalid(format!("node '{}', trail.texture: {e}", n.id))))?;
                    o.trail = Some(spec);
                }
                _ => {
                    let mut spec = o.emitter.ok_or_else(|| {
                        fail(
                            name,
                            ComponentError::Invalid(ReflectError::WrongType {
                                path: "texture".into(),
                                expected: "a particle emitter",
                                got: "none",
                            }),
                        )
                    })?;
                    world
                        .set_emitter_asset(&mut spec, "texture", Some(&path))
                        .map_err(|e| InstantiateError::Spawn(CommandError::Invalid(format!("node '{}', particles.texture: {e}", n.id))))?;
                    o.emitter = Some(spec);
                }
            }
        }
        for (field, path) in paths {
            let mut m = o.material;
            world
                .set_material_asset(&mut m, field, Some(&path))
                .map_err(|e| InstantiateError::Spawn(CommandError::Invalid(format!("node '{}', material.{field}: {e}", n.id))))?;
            o.material = m;
        }
    }
    d.transform = o.transform;
    d.material = o.material;
    d.body = o.body;
    d.body2d = o.body2d;
    d.vehicle = o.vehicle;
    d.cloth = o.cloth;
    d.light = o.light;
    d.camera = o.camera;
    d.emitter = o.emitter;
    d.trail = o.trail;
    d.spline = o.spline;
    d.decal = o.decal;
    d.reflection_probe = o.reflection_probe;
    d.camera_rig = o.camera_rig;
    d.destructible = o.destructible;
    d.terrain_spec = o.terrain_spec;
    d.nav_agent = o.nav_agent;
    d.nav_obstacle = o.nav_obstacle;
    // The animator is plain data of the object (no handles), so a level with one keeps it on the way in; capture reads it
    // back through the registry like every other component, which is what makes a save after a load write it again.
    d.animator = o.animator;
    if let Some(s) = &d.script
        && s.path.trim().is_empty()
    {
        return Err(fail(
            "script",
            ComponentError::Invalid(ReflectError::WrongType { path: "path".into(), expected: "a file path", got: "empty string" }),
        ));
    }
    if !n.tags.is_empty() {
        let mut probe = Object::empty();
        probe.set_tags(&n.tags).map_err(|m| InstantiateError::Spawn(CommandError::Invalid(format!("node '{}', tags: {m}", n.id))))?;
        d.tags = probe.tags;
    }
    if let (Some(p), None) = (&n.prefab, &n.member) {
        warnings.push(format!("node '{}': the prefab instance '{p}' was not expanded (spark_scene::expand), so the node is empty", n.id));
        if !n.overrides.is_empty() {
            warnings.push(format!("node '{}': prefab overrides were ignored (the instance was not expanded)", n.id));
        }
    }
    if n.parent_in.is_some() && n.member.is_none() {
        warnings
            .push(format!("node '{}': `parent_in` needs an expanded prefab instance; the node was attached to the instance root", n.id));
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glam::{Quat, Vec3};
    use crate::{Body, Light, Material};

    fn nid(s: &str) -> NodeId {
        NodeId::new(s).unwrap()
    }

    #[test]
    fn runtime_destroy_retires_only_the_current_prefab_member_and_its_overrides() {
        let mut w = World::new();
        let [root, leaf, old, fresh] = std::array::from_fn(|_| w.spawn_empty());
        for child in [leaf, old, fresh] {
            w.scene.set_parent(child, Some(root)).unwrap();
        }
        let root_id = w.node_id(root).unwrap();
        let leaf_id = w.node_id(leaf).unwrap();
        let reused = w.node_id(old).unwrap();
        // Staged replacement has already registered the new generation under the old name.
        w.bind_node(fresh, reused.clone());
        w.register_prefab_instance(
            root_id.clone(),
            PrefabInstance {
                path: "door.prefab".into(),
                members: vec![(nid("door"), root_id.clone()), (nid("leaf"), leaf_id.clone()), (nid("handle"), reused.clone())],
                replaced_components: HashMap::from([(leaf_id.clone(), vec!["mesh".into()]), (reused.clone(), vec!["material".into()])]),
            },
        );

        assert!(w.destroy_objects(&[old, leaf]));
        let live = w.prefab_instance(&root_id).unwrap();
        assert_eq!(live.members, [(nid("door"), root_id.clone()), (nid("handle"), reused.clone())]);
        assert!(!live.replaced_components.contains_key(&leaf_id));
        assert!(live.replaced_components.contains_key(&reused));
        assert_eq!(w.find_node(&reused), Some(fresh));
        assert!(w.destroy_object(root));
        assert!(w.prefabs.map.is_empty() && w.prefabs.owners.is_empty());
    }

    #[test]
    fn deleting_a_prefab_branch_preserves_order_and_restores_overrides_on_rollback_and_undo() {
        let mut w = World::new();
        let nodes = ["root", "first", "branch", "left", "right", "last"].map(nid);
        let objects = nodes.each_ref().map(|node| {
            let id = w.spawn_empty();
            w.bind_node(id, node.clone());
            id
        });
        for (child, parent) in [(1, 0), (2, 0), (3, 2), (4, 2), (5, 0)] {
            w.scene.set_parent(objects[child], Some(objects[parent])).unwrap();
        }
        let instance = PrefabInstance {
            path: "panel.prefab".into(),
            members: nodes.iter().map(|id| (id.clone(), id.clone())).collect(),
            replaced_components: nodes.iter().map(|id| (id.clone(), vec!["transform".into()])).collect(),
        };
        w.register_prefab_instance(nodes[0].clone(), instance.clone());
        let before = capture(&mut w);
        let delete = Command::Delete { node: nodes[2].clone() };
        let invalid = Command::Delete { node: nid("missing") };
        assert!(w.apply(&Command::Batch(vec![delete.clone(), invalid])).is_err());
        assert_eq!(w.prefab_instance(&nodes[0]), Some(&instance));
        assert_eq!(capture(&mut w), before);

        let applied = w.apply(&delete).unwrap();
        let live = w.prefab_instance(&nodes[0]).unwrap();
        assert_eq!(live.members.iter().map(|(_, id)| id).collect::<Vec<_>>(), [&nodes[0], &nodes[1], &nodes[5]]);
        assert_eq!(live.replaced_components.len(), 3);
        assert!(nodes[2..5].iter().all(|id| !w.prefabs.owners.contains_key(id) && !live.replaced_components.contains_key(id)));
        w.apply(&applied.inverse).unwrap();
        assert_eq!(w.prefab_instance(&nodes[0]), Some(&instance));
        assert_eq!(capture(&mut w), before);
    }

    #[test]
    fn capture_instantiate_capture_is_stable() {
        let mut w = World::new();
        let cube = w.assets.add_mesh_from(&MeshSource::Cube { size: 2.0 }).unwrap();
        let a = w.spawn(cube, Material::color(Color::RED));
        w.scene[a].name = "A".into();
        w.scene[a].transform.position = Vec3::new(1.0, 2.0, 3.0);
        w.scene[a].transform.rotation = Quat::from_rotation_y(90f32.to_radians());
        w.scene[a].body = Some(Body::default());
        let b = w.spawn_empty();
        w.scene[b].light = Some(Light::default());
        w.scene[b].visible = false;
        w.scene.set_parent(b, Some(a)).unwrap();
        let c = w.spawn_empty();
        w.scene[c].name = "C".into();

        let doc = capture(&mut w);
        assert_eq!(doc.nodes.len(), 3);
        assert_eq!(doc.nodes[1].parent.as_ref(), Some(&doc.nodes[0].id), "pre-order: the child follows its parent");
        assert!(doc.check_structure().is_empty());

        let mut w2 = World::new();
        let r = instantiate(&doc, &mut w2).unwrap();
        assert_eq!(r.roots, vec![doc.nodes[0].id.clone(), doc.nodes[2].id.clone()]);
        assert!(r.warnings.is_empty());
        assert_eq!(capture(&mut w2), doc);

        // The undo removes what was created.
        w2.apply(&r.undo).unwrap();
        assert!(w2.scene.is_empty());
    }

    #[test]
    fn a_document_that_fails_leaves_no_assets_loaded() {
        let mut doc = SceneFile::new(FileKind::Scene);
        let mut a = FileNode::new(nid("a"));
        a.components.push(("mesh".into(), mesh_to_value(&MeshSource::Cube { size: 3.0 }, &[])));
        let mut b = FileNode::new(nid("b"));
        b.components.push(("bodyy".into(), Value::Map(Vec::new())));
        doc.nodes = vec![a, b];
        let mut w = World::new();
        let before = w.assets.mesh_count();
        assert!(instantiate(&doc, &mut w).is_err());
        assert_eq!(w.assets.mesh_count(), before, "the cube of the first node went with the failed document");
        assert!(w.scene.is_empty());
    }

    #[test]
    fn a_scene_with_a_thirty_third_layer_fails_to_load() {
        let mut doc = SceneFile::new(FileKind::Scene);
        for i in 0..32 {
            let mut n = FileNode::new(nid(&format!("n{i}")));
            n.components.push(("body".into(), Value::Map(vec![("layer".into(), Value::Str(format!("layer{i}")))])));
            doc.nodes.push(n);
        }
        let mut w = World::new();
        let error = instantiate(&doc, &mut w).unwrap_err().to_string();
        assert!(error.contains("32") && error.contains("collision"), "{error}");
        assert!(w.scene.is_empty(), "nothing of the failed scene was spawned");
        assert_eq!(w.physics.layers().len(), 1, "a failed load hands out no layer");
        assert_eq!(w.physics.layers()[0].as_str(), "default");
    }

    #[test]
    fn a_transient_child_is_not_saved() {
        let mut w = World::new();
        let a = w.spawn_empty();
        w.scene[a].name = "A".into();
        let helper = w.spawn_empty();
        w.scene[helper].transient = true;
        w.scene.set_parent(helper, Some(a)).unwrap();
        let under = w.spawn_empty();
        w.scene.set_parent(under, Some(helper)).unwrap();
        let doc = capture(&mut w);
        assert_eq!(doc.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["A"]);
    }

    #[test]
    fn degrees_are_rounded_to_four_decimals() {
        assert_eq!(round_degrees(30.000002), 30.0);
        assert_eq!(round_degrees(-0.000001), 0.0);
        assert_eq!(round_degrees(-20.00001), -20.0);
        assert_eq!(round_degrees(12.34567), 12.3457);
    }

    #[test]
    fn structure_problems_are_found() {
        let node = |id: &str, parent: Option<&str>| {
            let mut n = FileNode::new(nid(id));
            n.parent = parent.map(nid);
            n
        };
        let mut f = SceneFile::new(FileKind::Scene);
        f.nodes = vec![node("a", None), node("b", Some("a")), node("a", None), node("c", Some("zz"))];
        let issues = f.check_structure();
        assert_eq!(issues.iter().map(|i| i.index).collect::<Vec<_>>(), vec![2, 3]);
        assert!(matches!(issues[0].error, StructureError::DuplicateId(_)));
        assert!(matches!(issues[1].error, StructureError::DanglingParent { .. }));

        f.nodes = vec![node("a", Some("b")), node("b", Some("a")), node("c", Some("a"))];
        let issues = f.check_structure();
        assert_eq!(issues.len(), 1, "one report per cycle, none for the nodes below it");
        assert!(matches!(&issues[0].error, StructureError::Cycle(id) if id.as_str() == "a"));
        let mut w = World::new();
        assert!(matches!(instantiate(&f, &mut w), Err(InstantiateError::Structure(_))));
        assert!(w.scene.is_empty());
    }

    #[test]
    fn deep_hierarchies_are_an_error_not_a_crash() {
        let chain = |n: usize| {
            let mut f = SceneFile::new(FileKind::Scene);
            for i in 0..n {
                let mut node = FileNode::new(nid(&format!("n{i}")));
                node.parent = (i > 0).then(|| nid(&format!("n{}", i - 1)));
                f.nodes.push(node);
            }
            f
        };
        let mut w = World::new();
        instantiate(&chain(MAX_DEPTH), &mut w).unwrap();
        // One more level through a command, by spawning or by moving.
        let leaf = nid(&format!("n{}", MAX_DEPTH - 1));
        let spawn = Command::Spawn { subtree: SceneDoc::new(NodeDoc::named("x")), parent: Some(leaf.clone()), index: None };
        assert!(w.apply(&spawn).unwrap_err().to_string().contains("levels deep"));
        let free =
            w.apply(&Command::Spawn { subtree: SceneDoc::new(NodeDoc::named("y")), parent: None, index: None }).unwrap().changed[0].clone();
        let mv = Command::Reparent { node: free, parent: Some(leaf), index: None };
        assert!(w.apply(&mv).unwrap_err().to_string().contains("levels deep"));
        for n in [MAX_DEPTH + 1, 5000] {
            let e = instantiate(&chain(n), &mut World::new()).unwrap_err().to_string();
            assert!(e.contains("levels deep"), "{e}");
        }
        // Made by code (no document limit there): what would walk it recursively refuses.
        let mut w = World::new();
        let mut parent = None;
        let mut first = None;
        for _ in 0..20_000 {
            let o = w.spawn_empty();
            if let Some(p) = parent {
                w.scene[o].parent = parent;
                w.scene[p].children.push(o);
            }
            first.get_or_insert(o);
            parent = Some(o);
        }
        let root = w.node_id(first.unwrap()).unwrap();
        assert!(w.apply(&Command::Delete { node: root }).unwrap_err().to_string().contains("levels deep"));
        assert!(w.scene.dump().lines().count() > 20_000);
        assert_eq!(capture(&mut w).nodes.len(), 20_000);
    }

    #[test]
    fn components_are_validated_and_completed() {
        let v = normalize_component("body", &Value::Map(vec![("mass".into(), Value::Int(4))])).unwrap();
        assert_eq!(v.field("mass"), Some(&Value::Float(4.0)));
        assert!(v.field("velocity").is_none(), "runtime-only fields are not part of a document");
        let e = normalize_component("body", &Value::Map(vec![("masss".into(), Value::Float(1.0))])).unwrap_err();
        assert!(e.to_string().contains("did you mean `mass`"), "{e}");
        let e = normalize_component("bodyy", &Value::Map(vec![])).unwrap_err();
        assert!(e.to_string().contains("did you mean body"), "{e}");
        assert!(normalize_component("camera", &Value::Map(vec![])).is_ok());
        assert!(normalize_component("camera", &Value::Int(1)).is_err());
    }

    #[test]
    fn runtime_only_parts_stay_visible_in_a_capture() {
        let mut w = World::new();
        let id = w.add_mesh(crate::MeshData::cube(1.0));
        w.spawn(id, Material::default());
        let doc = capture(&mut w);
        let mesh = doc.nodes[0].component("mesh").unwrap();
        assert!(matches!(mesh, Value::Enum { variant, .. } if variant == "runtime"));
    }

    #[test]
    fn duplicate_ids_in_the_world_are_rejected() {
        let mut w = World::new();
        w.spawn_empty();
        let doc = capture(&mut w);
        assert!(matches!(instantiate(&doc, &mut w), Err(InstantiateError::Spawn(CommandError::DuplicateNode(_)))));
        assert_eq!(w.scene.len(), 1);
    }

    #[test]
    fn tags_and_camera_are_instantiated() {
        let mut f = SceneFile::new(FileKind::Scene);
        let mut n = FileNode::new(nid("a"));
        n.tags = vec!["x".into()];
        n.set_component("camera", Value::Map(vec![("fov".into(), Value::Float(60.0))]));
        f.nodes.push(n);
        let mut w = World::new();
        let r = instantiate(&f, &mut w).unwrap();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(w.scene.len(), 1);
        let id = w.scene.find("").unwrap();
        assert_eq!(w.scene[id].tags(), ["x"]);
        assert_eq!(w.scene[id].camera().unwrap().fov, 60.0);
        assert_eq!(capture(&mut w).nodes[0].tags, ["x"]);
    }

    #[test]
    fn scripts_are_attached_captured_and_not_warned_about() {
        let mut f = SceneFile::new(FileKind::Scene);
        for (id, speed) in [("a", 2), ("b", 3)] {
            let mut n = FileNode::new(nid(id));
            let s = ScriptComponent { path: "src/door.luau".into(), props: vec![("speed".into(), Value::Int(speed))] };
            n.set_component("script", s.to_value());
            f.nodes.push(n);
        }
        let mut w = World::new();
        let r = instantiate(&f, &mut w).unwrap();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        let order: Vec<u32> = w.scene.scripted().iter().map(|(_, o)| o.index()).collect();
        assert_eq!(order.len(), 2);
        assert_eq!(capture(&mut w), f);
        // A misspelled key is an error with a suggestion.
        let mut bad = f.clone();
        bad.nodes[0].set_component("script", Value::Map(vec![("pth".into(), Value::Str("x".into()))]));
        let e = instantiate(&bad, &mut World::new()).unwrap_err().to_string();
        assert!(e.contains("path"), "{e}");
        // Undo removes the objects and their script entries.
        w.apply(&r.undo).unwrap();
        assert!(w.scene.scripted().is_empty());
    }

    #[test]
    fn camera_node_follows_commands_and_undo() {
        use crate::camera::CameraNode;
        let mut w = World::new();
        let free = w.scene.camera;
        let a = w.spawn_empty();
        let id = w.node_id(a).unwrap();
        w.scene[a].transform.position = Vec3::new(1.0, 2.0, 3.0);
        // No camera node: the free camera is untouched by commands.
        w.apply(&Command::SetProperty { node: id.clone(), path: "transform.position".into(), value: Value::Vec3([9.0, 9.0, 9.0]) })
            .unwrap();
        assert_eq!(w.scene.camera, free);
        let add = w.apply(&Command::AddComponent { node: id.clone(), component: "camera".into(), value: None }).unwrap();
        assert_eq!(w.scene.camera.position, Vec3::new(9.0, 9.0, 9.0));
        let set = Command::SetProperty { node: id.clone(), path: "camera.fov".into(), value: Value::Float(33.0) };
        let undo = w.apply(&set).unwrap().inverse;
        assert_eq!(w.scene.camera.fov, 33.0);
        w.apply(&undo).unwrap();
        assert_eq!(w.scene.camera.fov, CameraNode::default().fov);
        // Writing the render camera moves the node (the Luau `camera` global does this).
        w.scene.camera.position = Vec3::new(4.0, 5.0, 6.0);
        assert!(w.scene.sync_camera_to_node());
        assert_eq!(w.scene[a].transform.position, Vec3::new(4.0, 5.0, 6.0));
        // The first active node wins; deactivating it hands over, removing the last one ends the sync.
        w.apply(&Command::SetProperty { node: id.clone(), path: "camera.active".into(), value: Value::Bool(false) }).unwrap();
        assert!(w.scene.active_camera_node().is_none());
        w.apply(&add.inverse).unwrap();
        assert!(w.scene.camera_nodes().is_empty());
        w.scene.camera.fov = 20.0;
        assert!(!w.scene.sync_camera_to_node());
        assert!(w.scene.get_mut(a).unwrap().camera().is_none());
    }

    #[test]
    fn materials_keep_their_files() {
        let dir = std::env::temp_dir().join(format!("spark-doc-materials-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::ImageData::solid(Color::RED).save_png(&dir.join("tex/a.png")).unwrap();
        crate::ImageData::solid(Color::BLUE).save_png(&dir.join("tex/b.png")).unwrap();
        let world = || {
            let mut w = World::new();
            w.assets.root = dir.clone();
            w.assets.confine = true;
            w
        };
        let mut w = world();
        let o = w.spawn_empty();
        let id = w.node_id(o).unwrap();
        let set = |w: &mut World, field: &str, v: Value| {
            w.apply(&Command::SetProperty { node: id.clone(), path: format!("material.{field}"), value: v })
        };
        let undo = set(&mut w, "texture", Value::Str("tex/a.png".into())).unwrap().inverse;
        set(&mut w, "orm_map", Value::Asset("tex/b.png".into())).unwrap();
        assert!(set(&mut w, "texture", Value::Str("tex/none.png".into())).unwrap_err().to_string().contains("none.png"));
        assert!(set(&mut w, "texture", Value::Int(3)).is_err());
        let doc = capture(&mut w);
        let m = doc.nodes[0].component("material").unwrap();
        assert_eq!(m.field("texture"), Some(&Value::Asset("tex/a.png".into())));
        assert_eq!(normalize_component("material", m).unwrap().field("orm_map"), Some(&Value::Asset("tex/b.png".into())));
        let mut w2 = world();
        instantiate(&doc, &mut w2).unwrap();
        assert_eq!(capture(&mut w2), doc);
        assert!(w2.scene.iter().next().unwrap().1.material.texture.is_some());
        // Undo of the first texture: none again.
        w.apply(&undo).unwrap();
        assert!(w.scene[o].material.texture.is_none());
        // A missing file is an error that names it, and nothing is created.
        std::fs::remove_file(dir.join("tex/b.png")).unwrap();
        let mut w3 = world();
        let e = instantiate(&doc, &mut w3).unwrap_err().to_string();
        assert!(e.contains("orm_map") && e.contains("b.png") && w3.scene.is_empty(), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

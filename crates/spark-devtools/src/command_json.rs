//! The JSON form of a [`Command`] (ADR 0005, devtools protocol 4).
//!
//! ```json
//! {"op":"set","node":"a1f3c09e","path":"body.mass","value":80.0}
//! {"op":"spawn","node":{"name":"Crate","components":{"transform":{"position":[0,1,0]}}},"parent":null,"index":null}
//! {"op":"batch","commands":[{"op":"delete","node":"a1f3c09e"},{"op":"reparent","node":"b2","parent":"c3"}]}
//! ```
//!
//! `{"op":"set","node":"@environment","path":"sun.intensity","value":2.0}` edits the scene environment (`sun`,
//! `ambient`, `background`, `fog`, `sky`); `@environment` is accepted by `set` only.
//!
//! `op` is one of `spawn`, `delete`, `set`, `reparent`, `add_component`, `remove_component`, `batch`, `restore`.
//!
//! Property values are [`spark_reflect::Value`]s in a natural JSON form ([`value_to_json`] / [`value_from_json`]):
//!
//! | JSON | Value |
//! |---|---|
//! | `true` | `Bool` |
//! | `5` (no fraction) | `Int` (for integer fields) |
//! | `5.0`, `0.25` | `Float` (for float fields: write the `.0`) |
//! | `"text"` | `Str` (also a unit enum variant) |
//! | `[x, y]`, `[x, y, z]`, `[x, y, z, w]` of numbers | `Vec2`, `Vec3`, `Vec4` (a color is a `Vec4`) |
//! | arrays in a reflected list of floats (including 2-4 elements), or any other array | `List` |
//! | `{"$variant":"cylinder","radius":0.5}` | `Enum` |
//! | `{"$color":[r,g,b,a]}`, `{"$node":"id"}`, `{"$asset":"path"}` | `Color`, `NodeRef`, `Asset` |
//! | `{"variant":"box","size":[1,1]}` from `docs/api.json` | `Enum` only for a reflected enum field; otherwise `Map` |
//! | other objects | `Map` |
//! | `null` | `None` |
//!
//! `Restore` carries exact in-process state (a quaternion bit for bit, texture and mesh handles) and has no JSON form:
//! the game keeps those commands and hands out `{"op":"restore","token":N}` instead. [`command_from_json`] asks a
//! resolver for the stored command, so a token is accepted anywhere a command is, also inside a `batch`.

use serde_json::{Map, Number, Value as Json};
use spark_core::doc::strip_transient;
use spark_core::{Command, MeshDoc, MeshSource, MeshState, NodeDoc, NodeId, Object, SceneDoc, registry::registry};
use spark_reflect::{FieldType, ReflectEnum, Value};

/// Why a JSON command could not be read (or written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    /// Stable code: `bad_command`, `invalid_node_id`, `unknown_token`, `not_representable`.
    pub code: &'static str,
    pub message: String,
    /// Where in the command the problem is, e.g. `commands[1].node`.
    pub path: Option<String>,
}

impl JsonError {
    fn new(code: &'static str, path: &str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), path: (!path.is_empty()).then(|| path.to_string()) }
    }
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.path {
            Some(p) => write!(f, "{p}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for JsonError {}

type Res<T> = Result<T, JsonError>;

// ---------------------------------------------------------------------------------------------------------
// Values

fn f32_json(x: f32) -> Json {
    // The shortest text that reads back as the same f32 (0.1 stays 0.1 and not 0.10000000149011612).
    x.to_string().parse::<f64>().ok().and_then(Number::from_f64).map_or(Json::Null, Json::Number)
}

fn array(a: &[f32]) -> Json {
    Json::Array(a.iter().copied().map(f32_json).collect())
}

/// The JSON form of a value (see the module docs).
pub fn value_to_json(v: &Value) -> Json {
    match v {
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => Json::Number((*i).into()),
        Value::Float(f) => Number::from_f64(*f).map_or(Json::Null, Json::Number),
        Value::Str(s) => Json::String(s.clone()),
        Value::Vec2(a) => array(a),
        Value::Vec3(a) => array(a),
        Value::Vec4(a) => array(a),
        Value::Color(a) => tagged("$color", array(a)),
        Value::Enum { variant, fields } => {
            let mut m = Map::new();
            m.insert("$variant".into(), Json::String(variant.clone()));
            for (k, f) in fields {
                m.insert(k.clone(), value_to_json(f));
            }
            Json::Object(m)
        }
        Value::List(l) => Json::Array(l.iter().map(value_to_json).collect()),
        Value::Map(pairs) => Json::Object(pairs.iter().map(|(k, v)| (k.clone(), value_to_json(v))).collect()),
        Value::NodeRef(s) => tagged("$node", Json::String(s.clone())),
        Value::Asset(s) => tagged("$asset", Json::String(s.clone())),
        Value::None => Json::Null,
    }
}

fn tagged(key: &str, v: Json) -> Json {
    let mut m = Map::new();
    m.insert(key.into(), v);
    Json::Object(m)
}

/// Reads the JSON form of a value. Never fails on shape (anything is some value); the registry validates types.
pub fn value_from_json(j: &Json) -> Res<Value> {
    value_at(j, "value")
}

fn floats<const N: usize>(a: &[Json]) -> Option<[f32; N]> {
    let mut out = [0.0; N];
    for (o, j) in out.iter_mut().zip(a) {
        *o = j.as_f64()? as f32;
    }
    Some(out)
}

fn value_at(j: &Json, at: &str) -> Res<Value> {
    typed_value_at(j, at, None)
}

fn unwrapped(mut ty: FieldType) -> FieldType {
    while let FieldType::Option(inner) = ty {
        ty = *inner;
    }
    ty
}

fn member_type(ty: FieldType, name: &str) -> Option<FieldType> {
    let FieldType::Struct(info) = unwrapped(ty) else { return None };
    info().field(name).map(|field| field.ty)
}

pub fn property_type(path: &str) -> Option<FieldType> {
    let mut parts = path.split('.');
    let component = registry().component(parts.next()?)?;
    parts.try_fold(FieldType::Struct(component.type_info), member_type)
}

// Use the declared field type only to disambiguate short numeric lists and API enum defaults.
// Free-form script values keep vector inference and ordinary map keys. The registry validates the result.
fn typed_value_at(j: &Json, at: &str, ty: Option<FieldType>) -> Res<Value> {
    Ok(match j {
        Json::Null => Value::None,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Int(i),
            None => Value::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(s) => Value::Str(s.clone()),
        Json::Array(a) => {
            let item = match ty.map(unwrapped) {
                Some(FieldType::List(inner)) => Some(*inner),
                _ => None,
            };
            let vector = !matches!(item, Some(FieldType::Float)) && a.iter().all(Json::is_number);
            match (vector, a.len()) {
                (true, 2) => Value::Vec2(floats(a).expect("numbers")),
                (true, 3) => Value::Vec3(floats(a).expect("numbers")),
                (true, 4) => Value::Vec4(floats(a).expect("numbers")),
                _ => Value::List(a.iter().enumerate().map(|(i, x)| typed_value_at(x, &format!("{at}[{i}]"), item)).collect::<Res<_>>()?),
            }
        }
        Json::Object(m) => {
            // The devtools wire tag always wins. The API's plain "variant" key is not reserved in user maps.
            let tag =
                if !m.contains_key("$variant") && matches!(ty.map(unwrapped), Some(FieldType::Enum(_))) { "variant" } else { "$variant" };
            if let Some(Json::String(variant)) = m.get(tag) {
                let fields = m
                    .iter()
                    .filter(|(k, _)| *k != tag)
                    .map(|(k, v)| Ok((k.clone(), value_at(v, &format!("{at}.{k}"))?)))
                    .collect::<Res<_>>()?;
                return Ok(Value::Enum { variant: variant.clone(), fields });
            }
            if m.len() == 1 {
                let (k, v) = m.iter().next().expect("one entry");
                match (k.as_str(), v) {
                    ("$color", Json::Array(a)) => {
                        let c = floats::<4>(a).filter(|_| a.len() == 4);
                        return c.map(Value::Color).ok_or_else(|| JsonError::new("bad_command", at, "`$color` is [r, g, b, a]"));
                    }
                    ("$node", Json::String(s)) => return Ok(Value::NodeRef(s.clone())),
                    ("$asset", Json::String(s)) => return Ok(Value::Asset(s.clone())),
                    _ => {}
                }
            }
            Value::Map(
                m.iter()
                    .map(|(k, v)| {
                        let field = ty.and_then(|t| member_type(t, k));
                        Ok((k.clone(), typed_value_at(v, &format!("{at}.{k}"), field)?))
                    })
                    .collect::<Res<_>>()?,
            )
        }
    })
}

// ---------------------------------------------------------------------------------------------------------
// Nodes

/// A node (and its children) as JSON: `{"id","name","visible","components":{...},"lod":[...],"children":[...]}`.
fn node_to_json(n: &NodeDoc) -> Json {
    let mut o = Object::empty();
    o.transform = n.transform;
    o.material = n.material;
    o.body = n.body.clone();
    o.body2d = n.body2d.clone();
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
    o.terrain_spec = n.terrain_spec.clone();
    o.nav_agent = n.nav_agent.clone();
    o.sequence = n.sequence.clone();
    o.sound = n.sound.clone();
    o.soft_body = n.soft_body.clone();
    o.blocks = n.blocks.clone();
    o.solid = n.solid.clone();
    o.nav_obstacle = n.nav_obstacle.clone();
    let mut comps = Map::new();
    if let Some(c) = &n.camera {
        comps.insert("camera".into(), value_to_json(&spark_reflect::Reflect::to_value(c)));
    }
    if let Some(s) = &n.script {
        comps.insert("script".into(), value_to_json(&s.to_value()));
    }
    for c in registry().components {
        if c.name != "mesh"
            && let Some(v) = (c.get)(&o)
        {
            // Local texture handles cannot be reconstructed on another host. Use a project path with
            // `set particles.texture` or `set trail.texture` after spawning.
            let v = if matches!(c.name, "particles" | "trail") { strip_transient(c.info(), v, false) } else { v };
            comps.insert(c.name.to_string(), value_to_json(&v));
        }
    }
    if !n.tags.is_empty() {
        comps.insert("tags".into(), Json::Array(n.tags.iter().cloned().map(Json::String).collect()));
    }
    let mut m = Map::new();
    if let Some(id) = &n.id {
        m.insert("id".into(), Json::String(id.to_string()));
    }
    m.insert("name".into(), Json::String(n.name.clone()));
    m.insert("visible".into(), Json::Bool(n.visible));
    if let Some(ms) = &n.mesh {
        comps.insert("mesh".into(), value_to_json(&ms.mesh.source.to_value()));
        if !ms.lod.is_empty() {
            let lod = ms.lod.iter().map(|(d, m)| {
                let mut e = Map::new();
                e.insert("distance".into(), f32_json(*d));
                e.insert("mesh".into(), value_to_json(&m.source.to_value()));
                Json::Object(e)
            });
            m.insert("lod".into(), Json::Array(lod.collect()));
        }
    }
    m.insert("components".into(), Json::Object(comps));
    if !n.children.is_empty() {
        m.insert("children".into(), Json::Array(n.children.iter().map(node_to_json).collect()));
    }
    Json::Object(m)
}

fn reflect_err(at: &str, e: spark_reflect::ReflectError) -> JsonError {
    JsonError::new("bad_command", at, e.to_string())
}

fn mesh_doc(j: &Json, at: &str) -> Res<MeshDoc> {
    let v = file_form_mesh(value_at(j, at)?);
    MeshSource::from_value(&v).map(MeshDoc::from_source).map_err(|e| reflect_err(at, e))
}

/// A mesh written the way a `.scene` file writes it, `{"primitive": "box", "size": [1, 1, 1]}`, as the enum the registry
/// reads (`{"$variant": "box", "size": ...}`). Agents copy what `scene_read` and the files show, so both forms work. An
/// `asset` mesh keeps its own `primitive` field (the part of a model), so only the built-in shapes are rewritten.
fn file_form_mesh(v: Value) -> Value {
    let Value::Map(pairs) = &v else { return v };
    let Some(Value::Str(variant)) = pairs.iter().find(|(k, _)| k == "primitive").map(|(_, v)| v) else { return v };
    if variant == "asset" || pairs.iter().any(|(k, _)| k == "path") {
        return v;
    }
    let fields = pairs.iter().filter(|(k, _)| k != "primitive").cloned().collect();
    Value::Enum { variant: variant.clone(), fields }
}

fn opt_array_field<'a>(m: &'a Map<String, Json>, key: &str, at: &str) -> Res<Option<&'a [Json]>> {
    match m.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Array(items)) => Ok(Some(items)),
        Some(_) => Err(JsonError::new("bad_command", &join(at, key), "expected an array or null")),
    }
}

fn node_from_json(j: &Json, at: &str) -> Res<NodeDoc> {
    let Json::Object(m) = j else { return Err(JsonError::new("bad_command", at, "a node is an object")) };
    for k in m.keys() {
        if !["id", "name", "visible", "components", "lod", "children"].contains(&k.as_str()) {
            return Err(JsonError::new(
                "bad_command",
                &format!("{at}.{k}"),
                "unknown node field (id, name, visible, components, lod, children)",
            ));
        }
    }
    let mut n = NodeDoc::default();
    if let Some(id) = m.get("id").filter(|v| !v.is_null()) {
        n.id = Some(node_id(id, &format!("{at}.id"))?);
    }
    if let Some(name) = m.get("name") {
        n.name = name.as_str().ok_or_else(|| JsonError::new("bad_command", &format!("{at}.name"), "expected a string"))?.to_string();
    }
    if let Some(v) = m.get("visible") {
        n.visible = v.as_bool().ok_or_else(|| JsonError::new("bad_command", &format!("{at}.visible"), "expected true or false"))?;
    }
    let mut o = Object::empty();
    let mut mesh = None;
    if let Some(Json::Object(comps)) = m.get("components") {
        let reg = registry();
        for (name, cj) in comps {
            let cat = format!("{at}.components.{name}");
            if name == "tags" {
                // Not a registry component, but addressed like one (path `tags`): a list of strings.
                let v = value_at(cj, &cat)?;
                registry().set_prop(&mut o, "tags", v).map_err(|e| reflect_err(&cat, e))?;
                continue;
            }
            let Some(info) = reg.component(name) else {
                let hint = spark_reflect::did_you_mean(name, reg.components.iter().map(|c| c.name));
                let hint = if hint.is_empty() { String::new() } else { format!(" (did you mean {}?)", hint.join(", ")) };
                return Err(JsonError::new("bad_command", &cat, format!("unknown component '{name}'{hint}")));
            };
            if name == "mesh" {
                mesh = Some(mesh_doc(cj, &cat)?);
                continue;
            }
            let v = typed_value_at(cj, &cat, Some(FieldType::Struct(info.type_info)))?;
            let res = if info.required { (info.set)(&mut o, "", v) } else { (info.add)(&mut o, Some(&v)) };
            res.map_err(|e| reflect_err(&cat, e))?;
        }
    } else if m.get("components").is_some_and(|c| !c.is_null()) {
        return Err(JsonError::new("bad_command", &format!("{at}.components"), "expected an object"));
    }
    n.camera = o.camera().copied();
    n.script = o.script().cloned();
    n.tags = o.tags().to_vec();
    n.animator = o.animator;
    n.transform = o.transform;
    n.material = o.material;
    n.body = o.body;
    n.body2d = o.body2d;
    n.vehicle = o.vehicle;
    n.cloth = o.cloth;
    n.light = o.light;
    n.emitter = o.emitter.clone();
    n.trail = o.trail;
    n.spline = o.spline;
    n.decal = o.decal;
    n.reflection_probe = o.reflection_probe;
    n.water = o.water;
    n.foliage = o.foliage.clone();
    n.hair = o.hair.clone();
    n.camera_rig = o.camera_rig;
    n.destructible = o.destructible;
    n.terrain_spec = o.terrain_spec;
    n.nav_agent = o.nav_agent;
    n.sequence = o.sequence;
    n.sound = o.sound;
    n.soft_body = o.soft_body;
    n.blocks = o.blocks;
    n.solid = o.solid;
    n.nav_obstacle = o.nav_obstacle;
    let levels = opt_array_field(m, "lod", at)?;
    if levels.is_some() && mesh.is_none() {
        return Err(JsonError::new("bad_command", &join(at, "lod"), "lod requires a base mesh in components.mesh"));
    }
    if let Some(mesh) = mesh {
        let mut lod = Vec::new();
        if let Some(levels) = levels {
            for (i, l) in levels.iter().enumerate() {
                let lat = format!("{at}.lod[{i}]");
                let d = l
                    .get("distance")
                    .and_then(Json::as_f64)
                    .filter(|d| (0.0..=f64::from(f32::MAX)).contains(d))
                    .ok_or_else(|| JsonError::new("bad_command", &join(&lat, "distance"), "expected a non-negative finite f32"))?;
                let src = l.get("mesh").ok_or_else(|| JsonError::new("bad_command", &lat, "missing `mesh`"))?;
                lod.push((d as f32, mesh_doc(src, &format!("{lat}.mesh"))?));
            }
        }
        n.mesh = Some(MeshState { mesh, lod });
    }
    if let Some(kids) = opt_array_field(m, "children", at)? {
        for (i, k) in kids.iter().enumerate() {
            n.children.push(node_from_json(k, &format!("{at}.children[{i}]"))?);
        }
    }
    Ok(n)
}

// ---------------------------------------------------------------------------------------------------------
// Commands

fn opt_id(id: &Option<NodeId>) -> Json {
    id.as_ref().map_or(Json::Null, |i| Json::String(i.to_string()))
}

fn opt_index(i: &Option<usize>) -> Json {
    i.map_or(Json::Null, |i| Json::Number(i.into()))
}

/// The JSON form of a command. `Restore` has none (the game hands out a token instead): `not_representable`.
pub fn command_to_json(cmd: &Command) -> Res<Json> {
    let mut m = Map::new();
    let mut put = |k: &str, v: Json| {
        m.insert(k.to_string(), v);
    };
    match cmd {
        Command::Spawn { subtree, parent, index } => {
            put("op", "spawn".into());
            put("node", node_to_json(&subtree.root));
            put("parent", opt_id(parent));
            put("index", opt_index(index));
        }
        Command::Delete { node } => {
            put("op", "delete".into());
            put("node", node.to_string().into());
        }
        Command::SetProperty { node, path, value } => {
            put("op", "set".into());
            put("node", node.to_string().into());
            put("path", path.clone().into());
            put("value", value_to_json(value));
        }
        Command::Reparent { node, parent, index } => {
            put("op", "reparent".into());
            put("node", node.to_string().into());
            put("parent", opt_id(parent));
            put("index", opt_index(index));
        }
        Command::AddComponent { node, component, value } => {
            put("op", "add_component".into());
            put("node", node.to_string().into());
            put("component", component.clone().into());
            put("value", value.as_ref().map_or(Json::Null, value_to_json));
        }
        Command::RemoveComponent { node, component } => {
            put("op", "remove_component".into());
            put("node", node.to_string().into());
            put("component", component.clone().into());
        }
        Command::Restore { .. } => {
            return Err(JsonError::new("not_representable", "", "a restore command holds exact in-process state and has no JSON form"));
        }
        Command::Batch(cmds) => {
            put("op", "batch".into());
            put("commands", Json::Array(cmds.iter().map(command_to_json).collect::<Res<_>>()?));
        }
    }
    Ok(Json::Object(m))
}

fn node_id(j: &Json, at: &str) -> Res<NodeId> {
    let s = j.as_str().ok_or_else(|| JsonError::new("invalid_node_id", at, "a node id is a string"))?;
    NodeId::new(s).map_err(|e| JsonError::new("invalid_node_id", at, e.to_string()))
}

/// A node address: a node id or the reserved `@environment`.
fn node_addr(j: &Json, at: &str) -> Res<NodeId> {
    let s = j.as_str().ok_or_else(|| JsonError::new("invalid_node_id", at, "a node id is a string"))?;
    NodeId::address(s).map_err(|e| JsonError::new("invalid_node_id", at, e.to_string()))
}

fn field<'a>(m: &'a Map<String, Json>, k: &str, at: &str) -> Res<&'a Json> {
    m.get(k).ok_or_else(|| JsonError::new("bad_command", at, format!("missing `{k}`")))
}

fn string(m: &Map<String, Json>, k: &str, at: &str) -> Res<String> {
    let kat = join(at, k);
    field(m, k, at)?.as_str().map(str::to_string).ok_or_else(|| JsonError::new("bad_command", &kat, "expected a string"))
}

fn join(at: &str, k: &str) -> String {
    if at.is_empty() { k.to_string() } else { format!("{at}.{k}") }
}

fn node_field(m: &Map<String, Json>, k: &str, at: &str) -> Res<NodeId> {
    node_addr(field(m, k, at)?, &join(at, k))
}

fn opt_node_field(m: &Map<String, Json>, k: &str, at: &str) -> Res<Option<NodeId>> {
    match m.get(k) {
        None | Some(Json::Null) => Ok(None),
        Some(j) => node_addr(j, &join(at, k)).map(Some),
    }
}

fn opt_index_field(m: &Map<String, Json>, k: &str, at: &str) -> Res<Option<usize>> {
    match m.get(k) {
        None | Some(Json::Null) => Ok(None),
        Some(j) => j
            .as_u64()
            .map(|i| Some(i as usize))
            .ok_or_else(|| JsonError::new("bad_command", &join(at, k), "expected a non-negative integer")),
    }
}

/// Reads a command. `resolve` maps a `restore` token to the command the game stored for it.
pub fn command_from_json(j: &Json, resolve: &dyn Fn(u64) -> Option<Command>) -> Res<Command> {
    command_at(j, "", resolve)
}

fn command_at(j: &Json, at: &str, resolve: &dyn Fn(u64) -> Option<Command>) -> Res<Command> {
    let Json::Object(m) = j else { return Err(JsonError::new("bad_command", at, "a command is an object with an `op`")) };
    let op = string(m, "op", at)?;
    Ok(match op.as_str() {
        "spawn" => Command::Spawn {
            subtree: SceneDoc::new(node_from_json(field(m, "node", at)?, &join(at, "node"))?),
            parent: opt_node_field(m, "parent", at)?,
            index: opt_index_field(m, "index", at)?,
        },
        "delete" => Command::Delete { node: node_field(m, "node", at)? },
        "set" => {
            let node = node_field(m, "node", at)?;
            let path = string(m, "path", at)?;
            let value = typed_value_at(field(m, "value", at)?, &join(at, "value"), property_type(&path))?;
            Command::SetProperty { node, path, value }
        }
        "reparent" => Command::Reparent {
            node: node_field(m, "node", at)?,
            parent: opt_node_field(m, "parent", at)?,
            index: opt_index_field(m, "index", at)?,
        },
        "add_component" => {
            let node = node_field(m, "node", at)?;
            let component = string(m, "component", at)?;
            let value = match m.get("value") {
                None | Some(Json::Null) => None,
                Some(v) => Some(typed_value_at(v, &join(at, "value"), property_type(&component))?),
            };
            Command::AddComponent { node, component, value }
        }
        "remove_component" => Command::RemoveComponent { node: node_field(m, "node", at)?, component: string(m, "component", at)? },
        "batch" => {
            let Json::Array(list) = field(m, "commands", at)? else {
                return Err(JsonError::new("bad_command", &join(at, "commands"), "expected an array of commands"));
            };
            let mut out = Vec::with_capacity(list.len());
            for (i, c) in list.iter().enumerate() {
                out.push(command_at(c, &format!("{}[{i}]", join(at, "commands")), resolve)?);
            }
            Command::Batch(out)
        }
        "restore" => {
            let token = field(m, "token", at)?
                .as_u64()
                .ok_or_else(|| JsonError::new("bad_command", &join(at, "token"), "expected a non-negative integer"))?;
            resolve(token).ok_or_else(|| {
                JsonError::new("unknown_token", &join(at, "token"), format!("restore token {token} is unknown or expired"))
            })?
        }
        other => {
            let ops = ["spawn", "delete", "set", "reparent", "add_component", "remove_component", "batch", "restore"];
            let hint = spark_reflect::did_you_mean(other, ops);
            let hint =
                if hint.is_empty() { format!(" (one of {})", ops.join(", ")) } else { format!(" (did you mean {}?)", hint.join(", ")) };
            return Err(JsonError::new("bad_command", &join(at, "op"), format!("unknown op '{other}'{hint}")));
        }
    })
}

/// Whether the exact form of the command matters for undo: it contains a `Restore` or a `Spawn` (the inverse of a
/// `Delete` carries the captured subtree with texture and mesh handles). The game keeps such inverses and hands out a
/// token instead of their JSON.
pub fn needs_token(cmd: &Command) -> bool {
    match cmd {
        Command::Restore { .. } | Command::Spawn { .. } => true,
        Command::Batch(v) => v.iter().any(needs_token),
        _ => false,
    }
}

/// The command with whole numbers in values turned into floats (`Some` only if something changed). JSON has one
/// number type, so `"value": 5` reads as an integer; a float field rejects that, and this lets the game retry.
pub fn widen_ints(cmd: &Command) -> Option<Command> {
    fn widen(v: &Value) -> Option<Value> {
        match v {
            Value::Int(i) => Some(Value::Float(*i as f64)),
            Value::List(l) => {
                let new: Vec<Option<Value>> = l.iter().map(widen).collect();
                new.iter()
                    .any(Option::is_some)
                    .then(|| Value::List(l.iter().zip(new).map(|(o, n)| n.unwrap_or_else(|| o.clone())).collect()))
            }
            Value::Map(p) => {
                let new: Vec<Option<Value>> = p.iter().map(|(_, v)| widen(v)).collect();
                new.iter()
                    .any(Option::is_some)
                    .then(|| Value::Map(p.iter().zip(new).map(|((k, o), n)| (k.clone(), n.unwrap_or_else(|| o.clone()))).collect()))
            }
            _ => None,
        }
    }
    match cmd {
        Command::SetProperty { node, path, value } => {
            widen(value).map(|value| Command::SetProperty { node: node.clone(), path: path.clone(), value })
        }
        Command::AddComponent { node, component, value: Some(v) } => {
            widen(v).map(|v| Command::AddComponent { node: node.clone(), component: component.clone(), value: Some(v) })
        }
        Command::Batch(v) => {
            let new: Vec<Option<Command>> = v.iter().map(widen_ints).collect();
            new.iter()
                .any(Option::is_some)
                .then(|| Command::Batch(v.iter().zip(new).map(|(o, n)| n.unwrap_or_else(|| o.clone())).collect()))
        }
        _ => None,
    }
}

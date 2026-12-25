//! The live link: mirroring document edits to the running game.
//!
//! While the game runs in its own process (devtools protocol 4), every command applied to the scene document
//! ([`super::document::SceneDocument::take_applied`]; an undo arrives as its inverse command) is sent to the game as
//! JSON (`EditorCommand::Command { request, json }`). [`live_json`] is that conversion.
//!
//! Most commands have a JSON form already ([`command_to_json`]). [`Command::Restore`] has none: it carries exact
//! in-process state (texture and mesh handles of *this* process, a quaternion bit for bit) that means nothing in the
//! game's process. It is expanded here into plain commands that reach the same document state: the game ends up with
//! what a save and reload would give it, and keeps the runtime handles it holds itself.
//!
//! No egui here.

use engine::doc::strip_transient;
use engine::registry::registry;
use engine::{Command, ComponentState, MeshSource, NodeId, Sky};
use serde_json::{Map, Value as Json, json};
use spark_devtools::command_json::{command_to_json, value_to_json};
use spark_reflect::{FieldFlags, Reflect, ReflectEnum, Value};

use super::document::euler_degrees;

/// The JSON command that makes the running game follow `cmd`, or `None` when nothing of it can be sent (a mesh that
/// exists only at run time, an empty batch).
///
/// A `Restore` becomes one or several plain commands (see the module docs); several are wrapped in a `batch`, so the
/// game applies them all or nothing like the editor did. A batch with a part that cannot be sent is not sent at all: half of
/// an edit would leave the game in a state the editor never had.
pub fn live_json(cmd: &Command) -> Option<Json> {
    let mut parts = convert(cmd)?;
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(batch(parts)),
    }
}

fn batch(commands: Vec<Json>) -> Json {
    json!({ "op": "batch", "commands": commands })
}

/// The plain commands for `cmd`, in order. `None` = not convertible.
fn convert(cmd: &Command) -> Option<Vec<Json>> {
    match cmd {
        Command::Restore { node, state } => restore(node, state),
        Command::Batch(cmds) => {
            // Each part stays one command (a nested batch when a restore expanded), so the structure the editor
            // applied is still visible in the game's log.
            let mut parts = Vec::new();
            for c in cmds.iter().filter(|c| !matches!(c, Command::Batch(v) if v.is_empty())) {
                // Prefab registration describes how the editor saves the subtree, not a runtime
                // component. Its companion Spawn already carries the expanded objects.
                if matches!(c, Command::Restore { state: ComponentState::Prefab(_), .. }) {
                    continue;
                }
                parts.push(live_json(c)?);
            }
            (!parts.is_empty()).then(|| vec![batch(parts)])
        }
        other => command_to_json(other).ok().map(|j| vec![j]),
    }
}

fn set(node: &NodeId, path: &str, value: &Value) -> Json {
    json!({ "op": "set", "node": node.as_str(), "path": path, "value": value_to_json(value) })
}

fn add(node: &NodeId, component: &str, value: &Value) -> Json {
    json!({ "op": "add_component", "node": node.as_str(), "component": component, "value": value_to_json(value) })
}

fn remove(node: &NodeId, component: &str) -> Json {
    json!({ "op": "remove_component", "node": node.as_str(), "component": component })
}

/// An optional component: present = add (which replaces) with its document value, absent = remove.
fn optional<T: Reflect>(node: &NodeId, component: &str, state: Option<&T>) -> Vec<Json> {
    match state {
        Some(c) => {
            let v = c.to_value();
            // Runtime-only fields (velocities, handles) belong to the game's own simulation.
            let v = match registry().component(component) {
                Some(info) => strip_transient(info.info(), v, false),
                None => v,
            };
            vec![add(node, component, &v)]
        }
        None => vec![remove(node, component)],
    }
}

fn restore(node: &NodeId, state: &ComponentState) -> Option<Vec<Json>> {
    Some(match state {
        ComponentState::Transform(t) => vec![
            set(node, "transform.position", &Value::Vec3(t.position.to_array())),
            set(node, "transform.rotation", &euler_degrees(t.rotation)),
            set(node, "transform.scale", &Value::Vec3(t.scale.to_array())),
        ],
        ComponentState::Material(m) => {
            // Field by field and never the whole component: a whole-component write would drop the texture and
            // shader handles the game holds (they are not settable and ours are meaningless over there).
            let info = registry().component("material")?.info();
            let Value::Map(pairs) = m.to_value() else { return None };
            let skip =
                |k: &str| info.field(k).is_none_or(|f| f.flags.contains(FieldFlags::TRANSIENT) || f.flags.contains(FieldFlags::READ_ONLY));
            pairs.iter().filter(|(k, _)| !skip(k)).map(|(k, v)| set(node, &format!("material.{k}"), v)).collect()
        }
        ComponentState::Body(b) => optional(node, "body", b.as_ref()),
        ComponentState::Body2d(b) => optional(node, "body2d", b.as_ref()),
        ComponentState::Light(l) => optional(node, "light", l.as_ref()),
        ComponentState::Particles(p) => optional(node, "particles", p.as_ref()),
        ComponentState::Animator(a) => optional(node, "animator", a.as_ref()),
        ComponentState::Camera(c) => optional(node, "camera", c.as_ref()),
        ComponentState::Vehicle(v) => optional(node, "vehicle", v.as_ref()),
        ComponentState::Cloth(c) => optional(node, "cloth", c.as_ref()),
        ComponentState::Trail(t) => optional(node, "trail", t.as_ref()),
        ComponentState::Spline(s) => optional(node, "spline", s.as_ref()),
        ComponentState::Decal(d) => optional(node, "decal", d.as_ref()),
        ComponentState::ReflectionProbe(p) => optional(node, "reflection_probe", p.as_ref()),
        ComponentState::Water(w) => optional(node, "water", w.as_ref()),
        ComponentState::Foliage(f) => optional(node, "foliage", f.as_ref()),
        ComponentState::Hair(h) => optional(node, "hair", h.as_deref()),
        ComponentState::CameraRig(r) => optional(node, "camera_rig", r.as_ref()),
        ComponentState::Destructible(d) => optional(node, "destructible", d.as_ref()),
        ComponentState::Terrain(t) => optional(node, "terrain", t.as_ref()),
        ComponentState::NavAgent(a) => optional(node, "nav_agent", a.as_ref()),
        ComponentState::Sequence(s) => optional(node, "sequence", s.as_ref()),
        ComponentState::Sound(s) => optional(node, "sound", s.as_ref()),
        ComponentState::SoftBody(s) => optional(node, "soft_body", s.as_ref()),
        ComponentState::Blocks(b) => optional(node, "blocks", b.as_ref()),
        ComponentState::Solid(s) => optional(node, "solid", s.as_ref()),
        ComponentState::NavObstacle(o) => optional(node, "nav_obstacle", o.as_ref()),
        ComponentState::Script(Some(s)) => vec![add(node, "script", &s.to_value())],
        ComponentState::Script(None) => vec![remove(node, "script")],
        ComponentState::Mesh(Some(ms)) => {
            // A mesh without a recipe exists only in the editor's process: there is nothing to send.
            if ms.mesh.source == MeshSource::RuntimeOnly {
                return None;
            }
            vec![add(node, "mesh", &ms.mesh.source.to_value())]
        }
        ComponentState::Mesh(None) => vec![remove(node, "mesh")],
        ComponentState::Prefab(_) => return None,
        ComponentState::Environment(e) => {
            let env = NodeId::environment();
            let Value::Map(pairs) = e.to_value() else { return None };
            let mut out = Map::new();
            for (k, v) in pairs {
                // The sky's cubemap is a runtime handle of this process.
                let v = if k == "sky" { strip_transient(Sky::type_info(), v, false) } else { v };
                out.insert(k, set(&env, "", &v));
            }
            // A fixed order (not the map's): the game's log and the tests read the same every time.
            ["ambient", "background", "sun", "fog", "sky"]
                .iter()
                .filter_map(|k| {
                    let mut j = out.remove(*k)?;
                    j["path"] = Json::String((*k).to_string());
                    Some(j)
                })
                .collect()
        }
    })
}

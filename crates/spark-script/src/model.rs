//! Scripts: glTF models (`Model.load`, `spawn(model)`), animation playback, `obj:find`, `obj:paint`,
//! and the character controller (`obj:move`).

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::anim_graph::{Condition, EventArg, Ik, Motion, State, Transition};
use spark_core::animation::{self, AnimParams, FootChain, FootIk};
use spark_core::motion::MotionMatchingSpec;
use spark_core::{Material, ModelId, ObjectId, Vec3, World, lips};

use crate::convert::*;
use crate::types::Obj;

/// Handle to a loaded model.
#[derive(Clone, Copy)]
pub struct LuaModel(pub ModelId);

impl UserData for LuaModel {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("name", |lua, this| with(lua, |w| Ok(w.assets.model(this.0).map(|m| m.name.clone()).unwrap_or_default())));
        f.add_field_method_get("animations", |lua, this| {
            with(lua, |w| Ok(w.assets.model(this.0).map(|m| m.clip_names()).unwrap_or_default()))
        });
        f.add_field_method_get("nodes", |lua, this| {
            with(lua, |w| {
                Ok(w.assets
                    .model(this.0)
                    .map(|m| m.nodes.iter().filter(|n| n.name != "__fbx_root").map(|n| n.name.clone()).collect::<Vec<_>>())
                    .unwrap_or_default())
            })
        });
        f.add_field_method_get("size", |lua, this| {
            with(lua, |w| Ok(vv(w.assets.model(this.0).map(|m| m.bounds.size()).unwrap_or_default())))
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method(
            "retarget",
            |lua, this, (source, clip, name, options): (mlua::UserDataRef<LuaModel>, String, String, Option<Table>)| {
                let mut mapping = std::collections::BTreeMap::new();
                let mut scale = 1.0;
                if let Some(options) = options {
                    for entry in options.pairs::<String, Value>() {
                        let (key, value) = entry?;
                        match key.as_str() {
                            "scale" => scale = positive(to_num(&value, "retarget scale")?, "retarget scale")?,
                            "map" => {
                                let Value::Table(map) = value else { return Err(rt("retarget: map must contain source and target names")) };
                                for pair in map.pairs::<String, String>() {
                                    let (source, target) = pair?;
                                    mapping.insert(source, target);
                                }
                            }
                            _ => return Err(rt(format!("retarget: unknown option '{key}' (allowed: map, scale)"))),
                        }
                    }
                }
                with(lua, |w| {
                    w.assets.retarget_animation(this.0, source.0, &clip, &name, &mapping, scale).map_err(|e| rt(format!("retarget: {e}")))
                })
            },
        );
        m.add_method(
            "retarget_humanoid",
            |lua, this, (source, clip, name, overrides): (mlua::UserDataRef<LuaModel>, String, String, Option<Table>)| {
                let mut mapping = std::collections::BTreeMap::new();
                if let Some(overrides) = overrides {
                    for pair in overrides.pairs::<String, String>() {
                        let (from, to) = pair?;
                        mapping.insert(from, to);
                    }
                }
                with(lua, |w| {
                    w.assets
                        .retarget_humanoid(this.0, source.0, &clip, &name, &mapping)
                        .map_err(|why| rt(format!("retarget_humanoid: {why}")))
                })
            },
        );
        m.add_method("duration", |lua, this, name: String| {
            with(lua, |w| {
                let model = w.assets.model(this.0).ok_or_else(|| rt("model was unloaded"))?;
                let c = model
                    .clip(&name)
                    .ok_or_else(|| rt(format!("duration: no animation '{name}' (available: {})", model.clip_names().join(", "))))?;
                Ok(model.clips[c].duration)
            })
        });
        m.add_method("free", |lua, this, ()| with(lua, |w| animation::free_model(w, this.0).map_err(|e| rt(format!("model:free: {e}")))));
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| Ok(format!("Model(\"{}\")", w.assets.model(this.0).map(|m| m.name.as_str()).unwrap_or("?"))))
        });
    }
}

pub(crate) fn is_model_path(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.ends_with(".glb") || l.ends_with(".gltf") || l.ends_with(".fbx") || l.ends_with(".blend")
}

/// A `Model` userdata or a `"file.glb"` path.
pub(crate) fn to_model(w: &mut World, v: &Value, what: &str) -> LuaResult<Option<ModelId>> {
    match v {
        Value::UserData(ud) => Ok(ud.borrow::<LuaModel>().ok().map(|m| m.0)),
        Value::String(s) => {
            let s = s.to_string_lossy();
            if is_model_path(&s) { crate::pinned_model(w, &s).map(Some).map_err(|e| rt(format!("{what}: {e}"))) } else { Ok(None) }
        }
        _ => Ok(None),
    }
}

/// `spawn(model, [material], [props])`.
pub(crate) fn spawn_model(lua: &Lua, model: ModelId, second: Value, third: Option<Table>) -> LuaResult<Obj> {
    let (material, props) = crate::api::spawn_args(second, third)?;
    // `node` is read here, the rest are object properties. The caller's table stays as it was (it is often reused for
    // several spawns), so the properties go on in a copy without `node`.
    let (only, props): (Option<String>, Option<Table>) = match props {
        Some(t) => {
            let n: Option<String> = t.get("node")?;
            if n.is_some() {
                let copy = lua.create_table()?;
                for pair in t.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    if !matches!(&k, Value::String(s) if s.as_bytes().as_ref() == b"node") {
                        copy.raw_set(k, v)?;
                    }
                }
                (n, Some(copy))
            } else {
                (None, Some(t))
            }
        }
        None => (None, None),
    };
    with(lua, |w| {
        let id = animation::spawn_model_node(w, model, material, only.as_deref()).ok_or_else(|| {
            rt(match &only {
                Some(n) => format!("spawn: the model has no node \"{n}\" (see model.nodes)"),
                None => "spawn: model was unloaded".to_string(),
            })
        })?;
        if let Err(e) = crate::types::apply_props(w, id, props) {
            w.destroy_object(id);
            return Err(e);
        }
        Ok(Obj(id))
    })
}

fn find_in(w: &World, id: ObjectId, name: &str) -> Option<ObjectId> {
    let mut pending = vec![id];
    while let Some(node) = pending.pop() {
        let Some(object) = w.scene.get(node) else { continue };
        let children = object.child_ids();
        if let Some(&child) = children.iter().find(|&&c| w.scene.get(c).is_some_and(|o| o.name == name)) {
            return Some(child);
        }
        // Check immediate children before descendants, in the same order as the scene tree.
        pending.extend(children.iter().rev().copied());
    }
    None
}

fn paint(w: &mut World, id: ObjectId, m: Material) {
    let mut pending = vec![id];
    while let Some(node) = pending.pop() {
        let Some(object) = w.scene.get_mut(node) else { continue };
        if object.mesh.is_some() {
            object.material = m;
        }
        pending.extend(object.child_ids().iter().copied());
    }
}

pub(crate) fn anim_params(opts: Option<Table>) -> LuaResult<AnimParams> {
    let mut p = AnimParams::default();
    let Some(t) = opts else { return Ok(p) };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("play option '{k}'");
        match k.as_str() {
            "loop" => p.looping = to_bool(&v, &w)?,
            "speed" => p.speed = to_num(&v, &w)?,
            "fade" => p.fade = to_num(&v, &w)?,
            "restart" => p.restart = to_bool(&v, &w)?,
            "inertial" => p.inertial = to_bool(&v, &w)?,
            _ => return Err(rt(format!("play: unknown option '{k}' (allowed: loop, speed, fade, restart, inertial)"))),
        }
    }
    Ok(p)
}

fn unknown_key(what: &str, key: &str, allowed: &str) -> mlua::Error {
    rt(format!("{what}: unknown key '{key}' (allowed: {allowed})"))
}

/// `{ clip = "walk", speed = 1, loop = true }` or `{ blend = { param = "speed", { 0, "idle" }, { 2, "walk" } } }`, or a clip name.
/// A sample of a blend may name another of the `states` instead of a clip.
fn anim_state(w: &mut World, root: ObjectId, name: &str, v: &Value, states: &[(String, Value)], depth: usize) -> LuaResult<State> {
    let what = format!("animate: state '{name}'");
    if depth > 8 {
        return Err(rt(format!("{what}: blends inside blends go more than 8 deep, or in a circle")));
    }
    let sample = |w: &mut World, p: &Table, place: i64, at: &str| -> LuaResult<Motion> {
        if let Some(inner) = p.get::<Option<String>>("state")? {
            let (_, v) = states.iter().find(|s| s.0 == inner).ok_or_else(|| rt(format!("{at}: no state '{inner}'")))?;
            return match anim_state(w, root, &inner, v, states, depth + 1)?.motion {
                Motion::Group { .. } => Err(rt(format!("{at}: '{inner}' plays nothing itself"))),
                motion => Ok(motion),
            };
        }
        let clip = to_str(&p.get::<Value>(place)?, at)?;
        Ok(Motion::Clip(animation::clip_index(w, root, &clip).map_err(|e| rt(format!("{at}: {e}")))?))
    };
    let mut s =
        State { name: name.into(), motion: Motion::Group { start: usize::MAX, remember: false }, speed: 1.0, looping: true, parent: None };
    let place = |v: &Value, at: &str| -> LuaResult<usize> {
        let n = to_str(v, at)?;
        states.iter().position(|s| s.0 == n).ok_or_else(|| rt(format!("{at}: no state '{n}'")))
    };
    let Value::Table(t) = v else {
        let clip = to_str(v, &what)?;
        s.motion = Motion::Clip(animation::clip_index(w, root, &clip).map_err(|e| rt(format!("{what}: {e}")))?);
        return Ok(s);
    };
    let mut has_motion = false;
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("{what}: {k}");
        match k.as_str() {
            "clip" => {
                let clip = to_str(&v, &at)?;
                s.motion = Motion::Clip(animation::clip_index(w, root, &clip).map_err(|e| rt(format!("{what}: {e}")))?);
                has_motion = true;
            }
            "blend" => {
                let Value::Table(b) = &v else { return Err(rt(format!("{at}: expected {{ param = \"...\", {{ 0, \"clip\" }}, ... }}"))) };
                let param = to_str(&b.get::<Value>("param")?, &format!("{at}: param"))?;
                let mut points = Vec::new();
                for p in b.clone().sequence_values::<Table>() {
                    let p = p?;
                    points.push((to_num(&p.get::<Value>(1)?, &at)?, 0.0, sample(w, &p, 2, &at)?));
                }
                points.sort_by(|a, b| a.0.total_cmp(&b.0));
                s.motion = blend_motion(param, None, points);
                has_motion = true;
            }
            "blend2d" => {
                let Value::Table(b) = &v else { return Err(rt(format!("{at}: expected a blend space table"))) };
                let x = to_str(&b.get::<Value>("x")?, &format!("{at}: x"))?;
                let y = to_str(&b.get::<Value>("y")?, &format!("{at}: y"))?;
                if x == y {
                    return Err(rt(format!("{at}: x and y must name different parameters")));
                }
                let mut points = Vec::new();
                for p in b.clone().sequence_values::<Table>() {
                    let p = p?;
                    let px = to_num(&p.get::<Value>(1)?, &at)?;
                    let py = to_num(&p.get::<Value>(2)?, &at)?;
                    if !px.is_finite() || !py.is_finite() {
                        return Err(rt(format!("{at}: sample coordinates must be finite")));
                    }
                    if points.iter().any(|(a, b, _)| *a == px && *b == py) {
                        return Err(rt(format!("{at}: duplicate sample coordinates")));
                    }
                    points.push((px, py, sample(w, &p, 3, &at)?));
                }
                if points.is_empty() {
                    return Err(rt(format!("{at}: at least one sample is required")));
                }
                s.motion = blend_motion(x, Some(y), points);
                has_motion = true;
            }
            "speed" => s.speed = to_num(&v, &at)?,
            "loop" => s.looping = to_bool(&v, &at)?,
            "parent" => s.parent = Some(place(&v, &at)?),
            "start" => {
                if let Motion::Group { start, .. } = &mut s.motion {
                    *start = place(&v, &at)?;
                }
            }
            "remember" => {
                if let Motion::Group { remember, .. } = &mut s.motion {
                    *remember = to_bool(&v, &at)?;
                }
            }
            _ => return Err(unknown_key(&what, &k, "clip, blend, blend2d, speed, loop, parent, start, remember")),
        }
    }
    if has_motion {
        return Ok(s);
    }
    // A state others name as their parent is a group.
    let in_it = |v: &Value| matches!(v, Value::Table(t) if t.get::<Option<String>>("parent").ok().flatten().as_deref() == Some(name));
    let first = states.iter().position(|(_, v)| in_it(v)).ok_or_else(|| rt(format!("{what}: needs a clip or a blend")))?;
    if let Motion::Group { start, .. } = &mut s.motion {
        if *start == usize::MAX {
            *start = first;
        } else if !in_it(&states[*start].1) {
            return Err(rt(format!("{what}: start: '{}' is not a state of this group", states[*start].0)));
        }
    }
    Ok(s)
}

/// A blend of clips, or of clips and other blends.
fn blend_motion(x: String, y: Option<String>, points: Vec<(f32, f32, Motion)>) -> Motion {
    let clips: Option<Vec<(f32, f32, usize)>> =
        points.iter().map(|(x, y, m)| if let Motion::Clip(c) = m { Some((*x, *y, *c)) } else { None }).collect();
    match (clips, y) {
        (Some(points), None) => Motion::Blend { param: x, points: points.into_iter().map(|p| (p.0, p.2)).collect() },
        (Some(points), Some(y)) => Motion::Blend2D { x, y, points },
        (None, y) => Motion::Tree { x, y, points },
    }
}

fn anim_transition(t: &Table, names: &[String]) -> LuaResult<Transition> {
    let mut out = Transition { from: None, to: usize::MAX, when: Vec::new(), after: None, fade: 0.2, inertial: false };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("animate: transition {k}");
        let state = |v: &Value| -> LuaResult<usize> {
            let n = to_str(v, &at)?;
            names.iter().position(|s| *s == n).ok_or_else(|| rt(format!("{at}: no state '{n}' (states: {})", names.join(", "))))
        };
        match k.as_str() {
            "from" => out.from = Some(state(&v)?),
            "to" => out.to = state(&v)?,
            "when" => {
                let list = match &v {
                    Value::Table(l) => l.clone().sequence_values::<Value>().collect::<LuaResult<Vec<_>>>()?,
                    v => vec![v.clone()],
                };
                for c in list {
                    out.when.push(Condition::parse(&to_str(&c, &at)?).map_err(|e| rt(format!("animate: {e}")))?);
                }
            }
            "after" => out.after = Some(non_negative(to_num(&v, &at)?, &at)?),
            "fade" => out.fade = non_negative(to_num(&v, &at)?, &at)?,
            "inertial" => out.inertial = to_bool(&v, &at)?,
            _ => return Err(unknown_key("animate: transition", &k, "from, to, when, after, fade, inertial")),
        }
    }
    if out.to == usize::MAX {
        return Err(rt("animate: a transition needs 'to'"));
    }
    if out.when.is_empty() && out.after.is_none() {
        return Err(rt("animate: a transition needs 'when' (a condition) or 'after' (a share of the clip, 1 = its end)"));
    }
    Ok(out)
}

fn animate(w: &mut World, root: ObjectId, spec: &Table) -> LuaResult<()> {
    let states: Table = spec.get("states").map_err(|_| rt("animate: expected states = { name = { clip = ... } }"))?;
    let mut list = Vec::new();
    for pair in states.pairs::<String, Value>() {
        let (name, v) = pair?;
        list.push((name, v));
    }
    list.sort_by(|a, b| a.0.cmp(&b.0));
    let names: Vec<String> = list.iter().map(|s| s.0.clone()).collect();
    let built = list.iter().map(|(n, v)| anim_state(w, root, n, v, &list, 0)).collect::<LuaResult<Vec<_>>>()?;
    for state in &built {
        let mut up = Some(state);
        for _ in 0..built.len() {
            up = up.and_then(|s| s.parent).map(|p| &built[p]);
        }
        if up.is_some() {
            return Err(rt(format!("animate: state '{}': the groups are inside each other in a circle", state.name)));
        }
        if state.parent.is_some_and(|p| !matches!(built[p].motion, Motion::Group { .. })) {
            return Err(rt(format!("animate: state '{}': its parent plays something itself, so it cannot be a group", state.name)));
        }
    }
    let (mut transitions, mut triggers, mut initial) = (Vec::new(), Vec::new(), None);
    for pair in spec.pairs::<String, Value>() {
        let (k, v) = pair?;
        match (k.as_str(), &v) {
            ("states", _) => {}
            ("transitions", Value::Table(t)) => {
                for t in t.clone().sequence_values::<Table>() {
                    transitions.push(anim_transition(&t?, &names)?);
                }
            }
            ("triggers", Value::Table(t)) => triggers = t.clone().sequence_values::<String>().collect::<LuaResult<Vec<_>>>()?,
            ("initial", v) => initial = Some(to_str(v, "animate: initial")?),
            _ => return Err(unknown_key("animate", &k, "states, transitions, triggers, initial")),
        }
    }
    let initial = initial.ok_or_else(|| rt("animate: needs initial = \"state\""))?;
    let at = names
        .iter()
        .position(|n| *n == initial)
        .ok_or_else(|| rt(format!("animate: initial: no state '{initial}' (states: {})", names.join(", "))))?;
    animation::set_machine(w, root, built, transitions, triggers, at).map_err(|e| rt(format!("animate: {e}")))
}

/// A list of settings with the fields of a scene file. `nil` = none.
pub(crate) fn bone_rules<T: spark_reflect::Reflect + Default>(list: Option<Value>, what: &str) -> LuaResult<Vec<T>> {
    let Some(Value::Table(list)) = list else { return Ok(Vec::new()) };
    let one = |(i, v): (usize, LuaResult<Value>)| {
        let at = format!("{what}[{}]", i + 1);
        let value = crate::object_scripts::lua_to_prop(&v?, &at, 0)?;
        T::from_value(&value).map_err(|e| rt(format!("{at}: {e}")))
    };
    list.sequence_values::<Value>().enumerate().map(one).collect()
}

/// `{ upper, lower, tip, target, pole, weight }` or `{ bone, target, axis, limit, weight }`.
fn ik_spec(w: &mut World, root: ObjectId, t: &Table) -> LuaResult<Ik> {
    let (mut target, mut pole, mut weight, mut axis, mut limit) = (None, None, 1.0, Vec3::NEG_Z, std::f32::consts::PI);
    let (mut line, mut offset, mut twist) = (None, 0.0, 0.0);
    let mut bones = std::collections::BTreeMap::new();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("ik: {k}");
        match k.as_str() {
            "upper" | "lower" | "tip" | "bone" | "root" => {
                let name = to_str(&v, &at)?;
                bones.insert(k, animation::bone(w, root, &name).map_err(|e| rt(format!("{at}: {e}")))?);
            }
            "target" => target = Some(to_point(w, &v, &at)?),
            "pole" => pole = Some(to_point(w, &v, &at)?),
            "weight" => weight = to_num(&v, &at)?,
            "axis" => axis = to_vec3(&v, &at)?,
            "limit" => limit = radians(to_num(&v, &at)?, std::f32::consts::PI, &at)?,
            "spline" => {
                let points = crate::spline::line_of(&v).ok_or_else(|| rt("ik: spline: expected a Spline"))?;
                if points.is_empty() {
                    return Err(rt("ik: spline: needs at least 2 points"));
                }
                line = Some(points);
            }
            "offset" => offset = non_negative(to_num(&v, &at)?, &at)?,
            "twist" => twist = to_num(&v, &at)?,
            _ => {
                let known = "upper, lower, tip, pole (limbs); root, tip, pole (chains); root, tip, spline, offset, twist (along a spline); bone, axis, limit (look at); target, weight";
                return Err(unknown_key("ik", &k, known));
            }
        }
    }
    let get = |k: &str| bones.get(k).copied();
    if let Some(first) = get("root") {
        let (None, None, None, Some(tip)) = (get("bone"), get("upper"), get("lower"), get("tip")) else {
            return Err(rt("ik: a chain is named by its root and its tip"));
        };
        let bones = animation::bone_chain(w, root, first, tip).map_err(|e| rt(format!("ik: {e}")))?;
        return match (target, line) {
            (Some(target), None) => Ok(Ik::Chain { bones, target, pole, weight }),
            (None, Some(line)) => Ok(Ik::Curve { bones, line: line.into(), offset, twist, weight }),
            _ => Err(rt("ik: a chain needs a target or a spline")),
        };
    }
    if line.is_some() {
        return Err(rt("ik: a spline needs the root and the tip of the chain"));
    }
    let target = target.ok_or_else(|| rt("ik: needs a target"))?;
    match (get("bone"), get("upper"), get("lower"), get("tip")) {
        (Some(bone), None, None, None) => Ok(Ik::LookAt { bone, axis, target, limit, weight }),
        (None, Some(upper), Some(lower), Some(end)) => Ok(Ik::TwoBone { upper, lower, end, target, pole, weight }),
        _ => Err(rt("ik: name upper, lower and tip (a limb), root and tip (a chain), or bone (look at)")),
    }
}

fn full_body_spec(w: &mut World, root: ObjectId, table: &Table) -> LuaResult<animation::FullBodyIk> {
    let mut spec = animation::FullBodyIk::default();
    let mut origin = None;
    let bone = |w: &mut World, v: &Value, at: &str| {
        let name = to_str(v, at)?;
        animation::bone(w, root, &name).map_err(|why| rt(format!("{at}: {why}")))
    };
    for entry in table.pairs::<String, Value>() {
        let (key, value) = entry?;
        let at = format!("full_body_ik: {key}");
        match key.as_str() {
            "root" => origin = Some(bone(w, &value, &at)?),
            "max_shift" => spec.max_shift = non_negative(to_num(&value, &at)?, &at)?,
            "limit" => spec.limit = radians(to_num(&value, &at)?, std::f32::consts::PI, &at)?,
            "iterations" => {
                let count = to_num(&value, &at)?;
                if count.fract() != 0.0 {
                    return Err(rt("full_body_ik: iterations must be an integer"));
                }
                spec.iterations = count as usize;
            }
            "targets" => {
                let Value::Table(list) = value else { return Err(rt("full_body_ik: targets must be a list")) };
                for (i, entry) in list.sequence_values::<Table>().enumerate() {
                    if i >= animation::MAX_TARGETS {
                        return Err(rt(format!("full_body_ik: at most {} targets", animation::MAX_TARGETS)));
                    }
                    let (mut tip, mut target, mut weight) = (None, None, 1.0);
                    for pair in entry?.pairs::<String, Value>() {
                        let (key, value) = pair?;
                        let at = format!("full_body_ik: targets[{}].{key}", i + 1);
                        match key.as_str() {
                            "bone" => tip = Some(bone(w, &value, &at)?),
                            "target" => target = Some(to_point(w, &value, &at)?),
                            "weight" => weight = to_num(&value, &at)?,
                            _ => return Err(unknown_key("full_body_ik target", &key, "bone, target, weight")),
                        }
                    }
                    spec.targets.push(animation::BodyTarget {
                        bone: tip.ok_or_else(|| rt("full_body_ik: each target needs a bone"))?,
                        target: target.ok_or_else(|| rt("full_body_ik: each target needs a target point"))?,
                        weight,
                    });
                }
            }
            _ => return Err(unknown_key("full_body_ik", &key, "root, targets, max_shift, limit, iterations")),
        }
    }
    spec.root = origin.ok_or_else(|| rt("full_body_ik: needs a root bone"))?;
    Ok(spec)
}

/// `{ upper, lower, tip }`: the three bones of one foot.
fn foot_chain(w: &mut World, root: ObjectId, t: &Table, what: &str) -> LuaResult<FootChain> {
    let mut bones = std::collections::BTreeMap::new();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("{what}: {k}");
        match k.as_str() {
            "upper" | "lower" | "tip" => {
                let name = to_str(&v, &at)?;
                bones.insert(k, animation::bone(w, root, &name).map_err(|e| rt(format!("{at}: {e}")))?);
            }
            _ => return Err(unknown_key(what, &k, "upper, lower, tip")),
        }
    }
    let get = |k: &str| bones.get(k).copied();
    match (get("upper"), get("lower"), get("tip")) {
        (Some(upper), Some(lower), Some(tip)) => Ok(FootChain { upper, lower, tip }),
        _ => Err(rt(format!("{what}: name upper, lower and tip"))),
    }
}

/// A layer name or a list of layer names.
fn query_layers(v: &Value, what: &str) -> LuaResult<Vec<String>> {
    match v {
        Value::Table(list) => list.clone().sequence_values::<Value>().map(|layer| to_str(&layer?, what)).collect(),
        _ => Ok(vec![to_str(v, what)?]),
    }
}

/// `{ left = { upper, lower, tip }, right = { ... }, pelvis, max_step, foot_height, weight, layers }`.
fn foot_ik_spec(w: &mut World, root: ObjectId, t: &Table) -> LuaResult<FootIk> {
    let mut ik = FootIk::default();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("foot_ik: {k}");
        match k.as_str() {
            "left" | "right" => {
                let Value::Table(chain) = &v else {
                    return Err(rt(format!("{at}: expected {{ upper = \"bone\", lower = \"bone\", tip = \"bone\" }}")));
                };
                let chain = foot_chain(w, root, chain, &at)?;
                if k == "left" {
                    ik.left = Some(chain);
                } else {
                    ik.right = Some(chain);
                }
            }
            "pelvis" => {
                let name = to_str(&v, &at)?;
                ik.pelvis = Some(animation::bone(w, root, &name).map_err(|e| rt(format!("{at}: {e}")))?);
            }
            "max_step" => {
                let n = to_num(&v, &at)?;
                if !(n.is_finite() && n > 0.0) {
                    return Err(rt(format!("{at}: must be a positive number of meters")));
                }
                ik.max_step = n;
            }
            "foot_height" => {
                let n = to_num(&v, &at)?;
                if !(n.is_finite() && n >= 0.0) {
                    return Err(rt(format!("{at}: must be a number of meters >= 0")));
                }
                ik.foot_height = n;
            }
            "weight" => {
                let n = to_num(&v, &at)?;
                if !n.is_finite() {
                    return Err(rt(format!("{at}: must be finite")));
                }
                ik.weight = n;
            }
            "layers" => ik.layers = query_layers(&v, &at)?,
            _ => {
                return Err(unknown_key("foot_ik", &k, "left, right, pelvis, max_step, foot_height, weight, layers"));
            }
        }
    }
    if ik.left.is_none() && ik.right.is_none() {
        return Err(rt("foot_ik: name at least one leg (left or right)"));
    }
    Ok(ik)
}

/// The values one event marker carries: a table of name -> number, string, true/false or vector, as scripts write
/// `{ damage = 10, surface = "gravel", loud = true, at = Vector3.new(1, 0, 2) }`. Every other kind of value is an error
/// that names the marker and the value: a payload is read back by the script on the other side.
fn event_payload(values: &Table, marker: &str) -> LuaResult<Vec<EventArg>> {
    let mut out = Vec::new();
    for entry in values.pairs::<String, Value>() {
        let (name, value) = entry?;
        let what = format!("animation_events: marker '{marker}' payload '{name}'");
        if name.is_empty() {
            return Err(rt(format!("animation_events: marker '{marker}' has a payload value with no name")));
        }
        let arg = match &value {
            Value::Number(_) | Value::Integer(_) => EventArg { name, number: Some(to_num(&value, &what)?), ..EventArg::default() },
            Value::String(_) => EventArg { name, text: Some(to_str(&value, &what)?), ..EventArg::default() },
            Value::Boolean(b) => EventArg { name, flag: Some(*b), ..EventArg::default() },
            Value::Vector(v) => EventArg { name, vector: Some(finite_vec(Vec3::new(v.x(), v.y(), v.z()), &what)?), ..EventArg::default() },
            other => {
                return Err(rt(format!(
                    "{what}: expected a number, a string, true/false or a vector like Vector3.new(1, 0, 2), got {}",
                    other.type_name()
                )));
            }
        };
        out.push(arg);
    }
    if out.len() > spark_core::anim_graph::MAX_PAYLOAD {
        return Err(rt(format!(
            "animation_events: marker '{marker}' carries {} values, more than the {} a marker can carry",
            out.len(),
            spark_core::anim_graph::MAX_PAYLOAD
        )));
    }
    // A Luau table has no order; the values are kept by name so the same marker is the same payload every time.
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `{ clips = {...}, features = {...}, trajectory = {...}, root, sample, search, blend }`.
fn motion_matching_spec(t: &Table) -> LuaResult<MotionMatchingSpec> {
    let mut spec = MotionMatchingSpec::default();
    let names = |v: &Value, what: &str| -> LuaResult<Vec<String>> {
        let Value::Table(list) = v else { return Err(rt(format!("{what}: expected a list of names"))) };
        list.sequence_values::<String>().collect()
    };
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("motion_matching: {key}");
        match key.as_str() {
            "clips" => spec.clips = names(&value, &at)?,
            "features" => spec.features = names(&value, &at)?,
            "trajectory" => {
                let Value::Table(list) = value else { return Err(rt(format!("{at}: expected a list of seconds"))) };
                spec.trajectory = list.sequence_values::<Value>().map(|v| to_num(&v?, &at)).collect::<LuaResult<Vec<_>>>()?;
            }
            "root" => spec.root = Some(to_str(&value, &at)?),
            "sample" => spec.sample = to_num(&value, &at)?,
            "search" => spec.search = to_num(&value, &at)?,
            "blend" => spec.blend = to_num(&value, &at)?,
            _ => return Err(unknown_key("motion_matching", &key, "clips, features, trajectory, root, sample, search, blend")),
        }
    }
    Ok(spec)
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("morph_weights", |lua, this, (node, values): (String, Option<Table>)| {
        must_exist(lua, this.0)?;
        if let Some(values) = values {
            let len = values.raw_len();
            let mut weights = vec![None; len];
            for entry in values.pairs::<Value, Value>() {
                let (key, value) = entry?;
                let Value::Integer(index) = key else { return Err(rt("morph_weights: expected a consecutive list")) };
                let Some(slot) = usize::try_from(index).ok().and_then(|i| i.checked_sub(1)).and_then(|i| weights.get_mut(i)) else {
                    return Err(rt("morph_weights: expected a consecutive list"));
                };
                *slot = Some(to_num(&value, "morph_weights")?);
            }
            let weights =
                weights.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| rt("morph_weights: expected a consecutive list"))?;
            with(lua, |w| animation::set_morph_weights(w, this.0, &node, weights).map_err(|e| rt(format!("morph_weights: {e}"))))?;
        }
        with(lua, |w| animation::morph_weights(w, this.0, &node).map_err(|e| rt(format!("morph_weights: {e}"))))
    });
    m.add_method("lips", |lua, this, (source, opts): (Value, Option<Table>)| {
        must_exist(lua, this.0)?;
        let speech = match &source {
            Value::Nil => {
                return with(lua, |w| {
                    lips::hush(w, this.0);
                    Ok(())
                });
            }
            Value::UserData(ud) if ud.is::<crate::audio::LuaSound>() => {
                let id = ud.borrow::<crate::audio::LuaSound>()?.0;
                match with(lua, |w| Ok(w.audio().path(id).cloned()))? {
                    Some(path) => lips::Speech::Sound(id, path),
                    // Dropped at once: too many sounds, or over already.
                    None if !with(lua, |w| Ok(w.audio().is_playing(id)))? => return Ok(()),
                    None => return Err(rt("lips: this sound has no file; use a file, a player or \"mic\"")),
                }
            }
            Value::String(s) if s.to_str().is_ok_and(|s| s == "mic") => lips::Speech::Microphone,
            Value::Integer(_) | Value::Number(_) => {
                let n = to_num(&source, "lips")?;
                if n < 0.0 || n.fract() != 0.0 {
                    return Err(rt("lips: expected the number of a player"));
                }
                lips::Speech::Live(crate::voice::lips(lua, n as u32)?)
            }
            _ => return Err(rt("lips: expected a Sound, the number of a player, \"mic\" or nil")),
        };
        let mut how = lips::Lips::default();
        let (mut jaw, mut angle, mut axis) = (None, 20.0, Vec3::X);
        for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
            let (key, value) = pair?;
            let at = format!("lips: {key}");
            match key.as_str() {
                "strength" => how.strength = non_negative(to_num(&value, &at)?, &at)?.min(4.0),
                "jaw" => jaw = Some(to_str(&value, &at)?),
                "jaw_angle" => angle = to_num(&value, &at)?,
                "jaw_axis" => axis = to_vec3(&value, &at)?,
                "targets" => {
                    let Value::Table(t) = &value else { return Err(rt(format!("{at}: expected {{ aa = \"name\", ... }}"))) };
                    for pair in t.pairs::<String, String>() {
                        let (shape, name) = pair?;
                        if !lips::SHAPES.contains(&shape.as_str()) {
                            return Err(rt(format!("{at}: no shape '{shape}' ({})", lips::SHAPES.join(", "))));
                        }
                        how.targets.insert(shape, name);
                    }
                }
                _ => return Err(unknown_key("lips", &key, "strength, targets, jaw, jaw_angle, jaw_axis")),
            }
        }
        how.jaw = jaw.map(|bone| (bone.to_string(), angle, axis));
        with(lua, |w| lips::speak(w, this.0, speech, &how).map_err(|e| rt(format!("lips: {e}"))))
    });
    m.add_method("mouth", |lua, this, ()| {
        must_exist(lua, this.0)?;
        let Some(mouth) = with(lua, |w| Ok(w.speakers.mouth(this.0)))? else { return Ok(None) };
        let t = lua.create_table()?;
        for (shape, share) in lips::SHAPES.iter().zip(mouth) {
            t.set(*shape, share)?;
        }
        Ok(Some(t))
    });
    m.add_method("animation_events", |lua, this, (clip, markers): (String, Table)| {
        must_exist(lua, this.0)?;
        let mut result = Vec::new();
        for marker in markers.sequence_values::<Table>() {
            let marker = marker?;
            let mut time = None;
            let mut name = None;
            let mut payload = None;
            for entry in marker.pairs::<String, Value>() {
                let (key, value) = entry?;
                match key.as_str() {
                    "time" => time = Some(non_negative(to_num(&value, "animation event time")?, "animation event time")?),
                    "name" => name = Some(to_str(&value, "animation event name")?),
                    // A table of name -> number / string / true-false / vector: what the marker carries to scripts.
                    "payload" => match value {
                        Value::Table(values) => payload = Some(values),
                        other => return Err(rt(format!("animation event payload: expected a table, got {}", other.type_name()))),
                    },
                    _ => return Err(rt(format!("animation_events: unknown marker field '{key}' (allowed: time, name, payload)"))),
                }
            }
            let name = name.ok_or_else(|| rt("animation_events: marker needs name"))?;
            let payload = match payload {
                Some(values) => event_payload(&values, &name)?,
                None => Vec::new(),
            };
            result.push(animation::ClipMarker { time: time.ok_or_else(|| rt("animation_events: marker needs time"))?, name, payload });
        }
        with(lua, |w| animation::set_clip_markers(w, this.0, &clip, result).map_err(rt))
    });
    m.add_method("play", |lua, this, (name, opts): (String, Option<Table>)| {
        let p = anim_params(opts)?;
        with(lua, |w| animation::play(w, this.0, &name, p).map_err(rt))
    });
    m.add_method("play_layer", |lua, this, (name, clip, opts): (String, String, Option<Table>)| {
        must_exist(lua, this.0)?;
        let mut params = animation::LayerParams::default();
        if let Some(opts) = opts {
            for entry in opts.pairs::<String, Value>() {
                let (key, value) = entry?;
                let what = format!("play_layer option '{key}'");
                match key.as_str() {
                    "speed" => params.speed = to_num(&value, &what)?,
                    "loop" => params.looping = to_bool(&value, &what)?,
                    "weight" => params.weight = to_num(&value, &what)?,
                    "additive" => params.additive = to_bool(&value, &what)?,
                    "fade" => params.fade = to_num(&value, &what)?,
                    "order" => params.order = to_num(&value, &what)?.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
                    "mask" => {
                        let Value::Table(mask) = value else { return Err(rt("play_layer: mask must be a list of node names")) };
                        params.mask = Some(mask.sequence_values::<String>().collect::<LuaResult<_>>()?);
                    }
                    _ => return Err(rt(format!("{what}: unknown option (allowed: speed, loop, weight, additive, mask, fade, order)"))),
                }
            }
        }
        with(lua, |w| animation::play_layer(w, this.0, &name, &clip, params).map_err(|e| rt(format!("play_layer: {e}"))))
    });
    m.add_method("stop_layer", |lua, this, (name, ONum(fade)): (String, ONum)| {
        must_exist(lua, this.0)?;
        with(lua, |w| Ok(animation::stop_layer(w, this.0, &name, fade.unwrap_or(0.0))))
    });
    m.add_method("set_layer_weight", |lua, this, (name, Num(weight), ONum(fade)): (String, Num, ONum)| {
        must_exist(lua, this.0)?;
        with(lua, |w| {
            animation::set_layer_weight(w, this.0, &name, weight, fade.unwrap_or(0.0)).map_err(|e| rt(format!("set_layer_weight: {e}")))
        })
    });
    m.add_method("stop", |lua, this, ONum(fade): ONum| {
        must_exist(lua, this.0)?;
        with(lua, |w| {
            animation::stop(w, this.0, fade.unwrap_or(0.2));
            Ok(())
        })
    });
    m.add_method("is_playing", |lua, this, name: Option<String>| {
        must_exist(lua, this.0)?;
        with(lua, |w| Ok(animation::is_playing(w, this.0, name.as_deref())))
    });
    m.add_method("animation", |lua, this, ()| {
        must_exist(lua, this.0)?;
        with(lua, |w| Ok(animation::current(w, this.0)))
    });
    m.add_method("animation_time", |lua, this, ()| {
        must_exist(lua, this.0)?;
        with(lua, |w| Ok(animation::time(w, this.0)))
    });
    m.add_method("set_animation_speed", |lua, this, Num(s): Num| {
        must_exist(lua, this.0)?;
        with(lua, |w| {
            animation::set_speed(w, this.0, s);
            Ok(())
        })
    });
    m.add_method("animate", |lua, this, spec: Table| with(lua, |w| animate(w, this.0, &spec)));
    m.add_method("set_param", |lua, this, (name, v): (String, Value)| {
        let v = match v {
            Value::Boolean(b) => f32::from(b),
            v => to_num(&v, "set_param")?,
        };
        with(lua, |w| animation::set_param(w, this.0, &name, v).map_err(|e| rt(format!("set_param: {e}"))))
    });
    m.add_method("trigger", |lua, this, name: String| {
        with(lua, |w| animation::set_param(w, this.0, &name, 1.0).map_err(|e| rt(format!("trigger: {e}"))))
    });
    m.add_method("animation_state", |lua, this, ()| {
        with(lua, |w| Ok(w.animator().instance(this.0).and_then(|i| i.machine()).map(|m| m.states[m.current].name.clone())))
    });
    m.add_method("in_animation_state", |lua, this, name: String| {
        with(lua, |w| Ok(w.animator().instance(this.0).and_then(|i| i.machine()).is_some_and(|m| m.is_in(&name))))
    });
    m.add_method("spring_bones", |lua, this, list: Option<Value>| {
        let springs: Vec<animation::SpringBones> = bone_rules(list, "spring_bones")?;
        with(lua, |w| animation::set_springs(w, this.0, &springs).map_err(|e| rt(format!("spring_bones: {e}"))))
    });
    m.add_method("constrain_bones", |lua, this, list: Option<Value>| {
        let rules: Vec<animation::BoneConstraint> = bone_rules(list, "constrain_bones")?;
        with(lua, |w| animation::set_constraints(w, this.0, &rules).map_err(|e| rt(format!("constrain_bones: {e}"))))
    });
    m.add_method("root_motion", |lua, this, (node, apply): (Option<String>, Option<bool>)| {
        with(lua, |w| {
            let node = match node {
                Some(n) => Some(animation::bone(w, this.0, &n).map_err(|e| rt(format!("root_motion: {e}")))?),
                None => None,
            };
            animation::set_root_motion(w, this.0, node, apply.unwrap_or(true)).map_err(|e| rt(format!("root_motion: {e}")))
        })
    });
    m.add_method("motion_warp", |lua, this, (target, ONum(seconds)): (Option<Value>, ONum)| {
        let warp = match target {
            Some(target) => Some((to_vec3(&target, "motion_warp: target")?, seconds.ok_or_else(|| rt("motion_warp: needs seconds"))?)),
            None => None,
        };
        with(lua, |w| animation::set_motion_warp(w, this.0, warp).map_err(|why| rt(format!("motion_warp: {why}"))))
    });
    m.add_method("root_motion_delta", |lua, this, ()| with(lua, |w| Ok(vv(animation::root_motion_delta(w, this.0)))));
    m.add_method("ik", |lua, this, (name, spec): (String, Option<Table>)| {
        with(lua, |w| {
            let ik = match &spec {
                Some(t) => Some(ik_spec(w, this.0, t)?),
                None => None,
            };
            animation::set_ik(w, this.0, &name, ik).map_err(|e| rt(format!("ik: {e}")))
        })
    });
    m.add_method("full_body_ik", |lua, this, spec: Option<Table>| {
        with(lua, |w| {
            let spec = spec.as_ref().map(|t| full_body_spec(w, this.0, t)).transpose()?;
            animation::set_full_body_ik(w, this.0, spec).map_err(|e| rt(format!("full_body_ik: {e}")))
        })
    });
    m.add_method("foot_ik", |lua, this, spec: Option<Table>| {
        with(lua, |w| {
            let ik = match &spec {
                Some(t) => Some(foot_ik_spec(w, this.0, t)?),
                None => None,
            };
            animation::set_foot_ik(w, this.0, ik).map_err(|e| rt(format!("foot_ik: {e}")))
        })
    });
    m.add_method("motion_matching", |lua, this, spec: Option<Table>| {
        with(lua, |w| {
            let spec = match &spec {
                Some(t) => Some(motion_matching_spec(t)?),
                None => None,
            };
            animation::set_motion_matching(w, this.0, spec).map_err(rt)
        })
    });
    m.add_method("motion_target", |lua, this, (velocity, facing): (Value, Option<Value>)| {
        let velocity = to_vec3(&velocity, "motion_target")?;
        let facing = match facing {
            Some(Value::Nil) | None => None,
            Some(value) => Some(to_vec3(&value, "motion_target: facing")?),
        };
        with(lua, |w| animation::set_motion_target(w, this.0, velocity, facing).map_err(rt))
    });
    m.add_method("animations", |lua, this, ()| {
        must_exist(lua, this.0)?;
        with(lua, |w| {
            animation::attach(w, this.0);
            let names = w.animator().instance(this.0).and_then(|i| w.assets.model(i.model)).map(|m| m.clip_names());
            Ok(names.unwrap_or_default())
        })
    });
    m.add_method("find", |lua, this, name: String| {
        must_exist(lua, this.0)?;
        with(lua, |w| Ok(find_in(w, this.0, &name).map(Obj)))
    });
    m.add_method("paint", |lua, this, v: Value| {
        must_exist(lua, this.0)?;
        let mat = to_material(&v, "paint")?;
        with(lua, |w| {
            paint(w, this.0, mat);
            Ok(())
        })
    });
    m.add_method("move", |lua, this, (delta, opts): (Value, Option<Table>)| {
        let d = to_vec3(&delta, "move")?;
        let mut config = spark_core::physics::CharacterConfig::default();
        for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
            let (key, value) = pair?;
            let what = format!("move option '{key}'");
            match key.as_str() {
                "up" => {
                    config.up = to_vec3(&value, &what)?;
                    if config.up.length_squared() < 1e-8 { return Err(rt("move: up must be a nonzero vector")); }
                    config.up = config.up.normalize();
                }
                "step_height" => config.step_height = non_negative(to_num(&value, &what)?, &what)?,
                "step_width" => config.step_width = positive(to_num(&value, &what)?, &what)?,
                "snap" => config.snap = non_negative(to_num(&value, &what)?, &what)?,
                "max_slope" | "slide_slope" => {
                    let angle = non_negative(to_num(&value, &what)?, &what)?;
                    if angle > std::f32::consts::FRAC_PI_2 { return Err(rt(format!("{what}: expected radians between 0 and pi/2"))); }
                    if key == "max_slope" { config.max_slope = angle; } else { config.slide_slope = angle; }
                }
                "include_dynamic" => config.include_dynamic = to_bool(&value, &what)?,
                "slide" => config.slide = to_bool(&value, &what)?,
                _ => return Err(rt(format!("{what}: unknown option (allowed: up, step_height, step_width, snap, max_slope, slide_slope, include_dynamic, slide)"))),
            }
        }
        with(lua, |w| {
            let o = w.scene.get(this.0).ok_or_else(dead)?;
            let Some(body) = o.body.as_ref() else {
                return Err(rt(
                    "move: the object needs a body, e.g. obj:add_body({ type = \"kinematic\", shape = \"capsule\", radius = 0.3, height = 1.8 })",
                ));
            };
            if body.kind != spark_core::BodyKind::Kinematic {
                return Err(rt("move: character controller requires a kinematic body"));
            }
            let compound = !body.colliders.is_empty();
            if !w.physics().has_backend() { return Err(rt("move: no physics backend is available")); }
            spark_core::physics::sync(w).map_err(|e| rt(format!("move: {e}")))?;
            let (rot, pos) = if compound {
                (w.scene.rigid_rotation(this.0), w.scene.world_position(this.0))
            } else {
                let (_, rot, pos) = w.scene.world_parts(this.0);
                (rot, pos)
            };
            let dt = w.time.dt;
            let m = w.physics().move_character_configured(this.0, pos, rot, d, dt, &config)
                .ok_or_else(|| rt("move: the physics backend could not create the character controller"))?;
            let (t, grounded) = (m.translation, m.grounded);
            w.scene.translate_world(this.0, t);
            Ok((vv(t), grounded))
        })
    });
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let model = lua.create_table()?;
    model.set("load", lua.create_function(|lua, path: String| with(lua, |w| crate::pinned_model(w, &path).map(LuaModel).map_err(rt)))?)?;
    g.set("Model", model)?;
    Ok(())
}

//! 2D skeletons: `Skeleton2d.load(path)`, `obj:attach_skeleton2d`, `obj:play_skeleton2d`, `obj.bones` and
//! `draw.bones` (see `spark_core::skeleton2d`).

use std::collections::BTreeMap;

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};
use spark_core::skeleton2d::{self, Animation2d, Bone2d, Key2d, Skeleton2d, Track2d};
use spark_core::{Color, ObjectId, Vec2};

use crate::convert::*;
use crate::types::Obj;

/// Handle of a loaded skeleton.
#[derive(Clone, Copy)]
pub(crate) struct LuaSkeleton(usize);

impl UserData for LuaSkeleton {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Skeleton2d(#{})", this.0)));
    }
}

fn number(value: &serde_json::Value, key: &str, at: &str, default: f32) -> LuaResult<f32> {
    match value.get(key) {
        None => Ok(default),
        Some(v) => {
            v.as_f64().map(|n| n as f32).filter(|n| n.is_finite()).ok_or_else(|| rt(format!("{at}: '{key}' must be a finite number")))
        }
    }
}

fn parse(json: &str) -> LuaResult<Skeleton2d> {
    let root: serde_json::Value = serde_json::from_str(json).map_err(|e| rt(format!("Skeleton2d.load: invalid JSON: {e}")))?;
    let bones = root.get("bones").and_then(serde_json::Value::as_array).ok_or_else(|| rt("Skeleton2d.load: 'bones' must be a list"))?;
    let mut parsed = Vec::with_capacity(bones.len());
    for (i, bone) in bones.iter().enumerate() {
        let at = format!("Skeleton2d.load: bone {i}");
        let name = bone.get("name").and_then(serde_json::Value::as_str).ok_or_else(|| rt(format!("{at}: 'name' is missing")))?;
        let parent = match bone.get("parent") {
            None => None,
            Some(v) => {
                let parent = v.as_str().ok_or_else(|| rt(format!("{at}: 'parent' must be a bone name")))?;
                Some(
                    parsed
                        .iter()
                        .position(|b: &Bone2d| b.name == parent)
                        .ok_or_else(|| rt(format!("{at}: parent '{parent}' must be defined before it")))?,
                )
            }
        };
        parsed.push(Bone2d {
            name: name.to_string(),
            parent,
            offset: Vec2::new(number(bone, "x", &at, 0.0)?, number(bone, "y", &at, 0.0)?),
            rotation: number(bone, "rotation", &at, 0.0)?,
            length: number(bone, "length", &at, 0.0)?.max(0.0),
        });
    }
    let mut animations = BTreeMap::new();
    if let Some(list) = root.get("animations").filter(|v| !v.is_null()) {
        let list = list.as_object().ok_or_else(|| rt("Skeleton2d.load: 'animations' must be an object"))?;
        for (name, value) in list {
            let at = format!("Skeleton2d.load: animation '{name}'");
            let duration = number(value, "duration", &at, 1.0)?;
            if duration <= 0.0 {
                return Err(rt(format!("{at}: 'duration' must be > 0")));
            }
            let looped = value.get("looped").and_then(serde_json::Value::as_bool).unwrap_or(true);
            let tracks =
                value.get("tracks").and_then(serde_json::Value::as_array).ok_or_else(|| rt(format!("{at}: 'tracks' must be a list")))?;
            let mut parsed_tracks = Vec::with_capacity(tracks.len());
            for (i, track) in tracks.iter().enumerate() {
                let tat = format!("{at}: track {i}");
                let bone = track.get("bone").and_then(serde_json::Value::as_str).ok_or_else(|| rt(format!("{tat}: 'bone' is missing")))?;
                let index =
                    parsed.iter().position(|b| b.name == bone).ok_or_else(|| rt(format!("{tat}: no bone '{bone}' in this skeleton")))?;
                let keys =
                    track.get("keys").and_then(serde_json::Value::as_array).ok_or_else(|| rt(format!("{tat}: 'keys' must be a list")))?;
                if keys.is_empty() {
                    return Err(rt(format!("{tat}: needs at least one key")));
                }
                let mut parsed_keys = Vec::with_capacity(keys.len());
                for (k, key) in keys.iter().enumerate() {
                    let kat = format!("{tat}: key {k}");
                    let time = key
                        .get("time")
                        .and_then(serde_json::Value::as_f64)
                        .map(|n| n as f32)
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or_else(|| rt(format!("{kat}: 'time' must be a number >= 0")))?;
                    let offset = match (key.get("x"), key.get("y")) {
                        (None, None) => None,
                        _ => Some(Vec2::new(number(key, "x", &kat, 0.0)?, number(key, "y", &kat, 0.0)?)),
                    };
                    let rotation = match key.get("rotation") {
                        None => None,
                        Some(_) => Some(number(key, "rotation", &kat, 0.0)?),
                    };
                    parsed_keys.push(Key2d { time, offset, rotation });
                }
                parsed_keys.sort_by(|a, b| a.time.total_cmp(&b.time));
                parsed_tracks.push(Track2d { bone: index, keys: parsed_keys });
            }
            animations.insert(name.clone(), Animation2d { duration, looped, tracks: parsed_tracks });
        }
    }
    Skeleton2d::from_parts(parsed, animations).map_err(rt)
}

fn load(lua: &Lua, path: String) -> LuaResult<LuaSkeleton> {
    with(lua, |w| {
        let err = |e: String| rt(format!("Skeleton2d.load(\"{path}\"): {e}"));
        let path = crate::resolve_id(w, &path).map_err(err)?;
        let full = w.assets.resolve(&path).map_err(err)?;
        let text = crate::untimed(|| spark_core::vfs::read_string(&full)).map_err(err)?;
        let skeleton = parse(&text)?;
        Ok(LuaSkeleton(w.skeletons2d.add(skeleton)))
    })
}

fn bone_table(lua: &Lua, pose: &skeleton2d::BonePose2d) -> LuaResult<Table> {
    let t = lua.create_table()?;
    let tip = pose.tip();
    t.set("x", pose.position.x)?;
    t.set("y", pose.position.y)?;
    t.set("rotation", pose.rotation)?;
    t.set("length", pose.length)?;
    t.set("tip_x", tip.x)?;
    t.set("tip_y", tip.y)?;
    Ok(t)
}

pub(crate) fn bones_of(lua: &Lua, id: ObjectId) -> LuaResult<Table> {
    let table = lua.create_table()?;
    with(lua, |w| {
        if !w.scene.contains(id) {
            return Err(dead());
        }
        if let Some(runtime) = w.skeletons2d.runtime(id) {
            for pose in &runtime.pose {
                table.set(pose.name.as_str(), bone_table(lua, pose)?)?;
            }
        }
        Ok(())
    })?;
    Ok(table)
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("attach_skeleton2d", |lua, this, skeleton: Value| {
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            let Value::UserData(ud) = skeleton else {
                return Err(rt("attach_skeleton2d: expected a skeleton from Skeleton2d.load(...)"));
            };
            let handle = ud.borrow::<LuaSkeleton>().map_err(|_| rt("attach_skeleton2d: expected a skeleton from Skeleton2d.load(...)"))?.0;
            w.skeletons2d.attach(this.0, handle).map_err(rt)
        })
    });
    m.add_method("play_skeleton2d", |lua, this, name: Option<String>| {
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            w.skeletons2d.play(this.0, name.as_deref()).map_err(|e| rt(format!("play_skeleton2d: {e}")))
        })
    });
    m.add_method("stop_skeleton2d", |lua, this, ()| {
        with(lua, |w| w.skeletons2d.play(this.0, None).map_err(|e| rt(format!("stop_skeleton2d: {e}"))))
    });
    m.add_method("detach_skeleton2d", |lua, this, ()| with(lua, |w| Ok(w.skeletons2d.detach(this.0))));
    m.add_method("bone", |lua, this, name: String| {
        let pose = with(lua, |w| Ok(w.skeletons2d.runtime(this.0).and_then(|r| r.pose.iter().find(|b| b.name == name).cloned())))?;
        match pose {
            Some(pose) => Ok(Some(bone_table(lua, &pose)?)),
            None => Ok(None),
        }
    });
}

/// Bone line width and joint size used when `draw.bones` has no options: a 2 px line with 3 px joints reads on
/// both a dark dungeon and a bright floor.
const DEFAULT_BONE_WIDTH: f32 = 2.0;
const JOINT_RADIUS_SCALE: f32 = 1.5;
const MIN_JOINT_RADIUS: f32 = 2.0;
/// Default `draw.bones` color: warm bone white at 90% so the floor shows through.
const DEFAULT_BONE_COLOR: Color = Color::rgba(0.95, 0.95, 0.6, 0.9);

fn draw_bones(lua: &Lua, (obj, opts): (Value, Option<Table>)) -> LuaResult<()> {
    let what = "draw.bones";
    let target = crate::types::to_parent(&obj, what)?.ok_or_else(|| rt(format!("{what}: expected an object")))?;
    let mut color = DEFAULT_BONE_COLOR;
    let mut width = DEFAULT_BONE_WIDTH;
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (k, v) = pair?;
        let at = format!("{what}: {k}");
        match k.as_str() {
            "color" => color = to_color(&v, &at)?,
            "width" => width = positive(to_num(&v, &at)?, &at)?,
            _ => return Err(rt(format!("{what}: unknown option '{k}' (allowed: color, width)"))),
        }
    }
    with(lua, |w| {
        let Some(runtime) = w.skeletons2d.runtime(target) else { return Ok(()) };
        for bone in &runtime.pose {
            if bone.length > 0.0 {
                w.canvas.line(bone.position, bone.tip(), width, color);
            }
            w.canvas.circle(bone.position, (width * JOINT_RADIUS_SCALE).max(MIN_JOINT_RADIUS), color);
        }
        Ok(())
    })
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let s = lua.create_table()?;
    s.set("load", lua.create_function(load)?)?;
    g.set("Skeleton2d", s)?;
    let draw: Table = g.get("draw")?;
    draw.set("bones", lua.create_function(draw_bones)?)?;
    Ok(())
}

//! `camera.rig({...})`: authorable camera rigs (see `spark_core::camera_rig`).
//!
//! Every option table is validated here: an unknown key is an error that lists the valid ones, and every number goes
//! through `convert::to_num`, so NaN and infinity never reach the rig.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};
use spark_core::camera_rig::{
    CameraRig, CameraRigMode, DEFAULT_FOLLOW_DAMPING, DEFAULT_ORBIT_DISTANCE, DEFAULT_ORBIT_MAX_DISTANCE, DEFAULT_ORBIT_MAX_PITCH_DEG,
    DEFAULT_ORBIT_MIN_DISTANCE, DEFAULT_ORBIT_MIN_PITCH_DEG, DEFAULT_ORBIT_PITCH_DEG,
};
use spark_core::{ObjectId, Vec3, World};

use crate::convert::*;
use crate::types::Obj;

/// Every key `camera.rig` and `rig:set` accept.
const KEYS: &str = "mode, target, offset, damping, look_damping, look_ahead, distance, yaw, pitch, min_pitch, max_pitch, \
                    min_distance, max_distance, collision, collision_radius, transition, shake_amplitude, shake_rotation, \
                    shake_decay, shake_frequency, seed";

/// The options of one call, before they are merged into a rig.
#[derive(Default)]
struct Spec {
    mode: Option<String>,
    target: Option<ObjectId>,
    offset: Option<Vec3>,
    damping: Option<f32>,
    look_damping: Option<f32>,
    look_ahead: Option<f32>,
    distance: Option<f32>,
    yaw_deg: Option<f32>,
    pitch_deg: Option<f32>,
    min_pitch_deg: Option<f32>,
    max_pitch_deg: Option<f32>,
    min_distance: Option<f32>,
    max_distance: Option<f32>,
    collision: Option<bool>,
    collision_radius: Option<f32>,
    transition: Option<f32>,
    shake_amplitude: Option<f32>,
    shake_rotation: Option<f32>,
    shake_decay: Option<f32>,
    shake_frequency: Option<f32>,
    seed: Option<u64>,
}

impl Spec {
    /// Which follow/orbit keys the table set (to reject a key that belongs to the other mode).
    fn follow_keys(&self) -> bool {
        !self.follow_key_names().is_empty()
    }

    /// The follow-only keys the table set, by name, for an error that names exactly what was passed.
    fn follow_key_names(&self) -> Vec<&'static str> {
        [
            ("offset", self.offset.is_some()),
            ("damping", self.damping.is_some()),
            ("look_damping", self.look_damping.is_some()),
            ("look_ahead", self.look_ahead.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, set)| set.then_some(name))
        .collect()
    }

    fn orbit_keys(&self) -> bool {
        self.distance.is_some()
            || self.yaw_deg.is_some()
            || self.pitch_deg.is_some()
            || self.min_pitch_deg.is_some()
            || self.max_pitch_deg.is_some()
            || self.min_distance.is_some()
            || self.max_distance.is_some()
    }
}

fn object(v: &Value, what: &str) -> LuaResult<ObjectId> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        return Ok(o.0);
    }
    Err(rt(format!("{what}: expected an object (spawn or find it first), got {}", v.type_name())))
}

fn mode_name(rig: &CameraRig) -> &'static str {
    match rig.mode {
        CameraRigMode::Follow { .. } => "follow",
        CameraRigMode::Orbit { .. } => "orbit",
    }
}

fn parse(t: &Table, what: &str) -> LuaResult<Spec> {
    let mut spec = Spec::default();
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "mode" => {
                let mode = to_str(&value, &at)?;
                if mode != "follow" && mode != "orbit" {
                    return Err(rt(format!("{at}: unknown mode '{mode}' (use \"follow\" or \"orbit\")")));
                }
                spec.mode = Some(mode);
            }
            "target" => spec.target = Some(object(&value, &at)?),
            "offset" => spec.offset = Some(to_vec3(&value, &at)?),
            "damping" => spec.damping = Some(non_negative(to_num(&value, &at)?, &at)?),
            "look_damping" => spec.look_damping = Some(non_negative(to_num(&value, &at)?, &at)?),
            "look_ahead" => spec.look_ahead = Some(non_negative(to_num(&value, &at)?, &at)?),
            "distance" => spec.distance = Some(positive(to_num(&value, &at)?, &at)?),
            "yaw" => spec.yaw_deg = Some(to_num(&value, &at)?),
            "pitch" => spec.pitch_deg = Some(to_num(&value, &at)?),
            "min_pitch" => spec.min_pitch_deg = Some(to_num(&value, &at)?),
            "max_pitch" => spec.max_pitch_deg = Some(to_num(&value, &at)?),
            "min_distance" => spec.min_distance = Some(positive(to_num(&value, &at)?, &at)?),
            "max_distance" => spec.max_distance = Some(positive(to_num(&value, &at)?, &at)?),
            "collision" => spec.collision = Some(to_bool(&value, &at)?),
            "collision_radius" => spec.collision_radius = Some(non_negative(to_num(&value, &at)?, &at)?),
            "transition" => spec.transition = Some(non_negative(to_num(&value, &at)?, &at)?),
            "shake_amplitude" => spec.shake_amplitude = Some(non_negative(to_num(&value, &at)?, &at)?),
            "shake_rotation" => spec.shake_rotation = Some(non_negative(to_num(&value, &at)?, &at)?),
            "shake_decay" => spec.shake_decay = Some(non_negative(to_num(&value, &at)?, &at)?),
            "shake_frequency" => spec.shake_frequency = Some(positive(to_num(&value, &at)?, &at)?),
            "seed" => {
                // Read as f64: an f32 cannot hold every u32, and two different seeds must not collapse into one.
                let seed = to_num64(&value, &at)?;
                if !(0.0..=f64::from(u32::MAX)).contains(&seed) || seed.fract() != 0.0 {
                    return Err(rt(format!("{at}: expected a whole number from 0 to {}", u32::MAX)));
                }
                spec.seed = Some(seed as u64);
            }
            _ => return Err(rt(format!("{what}: unknown key '{key}' (allowed: {KEYS})"))),
        }
    }
    Ok(spec)
}

/// Builds the rig `spec` describes on top of `base` (the rig being changed), or from scratch when `None`.
fn build(w: &World, base: Option<CameraRig>, spec: &Spec, what: &str) -> LuaResult<CameraRig> {
    let previous = base.as_ref().map(|rig| rig.mode);
    let mode = spec.mode.clone().unwrap_or_else(|| match previous {
        Some(CameraRigMode::Follow { .. }) => "follow".to_string(),
        Some(CameraRigMode::Orbit { .. }) => "orbit".to_string(),
        None => "follow".to_string(),
    });
    if mode == "follow" && spec.orbit_keys() {
        return Err(rt(format!(
            "{what}: distance, yaw, pitch, min/max_pitch and min/max_distance are orbit options; set mode = \"orbit\""
        )));
    }
    if mode == "orbit" && spec.follow_keys() {
        let keys = spec.follow_key_names().join(", ");
        return Err(rt(format!(
            "{what}: {keys} only apply to mode = \"follow\"; an orbit rig has no damping and turns with its target every              frame (orbit options: distance, yaw, pitch, min_pitch, max_pitch, min_distance, max_distance, collision)"
        )));
    }
    let target = spec
        .target
        .or_else(|| previous.map(CameraRigMode::target))
        .ok_or_else(|| rt(format!("{what}: target is required (pass the object to follow)")))?;
    if !w.scene.contains(target) {
        return Err(rt(format!("{what}.target: object was destroyed; spawn or find it again")));
    }

    let new_mode = if mode == "follow" {
        let (offset, damping, look_damping, look_ahead) = match previous {
            Some(CameraRigMode::Follow { offset, position_damping, look_damping, look_ahead, .. }) => {
                (offset, position_damping, look_damping, look_ahead)
            }
            _ => (Vec3::ZERO, DEFAULT_FOLLOW_DAMPING, 0.0, 0.0),
        };
        CameraRigMode::Follow {
            target,
            offset: spec.offset.unwrap_or(offset),
            position_damping: spec.damping.unwrap_or(damping),
            look_damping: spec.look_damping.unwrap_or(look_damping),
            look_ahead: spec.look_ahead.unwrap_or(look_ahead),
        }
    } else {
        let (distance, yaw, pitch, min_pitch, max_pitch, min_distance, max_distance) = match previous {
            Some(CameraRigMode::Orbit { distance, yaw, pitch, min_pitch, max_pitch, min_distance, max_distance, .. }) => {
                (distance, yaw, pitch, min_pitch, max_pitch, min_distance, max_distance)
            }
            _ => (
                DEFAULT_ORBIT_DISTANCE,
                0.0,
                DEFAULT_ORBIT_PITCH_DEG.to_radians(),
                DEFAULT_ORBIT_MIN_PITCH_DEG.to_radians(),
                DEFAULT_ORBIT_MAX_PITCH_DEG.to_radians(),
                DEFAULT_ORBIT_MIN_DISTANCE,
                DEFAULT_ORBIT_MAX_DISTANCE,
            ),
        };
        let mut next = CameraRigMode::Orbit {
            target,
            distance: spec.distance.unwrap_or(distance),
            yaw: spec.yaw_deg.map(f32::to_radians).unwrap_or(yaw),
            pitch: spec.pitch_deg.map(f32::to_radians).unwrap_or(pitch),
            min_pitch: spec.min_pitch_deg.map(f32::to_radians).unwrap_or(min_pitch),
            max_pitch: spec.max_pitch_deg.map(f32::to_radians).unwrap_or(max_pitch),
            min_distance: spec.min_distance.unwrap_or(min_distance),
            max_distance: spec.max_distance.unwrap_or(max_distance),
        };
        if let CameraRigMode::Orbit { min_pitch, max_pitch, min_distance, max_distance, .. } = &mut next {
            if min_pitch > max_pitch {
                return Err(rt(format!("{what}.min_pitch: must be at most max_pitch ({max_pitch} rad)")));
            }
            if min_distance > max_distance {
                return Err(rt(format!("{what}.min_distance: must be at most max_distance ({max_distance} m)")));
            }
        }
        next
    };

    let mut rig = base.unwrap_or_else(|| CameraRig::new(new_mode));
    rig.mode = new_mode;
    if let Some(collision) = spec.collision {
        rig.collision = collision;
    }
    if let Some(radius) = spec.collision_radius {
        rig.collision_radius = radius;
    }
    if let Some(amplitude) = spec.shake_amplitude {
        rig.shake.amplitude_m = amplitude;
    }
    if let Some(rotation) = spec.shake_rotation {
        rig.shake.amplitude_deg = rotation;
    }
    if let Some(decay) = spec.shake_decay {
        rig.shake.decay = decay;
    }
    if let Some(frequency) = spec.shake_frequency {
        rig.shake.frequency = frequency;
    }
    if let Some(seed) = spec.seed {
        rig.shake.seed = seed;
    }
    if let Some(seconds) = spec.transition {
        rig.begin_transition(&w.scene.camera, seconds);
    }
    Ok(rig)
}

fn stale() -> mlua::Error {
    rt("camera rig is no longer active (it was stopped or another camera.rig replaced it)")
}

/// Handle of a rig: `rig:set(opts)`, `rig:shake(trauma)`, `rig:stop()`.
pub(crate) struct LuaCameraRig {
    id: u64,
}

/// `camera.rig(opts)`: creates and returns the new active rig.
pub(crate) fn create(lua: &Lua, opts: &Table) -> LuaResult<LuaCameraRig> {
    let spec = parse(opts, "camera.rig")?;
    with(lua, |w| {
        let rig = build(w, None, &spec, "camera.rig")?;
        Ok(LuaCameraRig { id: w.camera_rigs.create(rig) })
    })
}

impl UserData for LuaCameraRig {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // `rig:set({ ... })`: the same keys as `camera.rig`; `mode` and `target` may be omitted to keep them.
        m.add_method("set", |lua, this, opts: Table| {
            with(lua, |w| {
                let spec = parse(&opts, "camera.rig:set")?;
                let base = w.camera_rigs.get(this.id).cloned().ok_or_else(stale)?;
                let rig = build(w, Some(base), &spec, "camera.rig:set")?;
                *w.camera_rigs.get_mut(this.id).ok_or_else(stale)? = rig;
                Ok(())
            })
        });
        // `rig:shake(trauma)`: 0..1, added to the current trauma (two hits shake more than one).
        m.add_method("shake", |lua, this, Num(trauma): Num| {
            let trauma = in_range(trauma, 0.0, 1.0, "camera.rig:shake", "")?;
            with(lua, |w| {
                w.camera_rigs.get_mut(this.id).ok_or_else(stale)?.shake.add_trauma(trauma);
                Ok(())
            })
        });
        // `rig:stop()`: the scene camera stays where it is; the handle becomes stale.
        m.add_method("stop", |lua, this, ()| {
            with(lua, |w| {
                w.camera_rigs.stop(this.id);
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| match w.camera_rigs.get(this.id) {
                Some(rig) => Ok(format!("CameraRig({})", mode_name(rig))),
                None => Ok("CameraRig(stopped)".to_string()),
            })
        });
    }
}

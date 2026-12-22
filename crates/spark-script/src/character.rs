//! `physics.character`: a stateful character controller handle (see `spark_core::character`).

use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::character::{Character, CharacterOptions};

use crate::convert::*;
use crate::names;
use crate::types::Obj;

/// Keys `physics.character(obj, opts)` accepts.
pub(crate) const CHARACTER_KEYS: &[&str] = &[
    "radius",
    "height",
    "crouch_height",
    "max_step",
    "step_width",
    "snap",
    "max_slope",
    "slide_slope",
    "speed",
    "acceleration",
    "air_acceleration",
    "air_control",
    "jump_speed",
    "gravity_scale",
    "terminal_velocity",
    "coyote_time",
    "jump_buffer",
    "push_mass",
    "push_force",
    "up",
    "climb_speed",
    "swim_speed",
    "swim_depth",
];

/// `physics.character(obj, opts?)`.
pub(crate) fn character(lua: &Lua, (obj, opts): (Value, Option<Table>)) -> LuaResult<LuaCharacter> {
    let object = crate::types::to_parent(&obj, "character: object")?.ok_or_else(|| rt("character: expected an object"))?;
    let mut options = CharacterOptions::default();
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, value) = pair?;
        let what = format!("character: {key}");
        match key.as_str() {
            "radius" => options.radius = Some(positive(to_num(&value, &what)?, &what)?),
            "height" => options.height = Some(positive(to_num(&value, &what)?, &what)?),
            "crouch_height" => options.crouch_height = Some(positive(to_num(&value, &what)?, &what)?),
            "max_step" => options.max_step = non_negative(to_num(&value, &what)?, &what)?,
            "step_width" => options.step_width = positive(to_num(&value, &what)?, &what)?,
            "snap" => options.snap = non_negative(to_num(&value, &what)?, &what)?,
            "max_slope" | "slide_slope" => {
                let angle = non_negative(to_num(&value, &what)?, &what)?;
                if angle > std::f32::consts::FRAC_PI_2 {
                    return Err(rt(format!("{what}: expected radians between 0 and pi/2")));
                }
                if key == "max_slope" {
                    options.max_slope = angle;
                } else {
                    options.slide_slope = angle;
                }
            }
            "speed" => options.speed = non_negative(to_num(&value, &what)?, &what)?,
            "acceleration" => options.acceleration = non_negative(to_num(&value, &what)?, &what)?,
            "air_acceleration" => options.air_acceleration = non_negative(to_num(&value, &what)?, &what)?,
            "air_control" => {
                let control = non_negative(to_num(&value, &what)?, &what)?;
                if control > 1.0 {
                    return Err(rt(format!("{what}: expected a fraction between 0 and 1")));
                }
                options.air_control = control;
            }
            "jump_speed" => options.jump_speed = non_negative(to_num(&value, &what)?, &what)?,
            "gravity_scale" => options.gravity_scale = non_negative(to_num(&value, &what)?, &what)?,
            "terminal_velocity" => options.terminal_velocity = non_negative(to_num(&value, &what)?, &what)?,
            "coyote_time" => options.coyote_time = non_negative(to_num(&value, &what)?, &what)?,
            "jump_buffer" => options.jump_buffer = non_negative(to_num(&value, &what)?, &what)?,
            "push_mass" => options.max_push_mass = non_negative(to_num(&value, &what)?, &what)?,
            "push_force" => options.push_force = non_negative(to_num(&value, &what)?, &what)?,
            "climb_speed" => options.climb_speed = non_negative(to_num(&value, &what)?, &what)?,
            "swim_speed" => options.swim_speed = non_negative(to_num(&value, &what)?, &what)?,
            "swim_depth" => options.swim_depth = non_negative(to_num(&value, &what)?, &what)?,
            "up" => {
                options.up = to_vec3(&value, &what)?;
                if options.up.length_squared() < 1e-8 {
                    return Err(rt(format!("{what}: expected a nonzero vector")));
                }
            }
            _ => {
                return Err(rt(format!(
                    "{what}: unknown option{} (allowed: {})",
                    names::suggestion(&key, CHARACTER_KEYS.iter().copied()),
                    CHARACTER_KEYS.join(", ")
                )));
            }
        }
    }
    let character = with(lua, |w| Character::new(w, object, options).map_err(rt))?;
    Ok(LuaCharacter(character))
}

/// The `Character` handle returned by `physics.character`.
pub(crate) struct LuaCharacter(Character);

impl UserData for LuaCharacter {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("object", |_, this| Ok(Obj(this.0.object())));
        f.add_field_method_get("grounded", |_, this| Ok(this.0.grounded()));
        f.add_field_method_get("ground_normal", |_, this| Ok(vv(this.0.ground_normal())));
        f.add_field_method_get("velocity", |_, this| Ok(vv(this.0.velocity())));
        f.add_field_method_get("on_platform", |_, this| Ok(this.0.on_platform().map(Obj)));
        f.add_field_method_get("crouching", |_, this| Ok(this.0.crouching()));
        f.add_field_method_get("moving", |_, this| Ok(this.0.moving().name()));
        f.add_field_method_get("in_water", |_, this| Ok(this.0.in_water()));
        f.add_field_method_get("ground", |_, this| Ok(this.0.ground().map(Obj)));
        f.add_field_method_get("ladder", |_, this| Ok(this.0.ladder().map(Obj)));
        f.add_field_method_get("surface", |lua, this| {
            with(lua, |w| {
                let Some(ground) = this.0.ground() else { return Ok(None) };
                let at = w.scene.world_position(this.0.object());
                Ok(spark_core::surface::at(w, ground, at).map(str::to_string))
            })
        });
        f.add_field_method_get("up", |_, this| Ok(vv(this.0.up())));
        f.add_field_method_set("up", |lua, this, v: Value| {
            let up = to_vec3(&v, "character.up")?;
            with(lua, |w| this.0.set_up(w, up).map_err(rt))
        });
        f.add_field_method_get("height", |_, this| Ok(this.0.height()));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // Direction length 0..1 (1 = full speed); `dt` is the fixed step the caller runs.
        m.add_method_mut("move", |lua, this, (direction, dt): (Value, Num)| {
            let direction = to_vec3(&direction, "character:move direction")?;
            let dt = positive(dt.0, "character:move dt")?;
            let moved = with(lua, |w| this.0.step(w, direction, dt).map_err(rt))?;
            Ok((vv(moved.translation), moved.grounded))
        });
        // Remembered for `jump_buffer` seconds, so a press just before landing still jumps.
        m.add_method_mut("jump", |_, this, ()| {
            this.0.jump();
            Ok(())
        });
        // Returns whether the requested state was reached: standing up fails under a ceiling.
        m.add_method_mut("crouch", |lua, this, on: Option<bool>| with(lua, |w| this.0.crouch(w, on.unwrap_or(true)).map_err(rt)));
        // True once for every `length` metres walked on the ground: play a footstep.
        m.add_method_mut("footstep", |_, this, length: Num| Ok(this.0.take_stride(positive(length.0, "character:footstep")?)));
        m.add_method_mut("drop", |_, this, ()| {
            this.0.drop_down();
            Ok(())
        });
        m.add_method_mut("let_go", |_, this, ()| {
            this.0.let_go();
            Ok(())
        });
        m.add_method_mut("set_velocity", |_, this, v: Value| {
            let v = to_vec3(&v, "character:set_velocity")?;
            this.0.set_velocity(v);
            Ok(())
        });
    }
}

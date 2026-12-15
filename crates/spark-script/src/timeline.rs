//! Timed events and property animation for in-game sequences.

use mlua::{Lua, Table, UserDataRef};

use crate::convert::{LuaResult, must_exist, rt, with};
use crate::types::Obj;

pub(crate) fn install(lua: &Lua) -> LuaResult<()> {
    // The control closure belongs to this play, not to an actor or a clip name. A script
    // can start another animation while a scene is paused without losing it on cancellation.
    let play = lua.create_function(|lua, (actor, clip, opts): (UserDataRef<Obj>, String, Table)| {
        must_exist(lua, actor.0)?;
        let params = crate::model::anim_params(Some(opts))?;
        let lease = with(lua, |w| spark_core::animation::play_scoped(w, actor.0, &clip, params).map_err(rt))?;
        lua.create_function(move |lua, paused: Option<bool>| {
            if let Some(paused) = paused {
                lease.pause(paused);
                Ok(())
            } else {
                with(lua, |w| {
                    lease.stop(w);
                    Ok(())
                })
            }
        })
    })?;
    lua.load(include_str!("timeline.luau")).set_name("=spark.timeline").call::<()>(play)
}

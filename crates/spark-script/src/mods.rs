//! Luau `mods` global: what the player added to the game.
//!
//! ```lua
//! for _, mod in mods.list() do
//!     if mod.main then require(mod.main) end
//! end
//! ```

use mlua::{Lua, Table};
use spark_core::{mods, paths};

use crate::convert::*;

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "list",
        lua.create_function(|lua, ()| {
            let out = lua.create_table()?;
            for m in mods::list() {
                let t = lua.create_table()?;
                if m.loaded && m.script {
                    t.set("main", format!("@game/mods/{}", m.id))?;
                }
                t.set("folder", format!("mods/{}", m.id))?;
                t.set("id", m.id)?;
                t.set("name", m.name)?;
                t.set("version", m.version)?;
                t.set("author", m.author)?;
                t.set("description", m.description)?;
                t.set("enabled", m.enabled)?;
                t.set("loaded", m.loaded)?;
                t.set("problem", m.problem)?;
                out.push(t)?;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "enable",
        lua.create_function(|_, (id, on): (String, Option<bool>)| {
            mods::enable(&id, on.unwrap_or(true)).map_err(|e| rt(format!("mods.enable: {e}")))
        })?,
    )?;
    t.set("folder", lua.create_function(|_, ()| Ok(paths::game_name().and_then(|n| mods::folder(&n)).map(|p| p.display().to_string())))?)?;
    g.set("mods", t)
}

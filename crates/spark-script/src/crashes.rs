//! Luau `crashes` global: reports of earlier crashes, for a game that wants to hear of them.
//!
//! ```lua
//! crashes.note("level", "harbour")
//! local report = crashes.last()
//! if report then http.post("https://api.example.com/crash", { text = report.text }) end
//! ```

use mlua::{Lua, Table};
use spark_core::{crash, paths};

use crate::convert::*;

/// Checks and tests see no reports: they give the same result on every computer.
fn folder(lua: &Lua) -> Option<std::path::PathBuf> {
    let settings = lua.app_data_ref::<crate::application::Settings>()?;
    if settings.offline {
        return None;
    }
    paths::log_dir(&paths::game_name()?)
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "note",
        lua.create_function(|_, (key, value): (String, Option<String>)| {
            crash::note(&key, value.as_deref()).map_err(|e| rt(format!("crashes.note: {e}")))
        })?,
    )?;
    t.set(
        "last",
        lua.create_function(|lua, ()| {
            let Some((time, text)) = folder(lua).and_then(|d| crash::last(&d)) else { return Ok(None) };
            let t = lua.create_table()?;
            t.set("time", time)?;
            t.set("text", text)?;
            Ok(Some(t))
        })?,
    )?;
    t.set(
        "clear",
        lua.create_function(|lua, ()| {
            if let Some(d) = folder(lua) {
                crash::clear(&d);
            }
            Ok(())
        })?,
    )?;
    g.set("crashes", t)
}

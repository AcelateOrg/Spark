//! The `native` global in the browser, where there are no libraries to load.

use mlua::{Lua, Table};

use crate::convert::*;

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "load",
        lua.create_function(|_, name: String| {
            Err::<(), _>(rt(format!("native.load(\"{name}\"): there is no native code in the browser")))
        })?,
    )?;
    t.set("platform", "web")?;
    g.set("native", t)
}

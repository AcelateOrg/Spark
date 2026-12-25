//! Luau `console` global: commands and settings to type into the running game. The window and the commands are written in
//! `console.luau`; the engine keeps the lines and the keys (`spark_core::console`).

use mlua::{Function, Lua, MultiValue, Table, Value};
use spark_core::Key;

use crate::convert::*;
use crate::types::LuaColor;

/// Draws the console after everything the game drew.
struct Picture(Function);

pub(crate) fn draw(lua: &Lua) -> LuaResult<()> {
    if !with(lua, |w| Ok(w.console.open))? {
        return Ok(());
    }
    let picture = lua.app_data_ref::<Picture>().map(|p| p.0.clone());
    picture.map_or(Ok(()), |f| f.call(()))
}

fn native(lua: &Lua) -> LuaResult<Table> {
    let n = lua.create_table()?;
    n.set(
        "print",
        lua.create_function(|lua, (text, color): (mlua::LuaString, Value)| {
            let text = String::from_utf8_lossy(&text.as_bytes()).into_owned();
            let color = if color.is_nil() { None } else { Some(to_color(&color, "console.print")?) };
            log::info!("[console] {text}");
            with(lua, |w| {
                w.console.print(&text, color);
                Ok(())
            })
        })?,
    )?;
    n.set(
        "clear",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.console.clear();
                Ok(())
            })
        })?,
    )?;
    n.set("count", lua.create_function(|lua, ()| with(lua, |w| Ok(w.console.lines.len())))?)?;
    n.set(
        "lines",
        lua.create_function(|lua, (from, count): (usize, usize)| {
            let lines: Vec<_> = with(lua, |w| Ok(w.console.lines.iter().skip(from).take(count).cloned().collect()))?;
            let out = lua.create_table()?;
            for line in lines {
                let row = lua.create_table()?;
                row.set("text", line.text)?;
                row.set("color", line.color.map(LuaColor))?;
                out.push(row)?;
            }
            Ok(out)
        })?,
    )?;
    n.set(
        "pressed",
        lua.create_function(|lua, key: String| {
            let key = Key::from_name(&key).ok_or_else(|| rt("console: unknown key"))?;
            with(lua, |w| Ok(w.input.devices().repeated(key)))
        })?,
    )?;
    n.set("wheel", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.devices().wheel)))?)?;
    n.set("message", lua.create_function(|_, e: Value| Ok(crate::names::clean_error(&e.to_string()?)))?)?;
    n.set(
        "evaluate",
        lua.create_function(|lua, code: String| {
            if spark_core::vfs::is_packed() {
                return Err(rt("code runs only while the game is made"));
            }
            // What an expression gives, and else a statement.
            let chunk = |code: &str| lua.load(code).set_name("=console").into_function();
            let result: MultiValue = match chunk(&format!("return {code}")) {
                Ok(f) => f.call(())?,
                Err(_) => chunk(&code)?.call(())?,
            };
            Ok(result.iter().map(|v| v.to_string()).collect::<LuaResult<Vec<_>>>()?.join("\t"))
        })?,
    )?;
    Ok(n)
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let console = lua.create_table()?;
    let picture: Function = lua.load(include_str!("console.luau")).set_name("=spark.console").call((&console, native(lua)?))?;
    lua.set_app_data(Picture(picture));
    let mt = lua.create_table()?;
    mt.set(
        "__index",
        lua.create_function(|lua, (_, key): (Table, String)| {
            with(lua, |w| match key.as_str() {
                "enabled" => Ok(Value::Boolean(w.console.enabled)),
                "open" => Ok(Value::Boolean(w.console.open)),
                "cheats" => Ok(Value::Boolean(w.console.cheats)),
                "key" => Ok(Value::String(lua.create_string(w.console.key.name())?)),
                k => Err(rt(format!(
                    "console has no field '{k}' (it has: command, setting, get, set, run, print, clear, names, enabled, open, key, cheats)"
                ))),
            })
        })?,
    )?;
    mt.set(
        "__newindex",
        lua.create_function(|lua, (_, key, v): (Table, String, Value)| {
            let what = format!("console.{key}");
            match key.as_str() {
                "enabled" | "open" | "cheats" => {
                    let on = to_bool(&v, &what)?;
                    with(lua, |w| {
                        match key.as_str() {
                            "open" => w.console.open = on,
                            "cheats" => w.console.cheats = on,
                            _ => {
                                w.console.enabled = on;
                                w.console.open &= on;
                            }
                        }
                        Ok(())
                    })
                }
                "key" => {
                    let name = to_str(&v, &what)?;
                    let keys = Key::resolve(&name).unwrap_or_default();
                    let [key] = keys.as_slice() else {
                        return Err(rt(format!("{what}: '{name}' is not one key (allowed: {})", Key::names())));
                    };
                    let key = *key;
                    with(lua, |w| {
                        w.console.key = key;
                        Ok(())
                    })
                }
                k => Err(rt(format!("console.{k} cannot be set (writable: enabled, open, key, cheats)"))),
            }
        })?,
    )?;
    console.set_metatable(Some(mt))?;
    g.set("console", console)
}

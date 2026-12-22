//! The web stand-in for the desktop application services (`jobs.compute`, `jobs.fetch`, `storage`, `dialogs`).
//!
//! The browser build has no worker threads, HTTPS client, native file dialogs or save directory, so every service
//! reports a clear error instead of silently doing nothing.

use mlua::{Lua, Value};

use crate::convert::rt;

#[derive(Clone, Default)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct Settings {
    pub native_dialogs: bool,
    pub http_hosts: Vec<String>,
    /// Only this computer is reached: checks and tests give the same result without a network.
    pub offline: bool,
}

const UNAVAILABLE: &str = "is not available in the browser build (experimental web target)";

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let jobs: mlua::Table = globals.get("jobs")?;
    jobs.set(
        "compute",
        lua.create_function(|_, (_source, _input): (String, Value)| -> mlua::Result<Value> {
            Err(rt(format!("jobs.compute {UNAVAILABLE}")))
        })?,
    )?;
    jobs.set("fetch", lua.create_function(|_, _url: String| -> mlua::Result<Value> { Err(rt(format!("jobs.fetch {UNAVAILABLE}"))) })?)?;

    let http = lua.create_table()?;
    for name in ["request", "get", "post", "socket"] {
        http.set(
            name,
            lua.create_function(move |_, _: mlua::Variadic<Value>| -> mlua::Result<Value> {
                Err(rt(format!("http.{name} {UNAVAILABLE}")))
            })?,
        )?;
    }
    globals.set("http", http)?;

    let storage = lua.create_table()?;
    for name in ["read_text", "write_text", "remove", "list"] {
        storage.set(
            name,
            lua.create_function(move |_, _: mlua::Variadic<Value>| -> mlua::Result<Value> {
                Err(rt(format!("storage.{name} {UNAVAILABLE}")))
            })?,
        )?;
    }
    globals.set("storage", storage)?;

    let dialogs = lua.create_table()?;
    for name in ["open_text", "save_text"] {
        dialogs.set(
            name,
            lua.create_function(move |_, _: mlua::Variadic<Value>| -> mlua::Result<Value> {
                Err(rt(format!("dialogs.{name} {UNAVAILABLE}")))
            })?,
        )?;
    }
    globals.set("dialogs", dialogs)
}

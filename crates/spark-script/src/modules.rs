//! `require`: a game split into files.
//!
//! ```lua
//! local player = require("./src/player")     -- next to this file (.luau added, or src/player/init.luau)
//! local hud = require("../ui/hud")           -- one folder up
//! local config = require("@game/config")     -- from the game folder (where main.luau is)
//! local kit = require("@pkg/ui-kit")         -- a package: packages/ui-kit/init.luau (`spark add`, ADR 0007)
//! ```
//! Inside a package `./` and `../` stay in the package folder and `@game/` is refused.
//! A module runs once and its return value is cached; every file is watched for hot reload.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use mlua::{ErrorContext, Lua, Table, Value};
use spark_core::clock::SystemTime;
use spark_core::vfs::module::{find_file, resolve_spec};

use crate::convert::{LuaResult, rt};

pub(crate) struct Modules {
    /// Game folder (`@game/`).
    pub root: PathBuf,
    /// Every loaded module file with its modification time at load (hot reload).
    pub files: Vec<(PathBuf, Option<SystemTime>)>,
    /// Modules being loaded right now (cycle detection).
    loading: Vec<String>,
}

pub(crate) type SharedModules = Rc<RefCell<Modules>>;

pub(crate) fn new(root: PathBuf) -> SharedModules {
    Rc::new(RefCell::new(Modules { root, files: Vec::new(), loading: Vec::new() }))
}

const CACHE: &str = "spark.modules";

pub(crate) fn install(lua: &Lua, g: &Table, modules: SharedModules) -> LuaResult<()> {
    lua.set_named_registry_value(CACHE, lua.create_table()?)?;
    lua.set_app_data(modules);
    g.set("require", lua.create_function(require)?)?;
    Ok(())
}

/// Game-relative file of the Luau code that called `require` (chunk names are `@relative/path.luau`).
pub(crate) fn caller(lua: &Lua) -> String {
    for level in 0..10 {
        let src = lua.inspect_stack(level, |d| d.source().source.map(|s| s.into_owned()));
        match src {
            None => break,
            Some(Some(s)) => {
                if let Some(rel) = s.strip_prefix('@') {
                    return rel.replace('\\', "/");
                }
            }
            Some(None) => {}
        }
    }
    "main.luau".into()
}

/// Loads (or takes from the cache) the module at a game-relative path, like `require("@game/<path>")`. Used for the
/// scripts attached to objects, so they share the cache, the sandbox and hot reload with `require`.
pub(crate) fn require_game(lua: &Lua, path: &str) -> LuaResult<Value> {
    require(lua, format!("@game/{path}"))
}

/// Game-relative file (`src/door.luau`) that `require_game(lua, path)` loads, or `None` when there is no such file.
pub(crate) fn game_file(lua: &Lua, path: &str) -> Option<String> {
    let modules = lua.app_data_ref::<SharedModules>()?.clone();
    let root = modules.borrow().root.clone();
    let rel = resolve_spec("main.luau", &format!("@game/{path}")).ok()?;
    find_file(&root, &rel).ok()
}

fn require(lua: &Lua, spec: String) -> LuaResult<Value> {
    let from = caller(lua);
    let modules = lua.app_data_ref::<SharedModules>().ok_or_else(|| rt("require is not available here"))?.clone();
    let root = modules.borrow().root.clone();
    let rel = resolve_spec(&from, &spec).map_err(rt)?;
    let rel = find_file(&root, &rel)
        .map_err(|tried| rt(format!("require(\"{spec}\") from {from}: no such module (looked for {})", tried.join(", "))))?;
    let cache: Table = lua.named_registry_value(CACHE)?;
    let cached: Value = cache.raw_get(rel.as_str())?;
    if !cached.is_nil() {
        return Ok(cached);
    }
    {
        let m = modules.borrow();
        if let Some(i) = m.loading.iter().position(|x| *x == rel) {
            let mut chain: Vec<&str> = m.loading[i..].iter().map(String::as_str).collect();
            chain.push(&rel);
            return Err(rt(format!(
                "require cycle: {} - modules can't require each other while loading; move the shared part into \
                 a third module, or call require inside a function",
                chain.join(" -> ")
            )));
        }
    }
    let path = root.join(&rel);
    let source = spark_core::vfs::read_string(&path).map_err(rt)?;
    // Watched before it runs: saving a fix for a broken module reloads the game.
    // Once per file: a module that fails is required again and again (in a `pcall` every frame) without piling up.
    let mtime = spark_core::vfs::modified(&path);
    {
        let mut m = crate::convert::try_mut(&modules, "modules")?;
        match m.files.iter_mut().find(|f| f.0 == path) {
            Some(f) => f.1 = mtime,
            None => m.files.push((path, mtime)),
        }
    }
    let value = run_module(lua, &modules, &rel, &source)?;
    cache.raw_set(rel.as_str(), value.clone())?;
    Ok(value)
}

/// Runs the module's file once and returns what it returned (`true` for a module that returns nothing).
fn run_module(lua: &Lua, modules: &SharedModules, rel: &str, source: &str) -> LuaResult<Value> {
    crate::convert::try_mut(modules, "modules")?.loading.push(rel.to_string());
    let result = crate::chunk(lua, source).set_name(format!("@{rel}")).into_function().and_then(|f| {
        crate::debugger::loaded(lua, rel, &f);
        crate::debugger::call::<Value>(lua, &f, ())
    });
    crate::convert::try_mut(modules, "modules")?.loading.pop();
    Ok(match result? {
        Value::Nil => Value::Boolean(true),
        v => v,
    })
}

/// Files of loaded modules that changed on disk since they were (re)loaded.
pub(crate) fn changed(modules: &SharedModules) -> Vec<PathBuf> {
    let m = modules.borrow();
    m.files.iter().filter(|(p, t)| t.is_some() && spark_core::vfs::modified(p) != *t).map(|(p, _)| p.clone()).collect()
}

/// What [`reload`] did.
pub(crate) enum Reload {
    /// The module table was updated in place: everybody who holds it sees the new code. Carries a shallow copy of the
    /// table as it was before (`None` when the module does not return a table, or returned the very same one).
    InPlace(Option<Table>),
    /// Not possible without losing track of the old value (the module returns a function, a string, ...): restart the game.
    NeedsRestart(String),
}

/// Hot reload of one module (ADR 0006): runs the file again and, when old and new value are tables, copies the new
/// fields into the table everybody already holds (fields that are gone are removed, the metatable follows), so
/// `local Player = require("./player")` in other modules and the classes of object scripts see the new functions. Then,
/// with `call_hook`, the module's optional `on_reload(old)` is called with a copy of the table as it was before
/// (`old.counter` ...). The caller turns the hook off for scripts attached to objects: there `on_reload` is a callback
/// of every instance (`object_scripts::refresh`), which gets the same copy.
///
/// The file's modification time is recorded first: a broken save is reported once, not on every poll.
pub(crate) fn reload(lua: &Lua, path: &std::path::Path, call_hook: bool) -> LuaResult<Reload> {
    let modules = lua.app_data_ref::<SharedModules>().ok_or_else(|| rt("require is not available here"))?.clone();
    let root = modules.borrow().root.clone();
    let rel = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let cache: Table = lua.named_registry_value(CACHE)?;
    if path.extension().is_none_or(|e| e != "luau") {
        return Ok(Reload::NeedsRestart(format!("{rel} was built again")));
    }
    let old: Value = cache.raw_get(rel.as_str())?;
    let mtime = spark_core::vfs::modified(path);
    if let Ok(mut m) = modules.try_borrow_mut()
        && let Some(e) = m.files.iter_mut().find(|(p, _)| p == path)
    {
        e.1 = mtime;
    }
    if old.is_nil() {
        return Ok(Reload::NeedsRestart(format!("{rel} did not finish loading before")));
    }
    let source = spark_core::vfs::read_string(path).map_err(rt)?;
    let new = run_module(lua, &modules, &rel, &source)?;
    match (&old, &new) {
        (Value::Table(o), Value::Table(n)) => {
            if o.to_pointer() == n.to_pointer() {
                return Ok(Reload::InPlace(None));
            }
            if o.is_readonly() {
                return Ok(Reload::NeedsRestart(format!("{rel} returns a frozen table")));
            }
            let snapshot = lua.create_table()?;
            let mut stale = Vec::new();
            for pair in o.pairs::<Value, Value>() {
                let (k, v) = pair?;
                if n.raw_get::<Value>(k.clone())?.is_nil() {
                    stale.push(k.clone());
                }
                snapshot.raw_set(k, v)?;
            }
            snapshot.set_metatable(o.metatable())?;
            for k in stale {
                o.raw_set(k, Value::Nil)?;
            }
            let fields: Vec<(Value, Value)> = n.pairs::<Value, Value>().collect::<LuaResult<_>>()?;
            let n_meta = n.metatable();
            for (k, v) in fields {
                // `Player.__index = Player` points at the new table: make it the one everybody holds.
                let own = matches!(&v, Value::Table(t) if t.to_pointer() == n.to_pointer());
                o.raw_set(k.clone(), if own { Value::Table(o.clone()) } else { v })?;
                // The new table keeps only its metamethods (`__index = Player` written in the module, so that
                // `setmetatable(obj, Player)` inside the new code works) and forwards everything else to the held
                // table. So code of this version that reads or writes `Player.count`, or looks up a method for an
                // object it created, always sees the held table, also after the next reload.
                if !matches!(&k, Value::String(s) if s.as_bytes().starts_with(b"__")) {
                    n.raw_set(k, Value::Nil)?;
                }
            }
            let proxy = lua.create_table()?;
            proxy.raw_set("__index", o.clone())?;
            proxy.raw_set("__newindex", o.clone())?;
            n.set_metatable(Some(proxy))?;
            o.set_metatable(n_meta)?;
            if call_hook && let Some(hook) = o.raw_get::<Option<mlua::Function>>("on_reload")? {
                crate::debugger::call::<()>(lua, &hook, snapshot.clone()).map_err(|e| e.context(format!("in on_reload() of {rel}")))?;
            }
            Ok(Reload::InPlace(Some(snapshot)))
        }
        (Value::Boolean(_), Value::Boolean(_)) => Ok(Reload::InPlace(None)),
        _ => Ok(Reload::NeedsRestart(format!("{rel} returns a different kind of value than before"))),
    }
}

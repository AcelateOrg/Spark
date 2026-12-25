//! Luau `data` global: the rows of data files (`*.data.toml`) as tables.
//!
//! ```lua
//! local weapons = data.load("weapons.data.toml")
//! print(weapons.sword.damage)
//! ```
//!
//! While a game is made, a saved file changes the tables a script already holds.

use spark_core::clock::SystemTime;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use mlua::{Function, Lua, MultiValue, Table, Value};
use spark_core::Color;
use spark_core::data_file::{Column, ColumnKind, DataFile};
use spark_reflect::Value as Prop;

use crate::convert::*;
use crate::object_scripts::prop_to_lua;
use crate::types::LuaColor;
use crate::values::{LuaCurve, LuaGradient};

/// Sent after a saved data file was read again; the argument is its path.
const CHANGED: &str = "data_changed";

struct Loaded {
    file: DataFile,
    full: PathBuf,
    seen: Option<SystemTime>,
    /// What `data.load` gives: rows by id.
    by_id: Table,
    /// What `data.list` gives: rows in the order of the file.
    in_order: Table,
    rows: HashMap<String, Table>,
}

#[derive(Default)]
struct DataFiles {
    files: RefCell<HashMap<String, Loaded>>,
    /// Makes an unknown id an error that says so.
    guard: Option<Table>,
}

fn read(path: &str, full: &std::path::Path) -> Result<DataFile, String> {
    let text = crate::untimed(|| spark_core::vfs::read_string(full)).map_err(|e| format!("{path}: {e}"))?;
    let file = DataFile::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    if let Some(p) = file.problems().first() {
        let id = &file.rows[p.row].id;
        let place = if id.is_empty() { format!("row {}", p.row + 1) } else { format!("row '{id}'") };
        let column = if p.column.is_empty() { String::new() } else { format!(", {}", p.column) };
        return Err(format!("{path}: {place}{column}: {}", p.message));
    }
    Ok(file)
}

/// Reads a file and those its rows point at; `added` lists what is new.
fn open(lua: &Lua, files: &DataFiles, path: &str, added: &mut Vec<String>) -> LuaResult<()> {
    if files.files.borrow().contains_key(path) {
        return Ok(());
    }
    if !path.to_ascii_lowercase().ends_with(spark_core::data_file::EXTENSION) {
        return Err(rt(format!("{path}: a data file ends with {}", spark_core::data_file::EXTENSION)));
    }
    let full = with(lua, |w| w.assets.resolve(path).map_err(rt))?;
    let seen = crate::modified(&full);
    let file = read(path, &full).map_err(rt)?;
    let mut others: Vec<String> = Vec::new();
    for column in file.columns.iter().filter(|c| c.kind == ColumnKind::Row && !c.of.is_empty()) {
        if !others.contains(&column.of) {
            others.push(column.of.clone());
        }
    }
    let mut loaded = Loaded { file, full, seen, by_id: lua.create_table()?, in_order: lua.create_table()?, rows: HashMap::new() };
    loaded.by_id.set_metatable(files.guard.clone())?;
    make_rows(lua, &mut loaded)?;
    files.files.borrow_mut().insert(path.to_string(), loaded);
    added.push(path.to_string());
    // Two files may point at each other.
    others.iter().try_for_each(|other| open(lua, files, other, added))
}

/// A table for every row; the ones that are there already stay the same tables.
fn make_rows(lua: &Lua, loaded: &mut Loaded) -> LuaResult<()> {
    let mut old = std::mem::take(&mut loaded.rows);
    for table in [&loaded.by_id, &loaded.in_order] {
        table.set_readonly(false);
        table.clear()?;
    }
    for row in &loaded.file.rows {
        let table = match old.remove(&row.id) {
            Some(t) => t,
            None => lua.create_table()?,
        };
        loaded.by_id.raw_set(row.id.as_str(), &table)?;
        loaded.in_order.raw_push(&table)?;
        loaded.rows.insert(row.id.clone(), table);
    }
    loaded.by_id.set_readonly(true);
    loaded.in_order.set_readonly(true);
    Ok(())
}

fn fill(lua: &Lua, files: &DataFiles, path: &str) -> LuaResult<()> {
    let files = files.files.borrow();
    let Some(loaded) = files.get(path) else { return Ok(()) };
    for row in &loaded.file.rows {
        let Some(table) = loaded.rows.get(&row.id) else { continue };
        table.set_readonly(false);
        table.clear()?;
        table.raw_set("id", row.id.as_str())?;
        for column in &loaded.file.columns {
            let own = row.cells.iter().find(|(name, _)| *name == column.name).map(|(_, v)| v.clone());
            let what = || format!("{path}: row '{}', {}", row.id, column.name);
            let value = own.unwrap_or_else(|| column.usual());
            let value = match (&value, column.list) {
                (Prop::List(items), true) => {
                    let list = lua.create_table()?;
                    for item in items {
                        list.raw_push(cell(lua, &files, path, column, item, &what)?)?;
                    }
                    list.set_readonly(true);
                    Value::Table(list)
                }
                (value, _) => cell(lua, &files, path, column, value, &what)?,
            };
            table.raw_set(column.name.as_str(), value)?;
        }
        table.set_readonly(true);
    }
    Ok(())
}

fn cell(
    lua: &Lua,
    files: &HashMap<String, Loaded>,
    path: &str,
    column: &Column,
    value: &Prop,
    what: &dyn Fn() -> String,
) -> LuaResult<Value> {
    use spark_core::curve::{ColorStop, Curve, Ease};
    let number = |v: Option<&Prop>| match v {
        Some(Prop::Int(i)) => *i as f32,
        Some(Prop::Float(f)) => *f as f32,
        _ => 0.0,
    };
    let color = |v: &Prop| if let Prop::Str(s) = v { Color::parse(s).unwrap_or(Color::WHITE) } else { Color::WHITE };
    let pairs = || {
        let Prop::List(points) = value else { return Vec::new() };
        points.iter().filter_map(|p| if let Prop::List(p) = p { Some(p) } else { None }).collect::<Vec<_>>()
    };
    Ok(match (column.kind, value) {
        // Nothing chosen.
        (ColumnKind::Row | ColumnKind::File | ColumnKind::Choice, Prop::Str(s)) if s.is_empty() => Value::Nil,
        (ColumnKind::Row, Prop::Str(id)) => {
            let of = if column.of.is_empty() { path } else { &column.of };
            match files.get(of).and_then(|f| f.rows.get(id)) {
                Some(row) => Value::Table(row.clone()),
                None => return Err(rt(format!("{}: there is no row '{id}' in {of}", what()))),
            }
        }
        (ColumnKind::Color, v) => Value::UserData(lua.create_userdata(LuaColor(color(v)))?),
        (ColumnKind::Vector, Prop::List(v)) => Value::Vector(mlua::Vector::new(number(v.first()), number(v.get(1)), number(v.get(2)))),
        (ColumnKind::Curve, _) => {
            let points: Vec<[f32; 2]> = pairs().iter().map(|p| [number(p.first()), number(p.get(1))]).collect();
            Value::UserData(lua.create_userdata(LuaCurve(Curve::from_points(&points, Ease::Smooth)))?)
        }
        (ColumnKind::Gradient, _) => {
            let mut stops: Vec<ColorStop> =
                pairs().iter().map(|p| ColorStop { at: number(p.first()), color: p.get(1).map_or(Color::WHITE, color) }).collect();
            stops.sort_by(|a, b| a.at.total_cmp(&b.at));
            Value::UserData(lua.create_userdata(LuaGradient(stops))?)
        }
        (_, v) => prop_to_lua(lua, v)?,
    })
}

fn load(lua: &Lua, path: &str, what: &str) -> LuaResult<()> {
    let path = path.replace('\\', "/");
    let files = lua.app_data_ref::<DataFiles>().ok_or_else(|| rt("data files are not available here"))?;
    let mut added = Vec::new();
    let done = open(lua, &files, &path, &mut added).and_then(|()| added.iter().try_for_each(|p| fill(lua, &files, p)));
    done.map_err(|e| {
        // A file that is wrong is read again by the next call.
        let mut files = files.files.borrow_mut();
        added.iter().for_each(|p| {
            files.remove(p);
        });
        rt(format!("{what}: {}", crate::names::clean_error(&e.to_string())))
    })
}

/// Reads the files that were saved since; the tables a script holds stay the same ones.
pub(crate) fn reload(lua: &Lua) -> LuaResult<()> {
    if spark_core::vfs::is_packed() {
        return Ok(());
    }
    let mut changed = Vec::new();
    {
        let Some(files) = lua.app_data_ref::<DataFiles>() else { return Ok(()) };
        for (path, loaded) in files.files.borrow_mut().iter_mut() {
            let now = crate::modified(&loaded.full);
            if now.is_none() || now == loaded.seen {
                continue;
            }
            loaded.seen = now;
            match read(path, &loaded.full) {
                Ok(file) => {
                    loaded.file = file;
                    make_rows(lua, loaded)?;
                    changed.push(path.clone());
                }
                Err(e) => log::error!("{e} (the last good version stays)"),
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        // A column may point at a file for the first time.
        let wanted: Vec<String> = files.files.borrow().values().flat_map(|l| l.file.columns.iter().map(|c| c.of.clone())).collect();
        for of in wanted.iter().filter(|of| !of.is_empty()) {
            if let Err(e) = open(lua, &files, of, &mut Vec::new()) {
                log::error!("{e}");
            }
        }
        let all: Vec<String> = files.files.borrow().keys().cloned().collect();
        for path in &all {
            if let Err(e) = fill(lua, &files, path) {
                log::error!("{e}");
            }
        }
    }
    changed.sort();
    for path in changed {
        log::info!("data reloaded: {path}");
        crate::flow::emit_now(lua, CHANGED, MultiValue::from_iter([Value::String(lua.create_string(&path)?)]))?;
    }
    Ok(())
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let guard = lua.create_table()?;
    guard.set(
        "__index",
        lua.create_function(|_, (rows, id): (Table, Value)| -> LuaResult<Value> {
            let id = match &id {
                Value::String(s) => s.to_string_lossy(),
                v => return Err(rt(format!("rows of a data file are found by their id, a string, not by a {}", v.type_name()))),
            };
            let mut known: Vec<String> = rows.pairs::<String, Value>().filter_map(|p| p.ok().map(|(k, _)| k)).collect();
            known.sort();
            let hint = match spark_reflect::did_you_mean(&id, known.iter().map(String::as_str)).as_slice() {
                [] => String::new(),
                close => format!(" (did you mean {}?)", close.join(", ")),
            };
            Err(rt(format!("the data file has no row '{id}'{hint}; rawget(rows, id) gives nil instead of this error")))
        })?,
    )?;
    lua.set_app_data(DataFiles { files: RefCell::default(), guard: Some(guard) });
    let t = lua.create_table()?;
    let give = |what: &'static str, pick: fn(&Loaded) -> Table| -> LuaResult<Function> {
        lua.create_function(move |lua, path: String| {
            load(lua, &path, what)?;
            let files = lua.app_data_ref::<DataFiles>().ok_or_else(|| rt("data files are not available here"))?;
            let files = files.files.borrow();
            files.get(&path.replace('\\', "/")).map(pick).ok_or_else(|| rt(format!("{what}: {path} is not loaded")))
        })
    };
    t.set("load", give("data.load", |l| l.by_id.clone())?)?;
    t.set("list", give("data.list", |l| l.in_order.clone())?)?;
    g.set("data", t)
}

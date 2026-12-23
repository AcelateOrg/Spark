//! Bounded services of a game: calculations, `storage`, file dialogs. They run in the asset loader's worker pool, or in
//! a browser, which has none, right where they are asked for.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mlua::{Lua, Value, VmState};
use serde_json::{Value as Json, json};
use spark_core::clock::Instant;

use crate::convert::{rt, with};
use crate::{loading, save};

/// The files of `storage` and the file dialogs of this platform.
#[cfg_attr(target_arch = "wasm32", path = "application_web.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "application_desktop.rs")]
mod platform;

use platform::{entries, file_len, locked, read_text, remove_file, write_text};

const FILE_LIMIT: usize = 1024 * 1024;
const STORAGE_QUOTA: u64 = 32 * FILE_LIMIT as u64;
const STORAGE_COUNT: usize = 256;
/// Plain data a computation takes and returns, each way.
const COMPUTE_DATA: usize = 16 * FILE_LIMIT;
const COMPUTE_SOURCE: usize = FILE_LIMIT;

/// What one `jobs.compute` may use.
#[derive(Clone, Copy)]
struct ComputeLimits {
    time: Duration,
    memory: usize,
}

impl ComputeLimits {
    /// `{ time_limit = seconds, memory_limit = MiB }`.
    fn read(options: Option<mlua::Table>) -> mlua::Result<Self> {
        let mut limits = Self { time: Duration::from_millis(250), memory: 16 * FILE_LIMIT };
        let Some(options) = options else { return Ok(limits) };
        for pair in options.pairs::<String, Value>() {
            let (key, value) = pair?;
            let what = format!("jobs.compute: {key}");
            let number = crate::convert::to_num(&value, &what)?;
            match key.as_str() {
                "time_limit" if (0.001..=60.0).contains(&number) => limits.time = Duration::from_secs_f32(number),
                "time_limit" => return Err(rt("jobs.compute: time_limit must be 0.001 to 60 seconds")),
                "memory_limit" if (1.0..=512.0).contains(&number) => limits.memory = (number * FILE_LIMIT as f32) as usize,
                "memory_limit" => return Err(rt("jobs.compute: memory_limit must be 1 to 512 MiB")),
                _ => return Err(rt(format!("jobs.compute: unknown option '{key}' (expected time_limit or memory_limit)"))),
            }
        }
        Ok(limits)
    }
}

#[derive(Clone, Default)]
pub(crate) struct Settings {
    pub native_dialogs: bool,
    pub http_hosts: Vec<String>,
    /// Only this computer is reached: checks and tests give the same result without a network.
    pub offline: bool,
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let jobs: mlua::Table = globals.get("jobs")?;
    jobs.set(
        "compute",
        lua.create_function(|lua, (source, input, options): (String, Value, Option<mlua::Table>)| {
            let limits = ComputeLimits::read(options)?;
            if source.len() > COMPUTE_SOURCE {
                return Err(rt("jobs.compute: source is larger than 1 MiB"));
            }
            let input = save::to_json_for(&input, "jobs.compute input", "send")?;
            if serde_json::to_vec(&input).map_err(|error| rt(error.to_string()))?.len() > COMPUTE_DATA {
                return Err(rt("jobs.compute: input is larger than 16 MiB"));
            }
            loading::service(lua, "compute", move |cancel| compute(&source, &input, limits, cancel).map_err(|error| error.to_string()))
        })?,
    )?;
    jobs.set("fetch", lua.create_function(crate::http::fetch)?)?;

    crate::http::install(lua, &globals)?;

    let storage = lua.create_table()?;
    storage.set(
        "read_text",
        lua.create_function(|lua, name: String| {
            let (root, name) = (storage_root(lua)?, storage_name(&name)?);
            loading::service(lua, "storage", move |_| {
                locked(&root, || {
                    let path = root.join(&name);
                    if file_len(&path)?.is_none() {
                        return Ok(Json::Null);
                    }
                    read_text(&path).map(Json::String)
                })
            })
        })?,
    )?;
    storage.set(
        "write_text",
        lua.create_function(|lua, (name, text): (String, String)| {
            let (root, name) = (storage_root(lua)?, storage_name(&name)?);
            if text.len() > FILE_LIMIT {
                return Err(rt("storage.write_text: text is larger than 1 MiB"));
            }
            loading::service(lua, "storage", move |cancel| {
                locked(&root, || {
                    let path = root.join(&name);
                    let previous = file_len(&path)?;
                    let entries = entries(&root)?;
                    let total: u64 = entries.iter().map(|(_, size)| size).sum();
                    if total.saturating_sub(previous.unwrap_or(0)) + text.len() as u64 > STORAGE_QUOTA
                        || (previous.is_none() && entries.len() >= STORAGE_COUNT)
                    {
                        return Err("storage quota exceeded (32 MiB or 256 files)".into());
                    }
                    write_text(&path, &text, &cancel)?;
                    Ok(Json::Bool(true))
                })
            })
        })?,
    )?;
    storage.set(
        "remove",
        lua.create_function(|lua, name: String| {
            let (root, name) = (storage_root(lua)?, storage_name(&name)?);
            loading::service(lua, "storage", move |cancel| {
                locked(&root, || {
                    let path = root.join(&name);
                    if file_len(&path)?.is_none() {
                        return Ok(Json::Bool(false));
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return Err("cancelled".into());
                    }
                    remove_file(&path)?;
                    Ok(Json::Bool(true))
                })
            })
        })?,
    )?;
    storage.set(
        "list",
        lua.create_function(|lua, ()| {
            let root = storage_root(lua)?;
            loading::service(lua, "storage", move |_| {
                locked(&root, || Ok(json!(entries(&root)?.into_iter().map(|(name, _)| name).collect::<Vec<_>>())))
            })
        })?,
    )?;
    globals.set("storage", storage)?;

    let dialogs = lua.create_table()?;
    dialogs.set(
        "open_text",
        lua.create_function(|lua, title: Option<String>| {
            begin_dialog(lua)?;
            platform::open_dialog(lua, dialog_title(title, "Open text")?)
        })?,
    )?;
    dialogs.set(
        "save_text",
        lua.create_function(|lua, (text, title): (String, Option<String>)| {
            if text.len() > FILE_LIMIT {
                return Err(rt("dialogs.save_text: text is larger than 1 MiB"));
            }
            begin_dialog(lua)?;
            platform::save_dialog(lua, text, dialog_title(title, "Save text")?)
        })?,
    )?;
    globals.set("dialogs", dialogs)
}

fn compute(source: &str, input: &Json, limits: ComputeLimits, cancel: Arc<AtomicBool>) -> mlua::Result<Json> {
    let lua = Lua::new();
    lua.set_memory_limit(limits.memory)?;
    let globals = lua.globals();
    for name in ["os", "debug", "require", "loadstring", "print"] {
        globals.set(name, Value::Nil)?;
    }
    lua.sandbox(true)?;
    let deadline = Instant::now() + limits.time;
    lua.set_interrupt(move |_| {
        if cancel.load(Ordering::Relaxed) {
            Err(rt("jobs.compute: cancelled"))
        } else if Instant::now() >= deadline {
            Err(rt("jobs.compute: time budget exceeded"))
        } else {
            Ok(VmState::Continue)
        }
    });
    let input = save::json_to_lua(&lua, input)?;
    let result = lua.load(source).set_name("=jobs.compute").call::<Value>(input)?;
    let result = save::to_json_for(&result, "jobs.compute output", "return")?;
    if serde_json::to_vec(&result).map_err(|error| rt(error.to_string()))?.len() > COMPUTE_DATA {
        return Err(rt("jobs.compute: output is larger than 16 MiB"));
    }
    Ok(result)
}

fn storage_root(lua: &Lua) -> mlua::Result<PathBuf> {
    if let Some(storage) = lua.app_data_ref::<save::IsolatedStorage>() {
        return Ok(storage.0.clone());
    }
    let save_path = lua.app_data_ref::<save::SavePath>().and_then(|path| path.0.clone());
    save_path
        .as_deref()
        .and_then(Path::parent)
        .map(|parent| parent.join("storage"))
        .ok_or_else(|| rt("storage is available when a game has a persistent save directory"))
}

fn storage_name(name: &str) -> mlua::Result<String> {
    if name.is_empty() || name.len() > 80 || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
        return Err(rt("storage name must be 1–80 letters, digits, underscores or hyphens"));
    }
    Ok(format!("item-{}", name.to_ascii_lowercase()))
}

/// A dialog follows an act of the player. A browser insists on it too.
fn begin_dialog(lua: &Lua) -> mlua::Result<()> {
    if !lua.app_data_ref::<Settings>().is_some_and(|settings| settings.native_dialogs) {
        return Err(rt("dialogs require the windowed player"));
    }
    let active = with(lua, |world| {
        let input = &world.input;
        Ok(input.frame_mouse_released(spark_core::MouseButton::Left)
            || input.frame_pressed(spark_core::Key::Enter)
            || input.frame_pressed(spark_core::Key::Space))
    })?;
    if !active {
        return Err(rt("open the file dialog from a click or an Enter/Space press"));
    }
    Ok(())
}

fn dialog_title(title: Option<String>, default: &str) -> mlua::Result<String> {
    let title = title.unwrap_or_else(|| default.into());
    if title.len() > 120 || title.chars().any(char::is_control) {
        return Err(rt("dialog title must be at most 120 bytes with no control characters"));
    }
    Ok(title)
}

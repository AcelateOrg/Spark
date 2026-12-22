//! Bounded desktop services that run in the asset loader's worker pool.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mlua::{Lua, Value, VmState};
use serde_json::{Value as Json, json};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::convert::{rt, with};
use crate::{loading, save};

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
    jobs.set(
        "fetch",
        lua.create_function(|lua, url: String| {
            let uri = allowed_uri(lua, &url)?;
            loading::service(lua, "https", move |_| fetch(uri))
        })?,
    )?;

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
                    let entries = storage_entries(&root)?;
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
                    std::fs::remove_file(path).map_err(|error| error.to_string())?;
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
                locked(&root, || Ok(json!(storage_entries(&root)?.into_iter().map(|(name, _)| name).collect::<Vec<_>>())))
            })
        })?,
    )?;
    globals.set("storage", storage)?;

    let dialogs = lua.create_table()?;
    dialogs.set(
        "open_text",
        lua.create_function(|lua, title: Option<String>| {
            let permit = begin_dialog(lua)?;
            let dialog = dialog(title, "Open text")?;
            loading::service(lua, "dialog", move |cancel| {
                let _permit = permit;
                let Some(path) = dialog.pick_file() else { return Ok(Json::Null) };
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Json::Null);
                }
                Ok(json!({"name": path.file_name().unwrap_or_default().to_string_lossy(), "text": read_text(&path)?}))
            })
        })?,
    )?;
    dialogs.set(
        "save_text",
        lua.create_function(|lua, (text, title): (String, Option<String>)| {
            if text.len() > FILE_LIMIT {
                return Err(rt("dialogs.save_text: text is larger than 1 MiB"));
            }
            let permit = begin_dialog(lua)?;
            let dialog = dialog(title, "Save text")?;
            loading::service(lua, "dialog", move |cancel| {
                let _permit = permit;
                let Some(path) = dialog.save_file() else { return Ok(Json::Bool(false)) };
                write_text(&path, &text, &cancel)?;
                Ok(Json::Bool(true))
            })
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

fn allowed_uri(lua: &Lua, url: &str) -> mlua::Result<Uri> {
    if url.len() > 4096 {
        return Err(rt("jobs.fetch: URL is longer than 4096 bytes"));
    }
    let uri: Uri = url.parse().map_err(|_| rt("jobs.fetch: invalid HTTPS URL"))?;
    let host = uri.host().ok_or_else(|| rt("jobs.fetch: missing hostname"))?;
    let authority = uri.authority().map(|a| a.as_str()).unwrap_or_default();
    if uri.scheme_str() != Some("https") || !(authority == host || authority == format!("{host}:443")) {
        return Err(rt("jobs.fetch: use HTTPS on port 443 without URL credentials"));
    }
    if !lua.app_data_ref::<Settings>().is_some_and(|settings| settings.http_hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(host)))
    {
        return Err(rt(format!("jobs.fetch: '{host}' is not in game.toml http_hosts")));
    }
    Ok(uri)
}

#[derive(Debug)]
struct PublicResolver;

impl Resolver for PublicResolver {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addresses = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addresses.iter().any(|address| !public_ip(address.ip())) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(addresses)
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, ..)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a) && !matches!((a, b), (0x2001, 0..=0x1ff | 0xdb8) | (0x2002 | 0x3fff, _))
        }
    }
}

#[allow(deprecated)] // ring's TLS provider avoids an additional CMake toolchain for desktop exports.
fn fetch(uri: Uri) -> Result<Json, String> {
    let tls =
        ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider())).build();
    let config = Config::builder()
        .tls_config(tls)
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(10)))
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), PublicResolver);
    let response = agent.get(uri).call().map_err(|error| format!("HTTPS request failed: {error}"))?;
    let status = response.status().as_u16();
    let data = response.into_body().with_config().limit(FILE_LIMIT as u64).read_to_vec().map_err(|error| error.to_string())?;
    let text = String::from_utf8(data).map_err(|_| "response body is not UTF-8".to_string())?;
    Ok(json!({"status": status, "text": text}))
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

fn locked(root: &Path, operation: impl FnOnce() -> Result<Json, String>) -> Result<Json, String> {
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    if !root.symlink_metadata().map_err(|error| error.to_string())?.is_dir() {
        return Err("storage folder is not a real directory".into());
    }
    let path = root.join("storage.lock");
    file_len(&path)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).map_err(|error| error.to_string())?;
    lock.lock().map_err(|error| error.to_string())?;
    operation()
}

fn storage_entries(root: &Path) -> Result<Vec<(String, u64)>, String> {
    let mut list = Vec::new();
    for item in root.read_dir().map_err(|error| error.to_string())? {
        let item = item.map_err(|error| error.to_string())?;
        let file_name = item.file_name();
        if let Some(name) = file_name.to_str().and_then(|name| name.strip_prefix("item-"))
            && let Some(size) = file_len(&item.path())?
        {
            list.push((name.to_owned(), size));
        }
    }
    list.sort();
    Ok(list)
}

fn file_len(path: &Path) -> Result<Option<u64>, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
        Ok(_) => Err("expected a regular file".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    if file_len(path)?.is_some_and(|size| size > FILE_LIMIT as u64) {
        return Err("file is larger than 1 MiB".into());
    }
    let mut data = Vec::new();
    File::open(path).and_then(|file| file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut data)).map_err(|error| error.to_string())?;
    if data.len() > FILE_LIMIT {
        return Err("file is larger than 1 MiB".into());
    }
    String::from_utf8(data).map_err(|_| "file is not UTF-8".into())
}

fn write_text(path: &Path, text: &str, cancel: &AtomicBool) -> Result<(), String> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    file_len(path)?;
    let parent = path.parent().ok_or("missing output folder")?;
    let temp = parent.join(format!(".spark-write-{}-{}.tmp", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|error| error.to_string())?;
    let result = file.write_all(text.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    let result = result
        .and_then(|_| if cancel.load(Ordering::Relaxed) { Err(std::io::Error::other("cancelled")) } else { std::fs::rename(&temp, path) });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|error| error.to_string())
}

static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

struct DialogPermit;

impl Drop for DialogPermit {
    fn drop(&mut self) {
        DIALOG_OPEN.store(false, Ordering::Release);
    }
}

fn begin_dialog(lua: &Lua) -> mlua::Result<DialogPermit> {
    if !lua.app_data_ref::<Settings>().is_some_and(|settings| settings.native_dialogs) {
        return Err(rt("dialogs require the native windowed runner"));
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
    if DIALOG_OPEN.swap(true, Ordering::AcqRel) {
        return Err(rt("a file dialog is already open"));
    }
    Ok(DialogPermit)
}

fn dialog(title: Option<String>, default: &str) -> mlua::Result<rfd::FileDialog> {
    let title = title.as_deref().unwrap_or(default);
    if title.len() > 120 || title.chars().any(char::is_control) {
        return Err(rt("dialog title must be at most 120 bytes with no control characters"));
    }
    Ok(rfd::FileDialog::new().set_title(title).add_filter("Text", &["txt", "csv", "json", "md"]))
}

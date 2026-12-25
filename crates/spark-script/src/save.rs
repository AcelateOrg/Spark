//! `save` global: tiny persistent key/value storage (JSON file in the user's data folder).
//!
//! ```lua
//! save.set("best", 42)
//! local best = save.get("best", 0)
//! ```

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

use mlua::{Lua, Table, Value};
use serde_json::{Map, Number, Value as Json};
use spark_core::file_tx::{self, Revision, SaveError};

use crate::convert::*;

/// Where the save file lives (`None` = in memory only, e.g. headless runs). Set by `ScriptGame`.
#[derive(Clone, Default)]
pub(crate) struct SavePath(pub Option<PathBuf>);

/// Only JSON crosses the VM boundary. Never transfer a disk-backed slot, writer or Lua value.
#[derive(Clone, Default)]
pub(crate) struct MemorySave(Map<String, Json>);

pub(crate) fn take_memory(lua: &Lua) -> Option<MemorySave> {
    let mut store = lua.app_data_mut::<Store>()?;
    if store.path.is_some() {
        return None;
    }
    Some(MemorySave(std::mem::take(store.data.get_mut())))
}

/// An explicit CLI file gets its own storage directory, even when two slots share a parent.
#[derive(Clone)]
pub(crate) struct IsolatedStorage(pub PathBuf);

pub(crate) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(crate) struct Store {
    path: Option<PathBuf>,
    data: RefCell<Map<String, Json>>,
    migrating: Rc<Cell<bool>>,
    /// Unreadable, newer than this game, or changed by another writer: never overwrite it in this run.
    unreadable: RefCell<Option<String>>,
    /// Changed since the last write. `save.set` in a loop costs one write per frame, not per call.
    dirty: std::cell::Cell<bool>,
    /// After a failed end-of-frame write: do not try again before this time.
    retry_at: std::cell::Cell<Option<spark_core::clock::Instant>>,
    /// Writes the file off the frame thread (a durable write can take long on a busy disk).
    writer: Writer,
}

impl Drop for Store {
    fn drop(&mut self) {
        if let Err(e) = self.flush_now() {
            log::error!("{e}");
        }
        self.writer.stop();
    }
}

/// What the writer thread and the game share.
#[derive(Default)]
struct Shared {
    /// The newest text to write and its number; an older one that was not written yet is replaced (only the last
    /// state of the save matters).
    next: Option<(PathBuf, String, u64)>,
    /// Number of the last text that was written, or that failed.
    done: u64,
    /// Exact bytes loaded or last committed by this writer. None means the slot must not exist.
    revision: Option<Revision>,
    /// Transient failures are taken by the game. A revision conflict permanently blocks queued jobs.
    failed: Option<SaveError>,
    quit: bool,
}

/// One thread per save file, started by the first write.
#[derive(Default)]
struct Writer {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Number of the last text handed to the thread.
    sent: std::cell::Cell<u64>,
}

impl Writer {
    /// Hands `text` to the thread; returns its number.
    fn send(&mut self, path: PathBuf, text: String) -> u64 {
        if self.thread.is_none() {
            let shared = self.shared.clone();
            self.thread = std::thread::Builder::new().name("spark save".into()).spawn(move || write_loop(&shared)).ok();
        }
        let n = self.sent.get() + 1;
        self.sent.set(n);
        if self.thread.is_none() {
            // No thread (the system refused one): write here.
            write_job(&self.shared.0, &path, &text, n);
            return n;
        }
        let (m, cv) = &*self.shared;
        lock(m).next = Some((path, text, n));
        cv.notify_all();
        n
    }

    /// Waits until text `n` is written (or failed).
    fn wait(&self, n: u64) {
        let (m, cv) = &*self.shared;
        let mut s = lock(m);
        while s.done < n && self.thread.is_some() {
            s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn stop(&mut self) {
        let (m, cv) = &*self.shared;
        lock(m).quit = true;
        cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lock(m: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Only one writer runs at a time. Pick the revision when the job starts, not when it is queued:
/// frames may be coalesced, or a previous write may still be in flight. Never hold the frame lock during I/O.
fn write_job(m: &Mutex<Shared>, path: &Path, text: &str, n: u64) {
    let expected = {
        let mut s = lock(m);
        if matches!(s.failed, Some(SaveError::Conflict { .. })) {
            s.done = n;
            return;
        }
        s.revision
    };
    let written = write_atomic(path, expected, text.as_bytes());
    let mut s = lock(m);
    s.done = n;
    match written {
        Ok(revision) => {
            s.revision = Some(revision);
            s.failed = None;
        }
        Err(e) => s.failed = Some(e),
    }
}

fn write_loop(shared: &(Mutex<Shared>, Condvar)) {
    let (m, cv) = shared;
    loop {
        let (path, text, n) = {
            let mut s = lock(m);
            loop {
                if let Some(job) = s.next.take() {
                    break job;
                }
                if s.quit {
                    return;
                }
                s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        write_job(m, &path, &text, n);
        cv.notify_all();
    }
}

impl Store {
    /// `memory` is what the store holds without a file.
    pub(crate) fn open(path: Option<PathBuf>, memory: Map<String, Json>) -> Self {
        let (data, revision, unreadable) = match path.as_deref().map(load_slot) {
            Some(Err(e)) => {
                log::error!("{e}");
                (Map::new(), None, Some(e))
            }
            Some(Ok((m, revision))) => (m, revision, None),
            None => (memory, None, None),
        };
        let writer = Writer::default();
        lock(&writer.shared.0).revision = revision;
        Self {
            path,
            data: RefCell::new(data),
            migrating: Default::default(),
            unreadable: RefCell::new(unreadable),
            dirty: Default::default(),
            retry_at: Default::default(),
            writer,
        }
    }

    pub(crate) fn data(&self, what: &str) -> LuaResult<std::cell::RefMut<'_, Map<String, Json>>> {
        crate::convert::try_mut(&self.data, what)
    }

    pub(crate) fn changed(&self) {
        self.dirty.set(true);
    }

    fn writer_error(&self) -> Option<String> {
        let mut s = lock(&self.writer.shared.0);
        if let Some(SaveError::Conflict { path, .. }) = &s.failed {
            let msg = format!("save: conflict: '{}' changed on disk; this game's changes are kept in memory only", path.display());
            *self.unreadable.borrow_mut() = Some(msg.clone());
            return Some(msg);
        }
        s.failed.take().map(|e| format!("save: {e}"))
    }

    /// End of frame: transient failures (disk full, file locked by an antivirus...) are retried
    /// after [`RETRY`]. A conflict never retries against another instance's progress.
    pub(crate) fn flush_frame(&mut self) {
        if self.unreadable.borrow().is_some() {
            return;
        }
        if let Some(e) = self.writer_error() {
            self.dirty.set(true);
            if self.unreadable.borrow().is_some() {
                log::error!("{e}");
                return;
            }
            log::error!("{e} (retrying in {} s; the data is kept in memory)", RETRY.as_secs());
            self.retry_at.set(Some(spark_core::clock::Instant::now() + RETRY));
        }
        if self.retry_at.get().is_some_and(|t| spark_core::clock::Instant::now() < t) {
            return;
        }
        match prepare(self) {
            Ok(Some((path, text))) => {
                self.writer.send(path, text);
                self.retry_at.set(None);
            }
            Ok(None) => {}
            Err(e) => {
                log::error!("{e} (retrying in {} s; the data is kept in memory)", RETRY.as_secs());
                self.retry_at.set(Some(spark_core::clock::Instant::now() + RETRY));
            }
        }
    }

    /// Writes the changed data now and waits for the disk. A failed write is an error (and the data stays changed).
    pub(crate) fn flush_now(&mut self) -> Result<(), String> {
        if let Some((path, text)) = prepare(self)? {
            self.writer.send(path, text);
        }
        self.writer.wait(self.writer.sent.get());
        match self.writer_error() {
            Some(e) => {
                self.dirty.set(true);
                Err(e)
            }
            None => Ok(()),
        }
    }
}

/// `%APPDATA%/SparkGames/<game>/save.json` (Windows), `~/Library/Application Support/SparkGames/<game>/save.json`
/// (macOS) or `$XDG_DATA_HOME` / `~/.local/share/SparkGames/<game>/save.json` (Linux).
pub fn default_save_path(game: &str) -> Option<PathBuf> {
    spark_core::paths::game_dir(game).map(|d| d.join("save.json"))
}

/// The stored values. `Err` when the file is there but cannot be read (no permission, locked by another program): the
/// game runs with an empty store that is never written, so the player's progress stays on disk.
fn load_slot(path: &Path) -> Result<(Map<String, Json>, Option<Revision>), String> {
    let mut bytes = file_tx::read_optional(path);
    // An antivirus or a cloud client holds the file for a moment.
    for _ in 0..10 {
        match &bytes {
            Err(e) if e.kind() != std::io::ErrorKind::InvalidInput => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => break,
        }
        bytes = file_tx::read_optional(path);
    }
    let bytes = match bytes {
        Ok(Some(b)) => b,
        Ok(None) => return Ok((Map::new(), None)),
        Err(e) => return Err(format!("save: cannot read '{}': {e}; it is kept as it is and nothing is saved in this run", path.display())),
    };
    // Never re-read the path for the baseline: a different instance may already have saved.
    let revision = Some(Revision::of(&bytes));
    match serde_json::from_slice::<Json>(&bytes) {
        Ok(Json::Object(m)) => Ok((m, revision)),
        _ => {
            // Keep the damaged file for recovery instead of overwriting it with the next save.
            // Reserve the recovery copy atomically; never overwrite a sibling, even if a different
            // game process is recovering a slot at the same time. Keep the source until the next save.
            let bak = backup(path, &bytes)
                .map_err(|e| format!("save: '{}' is damaged and cannot be backed up: {e}; nothing is saved in this run", path.display()))?;
            log::warn!("save file '{}' is damaged; backed up to '{}', starting fresh", path.display(), bak.display());
            Ok((Map::new(), revision))
        }
    }
}

fn backup(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    for n in 1..=999 {
        let bak = if n == 1 { sibling(path, ".bak") } else { sibling(path, &format!(".bak{n}")) };
        if cfg!(target_arch = "wasm32") {
            if spark_core::web_disk::size(&bak).is_some() {
                continue;
            }
            spark_core::web_disk::write(&bak, bytes);
            return Ok(bak);
        }
        match std::fs::File::create_new(&bak) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                return Ok(bak);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no unused backup name"))
}

/// Marks the store changed; the file is written by [`flush`] (end of frame) or on exit.
fn persist(store: &Store) -> LuaResult<()> {
    store.dirty.set(true);
    Ok(())
}

/// `save.flush()`: writes the save file now if something changed and waits for it. A failed write is an error here.
pub(crate) fn flush(lua: &Lua) -> LuaResult<()> {
    if lua.app_data_ref::<Store>().is_some_and(|s| s.migrating.get()) {
        return Err(rt("save.flush: cannot flush during save.migrate"));
    }
    match lua.app_data_mut::<Store>() {
        Some(mut s) => s.flush_now().map_err(rt),
        None => Ok(()),
    }
}

/// End of frame: the changed data goes to the writer thread (see [`Store::flush_frame`]).
pub(crate) fn flush_frame(lua: &Lua) {
    if let Some(mut s) = lua.app_data_mut::<Store>() {
        s.flush_frame();
    }
}

const RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// The text to write when the data changed (`None` = nothing to write); clears `dirty`. An unreadable save file is
/// never written over: that is an error and the data stays changed.
fn prepare(store: &Store) -> Result<Option<(PathBuf, String)>, String> {
    if !store.dirty.get() {
        return Ok(None);
    }
    let Some(path) = &store.path else {
        store.dirty.set(false);
        return Ok(None);
    };
    if let Some(e) = store.unreadable.borrow().clone() {
        return Err(e);
    }
    let text = serde_json::to_string_pretty(&*store.data.borrow()).map_err(|e| e.to_string())?;
    store.dirty.set(false);
    Ok(Some((path.clone(), text)))
}

/// Atomic and durable: temp file, fsync, rename (then fsync of the folder on Unix), so a crash or power loss
/// leaves either the old or the new save, never a torn one.
fn write_atomic(path: &Path, expected: Option<Revision>, bytes: &[u8]) -> Result<Revision, SaveError> {
    let revision = file_tx::save(path, expected, bytes)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        // Makes the rename itself durable.
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(revision)
}

/// Most values one `save.set` may store (a table that shares sub-tables would otherwise blow up).
const MAX_VALUES: usize = 100_000;

/// Converts a Luau value; `path` holds the tables being converted (cycle detection), `budget` counts values.
fn to_json(v: &Value, what: &str) -> LuaResult<Json> {
    to_json_inner(v, what, "save", &mut Vec::new(), &mut 0)
}

/// [`to_json`] for another use (`verb` in the errors: "cannot send a function").
pub(crate) fn to_json_for(v: &Value, what: &str, verb: &str) -> LuaResult<Json> {
    to_json_inner(v, what, verb, &mut Vec::new(), &mut 0)
}

/// [`to_lua`] for other users of the same encoding (network messages).
pub(crate) fn json_to_lua(lua: &Lua, j: &Json) -> LuaResult<Value> {
    to_lua(lua, j)
}

fn to_json_inner(v: &Value, what: &str, verb: &str, path: &mut Vec<*const std::ffi::c_void>, budget: &mut usize) -> LuaResult<Json> {
    *budget += 1;
    if *budget > MAX_VALUES {
        return Err(rt(format!("{what}: too much data (more than {MAX_VALUES} values); {verb} less, or store ids instead of copies")));
    }
    if path.len() > 64 {
        return Err(rt(format!("{what}: tables are nested more than 64 levels deep")));
    }
    Ok(match v {
        Value::Nil => Json::Null,
        Value::Boolean(b) => Json::Bool(*b),
        Value::Integer(i) => Json::Number((*i).into()),
        Value::Number(n) => {
            if n.fract() == 0.0 && n.abs() < 9.0e15 {
                Json::Number((*n as i64).into())
            } else {
                Json::Number(Number::from_f64(*n).ok_or_else(|| rt(format!("{what}: cannot {verb} NaN / infinity")))?)
            }
        }
        Value::String(s) => text_to_json(s),
        Value::Vector(v) => {
            if !(v.x().is_finite() && v.y().is_finite() && v.z().is_finite()) {
                return Err(rt(format!("{what}: cannot {verb} NaN / infinity (in a vector)")));
            }
            let mut m = Map::new();
            m.insert("$vec".into(), Json::Array(vec![v.x().into(), v.y().into(), v.z().into()]));
            Json::Object(m)
        }
        Value::Table(t) => {
            let ptr = t.to_pointer();
            if path.contains(&ptr) {
                return Err(rt(format!("{what}: a table contains itself (cycle); cannot {verb} cycles")));
            }
            path.push(ptr);
            let r = table_to_json(t, what, verb, path, budget);
            path.pop();
            r?
        }
        other => {
            return Err(rt(format!(
                "{what}: cannot {verb} a {} (only numbers, strings, booleans, vectors and tables of them)",
                other.type_name()
            )));
        }
    })
}

/// Key of a table stored as `[[key, value], ...]`.
const PAIRS: &str = "$pairs";
/// Key of a string that is not UTF-8 (`buffer.tostring`, `string.pack`), stored as hexadecimal digits.
const BYTES: &str = "$bytes";

/// JSON text is UTF-8 and a Luau string is any bytes: the others keep every byte in a marked object.
fn text_to_json(s: &mlua::LuaString) -> Json {
    match s.to_str() {
        Ok(text) => Json::String(text.to_owned()),
        Err(_) => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let hex = s.as_bytes().iter().flat_map(|b| [HEX[usize::from(b >> 4)] as char, HEX[usize::from(b & 15)] as char]).collect();
            Json::Object(Map::from_iter([(BYTES.to_string(), Json::String(hex))]))
        }
    }
}

/// The bytes of a [`BYTES`] object; `None` for text that this encoding never writes.
fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    rest.is_empty().then(|| pairs.iter().map(|[a, b]| Some(digit(*a)? << 4 | digit(*b)?)).collect::<Option<_>>()).flatten()
}

fn table_to_json(t: &Table, what: &str, verb: &str, path: &mut Vec<*const std::ffi::c_void>, budget: &mut usize) -> LuaResult<Json> {
    let len = t.raw_len();
    let mut count = 0usize;
    for pair in t.clone().pairs::<Value, Value>() {
        pair?;
        count += 1;
    }
    if len > 0 && count == len {
        let mut a = Vec::with_capacity(len);
        for i in 1..=len {
            a.push(to_json_inner(&t.raw_get::<Value>(i)?, what, verb, path, budget)?);
        }
        return Ok(Json::Array(a));
    }
    let mut m = Map::new();
    let mut pairs = Vec::new();
    // Set by a key that JSON text cannot hold: a number, or a string that is not UTF-8.
    let mut numbers = false;
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, val) = pair?;
        let val = to_json_inner(&val, what, verb, path, budget)?;
        match &k {
            Value::String(s) => match text_to_json(s) {
                Json::String(key) => {
                    pairs.push((Json::String(key.clone()), val.clone()));
                    m.insert(key, val);
                }
                bytes => {
                    numbers = true;
                    pairs.push((bytes, val));
                }
            },
            Value::Integer(_) | Value::Number(_) => {
                numbers = true;
                pairs.push((to_json_inner(&k, what, verb, path, budget)?, val));
            }
            _ => return Err(rt(format!("{what}: table keys must be strings or numbers, got {}", k.type_name()))),
        }
    }
    // JSON has text keys only: a table with numbers as keys (or one that looks like our own marks) is a list of pairs.
    let marked = m.len() == 1 && ["$vec", PAIRS, BYTES].iter().any(|mark| m.contains_key(*mark));
    if numbers || marked {
        let list = pairs.into_iter().map(|(k, v)| Json::Array(vec![k, v])).collect();
        return Ok(Json::Object(Map::from_iter([(PAIRS.to_string(), Json::Array(list))])));
    }
    Ok(Json::Object(m))
}

fn to_lua(lua: &Lua, j: &Json) -> LuaResult<Value> {
    Ok(match j {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) if i.unsigned_abs() < (1 << 53) => Value::Number(i as f64),
            _ => Value::Number(n.as_f64().unwrap_or(0.0)),
        },
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, v) in a.iter().enumerate() {
                t.raw_set(i + 1, to_lua(lua, v)?)?;
            }
            Value::Table(t)
        }
        Json::Object(m) => {
            if let (1, Some(Json::Array(v))) = (m.len(), m.get("$vec")) {
                let c = |i: usize| v.get(i).and_then(Json::as_f64).unwrap_or(0.0) as f32;
                return Ok(Value::Vector(mlua::Vector::new(c(0), c(1), c(2))));
            }
            if let (1, Some(Json::String(hex))) = (m.len(), m.get(BYTES))
                && let Some(bytes) = hex_bytes(hex)
            {
                return Ok(Value::String(lua.create_string(bytes)?));
            }
            let t = lua.create_table()?;
            if let (1, Some(Json::Array(list))) = (m.len(), m.get(PAIRS)) {
                for pair in list {
                    if let Some([k, v]) = pair.as_array().map(Vec::as_slice)
                        && !k.is_null()
                    {
                        t.raw_set(to_lua(lua, k)?, to_lua(lua, v)?)?;
                    }
                }
                return Ok(Value::Table(t));
            }
            for (k, v) in m {
                t.raw_set(k.as_str(), to_lua(lua, v)?)?;
            }
            Value::Table(t)
        }
    })
}

/// The save's data version (`save.migrate`), kept in the file next to the game's keys. Not a game key: `keys`, `clear`
/// and `get` do not see it, and a game cannot set it.
const VERSION_KEY: &str = "$version";

fn check_key(key: &str, what: &str) -> LuaResult<()> {
    if key == VERSION_KEY {
        return Err(rt(format!("{what}: '{VERSION_KEY}' is reserved for the save version (see save.migrate)")));
    }
    Ok(())
}

fn stored_version(data: &Map<String, Json>) -> u64 {
    data.get(VERSION_KEY).and_then(Json::as_u64).unwrap_or(0)
}

/// `save.migrate(target, steps)`: brings the data from its stored version up to `target`, one step at a time
/// (`steps[v]` turns version v - 1 into v). All or nothing: a failing step leaves the data and its version as they were.
fn migrate(lua: &Lua, target: u64, steps: &Table) -> LuaResult<u64> {
    // Drop the Lua app-data borrow before executing arbitrary callbacks. Reset on every exit path.
    struct Migration(Rc<Cell<bool>>);
    impl Drop for Migration {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
    let guard = Migration(writable(lua)?.migrating.clone());
    guard.0.set(true);
    let (from, mut data) = {
        let s = store(lua)?;
        let d = s.data.borrow();
        (stored_version(&d), d.clone())
    };
    if from > target {
        let e = format!(
            "save: the save file is data version {from}, newer than this game's {target}; it is kept as it is and nothing \
             is saved in this run (update the game)"
        );
        *crate::convert::try_mut(&store(lua)?.unreadable, "save")? = Some(e.clone());
        return Err(rt(format!("save.migrate: {e}")));
    }
    if from == target {
        return Ok(from);
    }
    data.remove(VERSION_KEY);
    for v in from + 1..=target {
        let step: Value = steps.raw_get(v)?;
        let Value::Function(f) = step else {
            return Err(rt(format!("save.migrate: no step for version {v} (steps[{v}] must turn version {} into {v})", v - 1)));
        };
        let table = lua.create_table()?;
        for (k, j) in &data {
            table.raw_set(k.as_str(), to_lua(lua, j)?)?;
        }
        let out: Value =
            crate::debugger::call(lua, &f, table.clone()).map_err(|e| rt(format!("save.migrate: step to version {v} failed: {e}")))?;
        let result = match out {
            Value::Nil => Value::Table(table),
            Value::Table(t) => Value::Table(t),
            other => return Err(rt(format!("save.migrate: step to version {v} returned a {}, not a table", other.type_name()))),
        };
        data = match to_json(&result, &format!("save.migrate step {v}"))? {
            Json::Object(m) => m,
            _ => return Err(rt(format!("save.migrate: step to version {v} must leave a table with string keys"))),
        };
        data.remove(VERSION_KEY);
    }
    data.insert(VERSION_KEY.to_string(), Json::from(target));
    let s = store(lua)?;
    *crate::convert::try_mut(&s.data, "save")? = data;
    persist(&s)?;
    Ok(target)
}

fn store(lua: &Lua) -> LuaResult<mlua::AppDataRef<'_, Store>> {
    lua.app_data_ref::<Store>().ok_or_else(|| rt("save: storage is not available"))
}

fn writable(lua: &Lua) -> LuaResult<mlua::AppDataRef<'_, Store>> {
    let s = store(lua)?;
    if s.migrating.get() {
        return Err(rt("save: change the supplied table instead of the live store during save.migrate"));
    }
    Ok(s)
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let path = lua.app_data_ref::<SavePath>().map(|p| p.0.clone()).unwrap_or_default();
    let memory = lua.remove_app_data::<MemorySave>().unwrap_or_default().0;
    lua.set_app_data(Store::open(path, memory));

    let save = lua.create_table()?;
    save.set(
        "get",
        lua.create_function(|lua, (key, default): (String, Value)| {
            check_key(&key, "save.get")?;
            let s = store(lua)?;
            let v = s.data.borrow().get(&key).cloned();
            match v {
                Some(j) if !j.is_null() => to_lua(lua, &j),
                _ => Ok(default),
            }
        })?,
    )?;
    save.set(
        "set",
        lua.create_function(|lua, (key, value): (String, Value)| {
            check_key(&key, "save.set")?;
            let j = to_json(&value, &format!("save.set(\"{key}\")"))?;
            let s = writable(lua)?;
            if j.is_null() {
                crate::convert::try_mut(&s.data, "save")?.remove(&key);
            } else {
                crate::convert::try_mut(&s.data, "save")?.insert(key, j);
            }
            persist(&s)
        })?,
    )?;
    save.set("flush", lua.create_function(|lua, ()| flush(lua))?)?;
    save.set("has", lua.create_function(|lua, key: String| Ok(key != VERSION_KEY && store(lua)?.data.borrow().contains_key(&key)))?)?;
    save.set("version", lua.create_function(|lua, ()| Ok(stored_version(&store(lua)?.data.borrow())))?)?;
    save.set(
        "migrate",
        lua.create_function(|lua, (target, steps): (i64, Table)| {
            let target = u64::try_from(target).map_err(|_| rt(format!("save.migrate: the version must be 0 or more, got {target}")))?;
            migrate(lua, target, &steps)
        })?,
    )?;
    save.set(
        "delete",
        lua.create_function(|lua, key: String| {
            check_key(&key, "save.delete")?;
            let s = writable(lua)?;
            let had = crate::convert::try_mut(&s.data, "save")?.remove(&key).is_some();
            persist(&s)?;
            Ok(had)
        })?,
    )?;
    save.set(
        "clear",
        lua.create_function(|lua, ()| {
            let s = writable(lua)?;
            let mut d = crate::convert::try_mut(&s.data, "save")?;
            let version = d.remove(VERSION_KEY);
            d.clear();
            if let Some(v) = version {
                d.insert(VERSION_KEY.to_string(), v);
            }
            drop(d);
            persist(&s)
        })?,
    )?;
    save.set(
        "keys",
        lua.create_function(|lua, ()| Ok(store(lua)?.data.borrow().keys().filter(|k| *k != VERSION_KEY).cloned().collect::<Vec<_>>()))?,
    )?;
    save.set("path", lua.create_function(|lua, ()| Ok(store(lua)?.path.as_ref().map(|p| p.display().to_string())))?)?;
    g.set("save", save)?;
    Ok(())
}

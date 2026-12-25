//! Mods: folders and `.sparkmod` files that add to a finished game or replace files of it.
//!
//! A mod is a folder with a `mod.toml`, or the same folder packed into one file (`spark pack`). Its files are seen as
//! `mods/<id>/...` inside the game; what it keeps under `replace/` stands in for the game's own files. The runner calls
//! [`mount`] once before the game starts; which mods are on and what the game does with them is up to the game.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::vfs::{self, ModFiles, Pack};

/// Describes a mod, at the top of its folder.
pub const MANIFEST: &str = "mod.toml";
/// A packed mod.
pub const EXTENSION: &str = "sparkmod";
/// The script a game loads from a mod.
pub const MAIN: &str = "init.luau";
const MAX_MODS: usize = 1024;
const KEYS: &str = "id, name, version, author, description, requires, load_after";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mod {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// Mods it cannot work without; they are loaded before it.
    pub requires: Vec<String>,
    /// Mods that are loaded before it when they are there.
    pub load_after: Vec<String>,
    /// The player wants it (applies from the next start).
    pub enabled: bool,
    /// Its files are part of this run.
    pub loaded: bool,
    /// Has an `init.luau`.
    pub script: bool,
    /// Why it is not loaded although it is enabled.
    pub problem: Option<String>,
}

struct State {
    mods: Vec<Mod>,
    /// Where the player's choice is kept.
    choice: Option<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State { mods: Vec::new(), choice: None });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The mods found, in the order they are loaded.
pub fn list() -> Vec<Mod> {
    state().mods.clone()
}

/// The folder of a game where a player puts mods.
pub fn folder(game: &str) -> Option<PathBuf> {
    crate::paths::game_dir(game).map(|d| d.join("mods"))
}

/// Turns a mod on or off from the next start. False when there is no such mod.
pub fn enable(id: &str, on: bool) -> Result<bool, String> {
    let mut s = state();
    let Some(m) = s.mods.iter_mut().find(|m| m.id == id) else { return Ok(false) };
    m.enabled = on;
    let off: String = s.mods.iter().filter(|m| !m.enabled).map(|m| format!("{}\n", m.id)).collect();
    if let Some(path) = &s.choice {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, off).map_err(|e| format!("cannot save the choice of mods: {e}"))?;
    }
    Ok(true)
}

/// An id is a folder name and a part of paths in scripts.
fn check_id(id: &str) -> Result<(), String> {
    let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    if id.is_empty() || id.len() > 64 || !id.bytes().all(good) {
        return Err(format!("id must be 1 to 64 small letters, digits, '-' and '_', got \"{id}\""));
    }
    Ok(())
}

/// Reads a `mod.toml`.
pub fn parse(text: &str) -> Result<Mod, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
    let mut m = Mod { enabled: true, ..Mod::default() };
    for (key, value) in &table {
        let string = || value.as_str().map(str::to_string).ok_or_else(|| format!("{key} must be a \"string\""));
        // A line break in a name would write lines of its own into the log and the menu.
        let line = || string().map(|s| s.replace(char::is_control, " ").trim().to_owned());
        let list = || {
            let bad = || format!("{key} must be a list of ids like [\"base\"]");
            let items = value.as_array().ok_or_else(bad)?;
            items.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(bad)).collect::<Result<Vec<_>, _>>()
        };
        match key.as_str() {
            "id" => m.id = string()?,
            "name" => m.name = line()?,
            "version" => m.version = line()?,
            "author" => m.author = line()?,
            "description" => m.description = string()?,
            "requires" => m.requires = list()?,
            "load_after" => m.load_after = list()?,
            _ => return Err(format!("unknown key '{key}' (allowed: {KEYS})")),
        }
    }
    check_id(&m.id)?;
    if m.name.is_empty() {
        m.name = m.id.clone();
    }
    Ok(m)
}

fn open(path: &Path) -> Result<(Mod, ModFiles), String> {
    let files = if path.is_dir() {
        ModFiles::folder(path)
    } else {
        ModFiles::Pack(Pack::open(path)?.ok_or("this is not a packed mod (make one with spark pack)")?)
    };
    let text = files.read(MANIFEST).ok_or_else(|| format!("there is no {MANIFEST}"))??;
    let text = String::from_utf8(text).map_err(|_| format!("{MANIFEST} is not UTF-8 text"))?;
    let mut m = parse(text.trim_start_matches('\u{feff}')).map_err(|e| format!("{MANIFEST}: {e}"))?;
    m.script = files.contains(MAIN);
    Ok((m, files))
}

/// Finds the mods in `folders` and makes the files of the enabled ones part of the game at `root`. `choice` is the file
/// that keeps what the player turned off. A broken mod is reported and left out: it never stops the game.
pub fn mount(root: &Path, folders: &[PathBuf], choice: Option<PathBuf>) {
    let off = choice.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let mut found: BTreeMap<String, (Mod, ModFiles)> = BTreeMap::new();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
            let packed = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION));
            if hidden || !(packed || path.is_dir()) || found.len() >= MAX_MODS {
                continue;
            }
            match open(&path) {
                Ok((mut m, files)) => {
                    m.enabled = !off.lines().any(|l| l == m.id);
                    if found.contains_key(&m.id) {
                        log::warn!("mod '{}' is there twice; '{}' is left out", m.id, path.display());
                    } else {
                        found.insert(m.id.clone(), (m, files));
                    }
                }
                Err(e) => log::warn!("mod '{}': {e}", path.display()),
            }
        }
    }
    let order = order(&found);
    let mut mods: Vec<Mod> = Vec::new();
    for id in order {
        let Some((mut m, files)) = found.remove(&id) else { continue };
        if m.enabled {
            let loaded = |id: &&String| mods.iter().any(|m| m.id == **id && m.loaded);
            match m.requires.iter().find(|id| !loaded(id)) {
                Some(missing) => {
                    log::warn!("mod '{}' needs the mod '{missing}', which is not loaded", m.id);
                    m.problem = Some(format!("needs the mod '{missing}'"));
                }
                None => {
                    vfs::mount_mod(root, &m.id, files);
                    m.loaded = true;
                    log::info!("mod: {} {}", m.name, m.version);
                }
            }
        }
        mods.push(m);
    }
    *state() = State { mods, choice };
}

/// By name, except that a mod comes after the ones it asks for. A circle is broken where it is met.
fn order(found: &BTreeMap<String, (Mod, ModFiles)>) -> Vec<String> {
    fn visit(id: &str, found: &BTreeMap<String, (Mod, ModFiles)>, seen: &mut HashSet<String>, out: &mut Vec<String>) {
        let Some((m, _)) = found.get(id) else { return };
        if !seen.insert(id.to_string()) {
            return;
        }
        for before in m.requires.iter().chain(&m.load_after) {
            visit(before, found, seen, out);
        }
        out.push(id.to_string());
    }
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for id in found.keys() {
        visit(id, found, &mut seen, &mut out);
    }
    out
}

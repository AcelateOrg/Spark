//! Crash reports: what a developer needs to understand a crash on a player's computer, kept for the next start.
//!
//! The runner feeds [`log`] and [`note`] while the game runs and calls [`save`] when it dies. Nothing leaves the
//! computer by itself: a game reads the report with [`last`] and asks the player before it sends anything.

use crate::clock::{SystemTime, UNIX_EPOCH};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Log lines a report ends with.
const LINES: usize = 200;
/// The longest line kept, in bytes.
const LINE: usize = 1000;
/// Notes of one game.
const NOTES: usize = 64;
/// Reports kept on the disk.
const KEPT: usize = 10;

struct Session {
    lines: VecDeque<String>,
    notes: Vec<(String, String)>,
}

static SESSION: Mutex<Session> = Mutex::new(Session { lines: VecDeque::new(), notes: Vec::new() });

fn session() -> MutexGuard<'static, Session> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

fn short(text: &str) -> &str {
    let end = (0..=LINE.min(text.len())).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    &text[..end]
}

/// Remembers a line of the log.
pub fn log(level: log::Level, text: &str) {
    let mut s = session();
    if s.lines.len() == LINES {
        s.lines.pop_front();
    }
    s.lines.push_back(format!("[{level:<5}] {}", short(text)));
}

/// Sets what a report says about `key`: the GPU, the level, the quest. `None` removes it.
pub fn note(key: &str, value: Option<&str>) -> Result<(), String> {
    let mut s = session();
    let at = s.notes.iter().position(|n| n.0 == key);
    match (at, value) {
        (Some(i), Some(v)) => s.notes[i].1 = short(v).to_string(),
        (Some(i), None) => {
            s.notes.remove(i);
        }
        (None, Some(_)) if s.notes.len() >= NOTES => return Err(format!("a report holds at most {NOTES} notes")),
        (None, Some(v)) => s.notes.push((short(key).to_string(), short(v).to_string())),
        (None, None) => {}
    }
    Ok(())
}

/// The text of a report. `stack` may be empty.
pub fn report(message: &str, stack: &str) -> String {
    // A crash can happen while the session is being written: better a short report than none.
    let (notes, lines) = match SESSION.try_lock() {
        Ok(s) => (s.notes.clone(), s.lines.iter().cloned().collect::<Vec<_>>()),
        Err(_) => Default::default(),
    };
    let mut out = format!("Spark {} stopped with an error:\n\n{message}\n\n", env!("CARGO_PKG_VERSION"));
    let system = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let time = now().to_string();
    for (key, value) in [("system", &system), ("unix time", &time)].into_iter().chain(notes.iter().map(|(k, v)| (k.as_str(), v))) {
        out += &format!("{key}: {value}\n");
    }
    if !stack.trim().is_empty() {
        out += &format!("\nCall stack:\n{}\n", stack.trim_end());
    }
    if !lines.is_empty() {
        out += &format!("\nLast lines of the log:\n{}\n", lines.join("\n"));
    }
    without_home(out)
}

/// The home folder is usually the player's name.
fn without_home(text: String) -> String {
    let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    if home.len() < 4 {
        return text;
    }
    text.replace(&home, "~").replace(&home.replace('\\', "/"), "~")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Reports in `dir` as (time, path), newest first.
fn reports(dir: &Path) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let time = e.file_name().to_str()?.strip_prefix("crash-")?.strip_suffix(".log")?.parse().ok()?;
            Some((time, e.path()))
        })
        .collect();
    out.sort_by(|a, b| b.cmp(a));
    out
}

/// Keeps `text` in `dir` for the next start of the game and drops the oldest reports.
pub fn save(dir: &Path, text: &str) -> Option<PathBuf> {
    let path = crate::paths::write_log(&[dir.to_path_buf()], &format!("crash-{}.log", now()), text)?;
    for (_, old) in reports(dir).into_iter().skip(KEPT) {
        let _ = std::fs::remove_file(old);
    }
    Some(path)
}

/// The newest report in `dir`: when it was written (unix time, seconds) and its text.
pub fn last(dir: &Path) -> Option<(u64, String)> {
    reports(dir).into_iter().find_map(|(time, path)| Some((time, std::fs::read_to_string(path).ok()?)))
}

/// Deletes the reports in `dir`.
pub fn clear(dir: &Path) {
    for (_, path) in reports(dir) {
        let _ = std::fs::remove_file(path);
    }
}

//! Watches the project folder: the explorer re-scans and open documents reload when files change on disk
//! (git checkout, an AI agent editing scripts, `spark docs` ...).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use eframe::egui;
use notify::{RecursiveMode, Watcher as _};

/// Folders whose changes do not matter to the editor.
const IGNORED: &[&str] = &[".git", "target", "dist"];

/// What the watcher thread reports.
enum Seen {
    Paths(Vec<PathBuf>),
    /// Events were lost (an error, or the system's buffer overflowed): anything may have changed.
    Lost(String),
}

pub struct Watcher {
    _watcher: notify::RecommendedWatcher,
    events: Receiver<Seen>,
    root: PathBuf,
    /// The same folder as the system had to be asked for it, when its path is too long for the plain way (Windows).
    long: Option<PathBuf>,
}

impl Watcher {
    pub fn new(root: &Path, ctx: &egui::Context) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let seen = match res {
                Ok(event) if event.need_rescan() => Seen::Lost("the system dropped file events".into()),
                Ok(event) if event.kind.is_access() => return,
                Ok(event) => Seen::Paths(event.paths),
                Err(e) => Seen::Lost(e.to_string()),
            };
            if tx.send(seen).is_ok() {
                ctx.request_repaint();
            }
        })
        .map_err(|e| e.to_string())?;
        let mut long = None;
        if let Err(error) = watcher.watch(root, RecursiveMode::Recursive) {
            let full = std::fs::canonicalize(root).ok().filter(|full| full != root).ok_or_else(|| error.to_string())?;
            watcher.watch(&full, RecursiveMode::Recursive).map_err(|e| e.to_string())?;
            long = Some(full);
        }
        Ok(Self { _watcher: watcher, events: rx, root: root.to_path_buf(), long })
    }

    /// Paths changed since the last call (deduplicated, ignored folders removed). After lost events every file of the
    /// project counts as changed, so nothing that changed meanwhile stays unnoticed.
    pub fn changes(&self) -> HashSet<PathBuf> {
        let plain = |path: PathBuf| match self.long.as_ref().and_then(|long| path.strip_prefix(long).ok()) {
            Some(inside) => self.root.join(inside),
            None => path,
        };
        let seen = self.events.try_iter().map(|seen| match seen {
            Seen::Paths(paths) => Seen::Paths(paths.into_iter().map(plain).collect()),
            lost => lost,
        });
        collect(&self.root, seen)
    }
}

fn ignored(root: &Path, p: &Path) -> bool {
    let rel = p.strip_prefix(root).unwrap_or(p);
    rel.components().next().is_some_and(|c| IGNORED.iter().any(|i| c.as_os_str() == *i))
}

fn collect(root: &Path, seen: impl Iterator<Item = Seen>) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    let mut lost = None;
    for s in seen {
        match s {
            Seen::Paths(paths) => out.extend(paths.into_iter().filter(|p| !ignored(root, p))),
            Seen::Lost(why) => lost = Some(why),
        }
    }
    if let Some(why) = lost {
        log::warn!("file watcher: {why}; every file of the project is checked again");
        all_files(root, root, 0, &mut out);
    }
    out
}

/// Every file under `dir` (links are not followed, ignored folders are skipped).
fn all_files(root: &Path, dir: &Path, depth: usize, out: &mut HashSet<PathBuf>) {
    if depth > 64 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(t) = e.file_type() else { continue };
        if ignored(root, &p) || t.is_symlink() {
            continue;
        }
        if t.is_dir() {
            all_files(root, &p, depth + 1, out);
        } else if t.is_file() {
            out.insert(p);
        }
    }
}

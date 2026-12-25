//! Text search through the scripts and text files of the project, shown in the palette. The files are read on a worker
//! thread; a newer query makes the older one stop.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;

use super::Action;
use super::palette::{Entry, Group};
use crate::i18n::t;

const MAX_HITS: usize = 400;
const MAX_FILE: u64 = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct TextSearch {
    query: String,
    /// The number of the latest query; a worker compares it and gives up when it is behind.
    current: Arc<AtomicU64>,
    job: Option<Receiver<Vec<Entry>>>,
    entries: Vec<Entry>,
    pub(super) version: u64,
}

fn searchable(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    matches!(ext.as_str(), "luau" | "lua" | "wgsl" | "toml" | "md" | "txt" | "json" | "csv" | "blocks" | "ini" | "cfg")
}

fn scan(root: &Path, files: &[PathBuf], needle: &str, mine: u64, current: &AtomicU64) -> Option<Vec<Entry>> {
    let mut out = Vec::new();
    for file in files {
        if current.load(Ordering::Relaxed) != mine {
            return None;
        }
        let full = root.join(file);
        if std::fs::metadata(&full).is_ok_and(|m| m.len() > MAX_FILE) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&full) else { continue };
        let (glyph, color) = super::explorer::path_icon(file);
        for (n, line) in text.lines().enumerate() {
            if !line.to_lowercase().contains(needle) {
                continue;
            }
            let at = n as u32 + 1;
            let shown: String = line.trim().chars().take(120).collect();
            let place = format!("{}:{at}", file.to_string_lossy().replace('\\', "/"));
            out.push(Entry::new(glyph, color, shown, Group::Text, Action::OpenAt(file.clone(), at)).detail(place));
            if out.len() >= MAX_HITS {
                return Some(out);
            }
        }
    }
    Some(out)
}

impl TextSearch {
    /// Starts a search when the query changed, and takes finished results.
    pub(super) fn update(&mut self, ctx: &egui::Context, root: &Path, files: Vec<PathBuf>, query: &str) {
        let needle = query.trim().to_lowercase();
        if needle != self.query {
            self.query.clone_from(&needle);
            let mine = self.current.fetch_add(1, Ordering::Relaxed) + 1;
            self.job = None;
            // One letter would match nearly every line.
            if needle.chars().count() < 2 {
                self.entries.clear();
                self.version += 1;
                return;
            }
            let (send, receive) = mpsc::channel();
            let (root, ctx, current) = (root.to_path_buf(), ctx.clone(), self.current.clone());
            let files: Vec<PathBuf> = files.into_iter().filter(|p| searchable(p)).collect();
            let started = std::thread::Builder::new().name("spark-text-search".into()).spawn(move || {
                if let Some(found) = scan(&root, &files, &needle, mine, &current)
                    && send.send(found).is_ok()
                {
                    ctx.request_repaint();
                }
            });
            if started.is_ok() {
                self.job = Some(receive);
            }
        }
        if let Some(job) = &self.job {
            match job.try_recv() {
                Ok(entries) => {
                    self.entries = entries;
                    self.version += 1;
                    self.job = None;
                }
                Err(TryRecvError::Disconnected) => self.job = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    pub(super) fn entries(&self) -> Vec<Entry> {
        self.entries.clone()
    }

    pub(super) fn status(&self) -> Option<&'static str> {
        if self.job.is_some() {
            Some(t("search.running"))
        } else if self.query.chars().count() < 2 {
            Some(t("search.type_more"))
        } else {
            None
        }
    }
}

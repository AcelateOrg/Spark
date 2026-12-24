//! The files of a project: which ones are shared, safe paths, and careful writing.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use spark_core::clock::{Instant, SystemTime};
use spark_core::file_tx::{self, Revision};
use spark_core::vfs;

use crate::wire::wire_struct;

/// The largest file that is sent, and the most files of a project.
pub const LARGEST: u64 = 256 << 20;
pub const MOST: usize = 50_000;
/// All files of a project together.
pub const PROJECT: u64 = 8 << 30;
/// Texts up to this size are kept in memory, so that two changes of one file can be merged.
const REMEMBERED: usize = 1 << 20;
const MEMORY: usize = 96 << 20;
/// Folders of the project root that every computer makes for itself.
const OWN: [&str; 2] = ["target", "dist"];
/// Names Windows keeps for devices.
const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub hash: Revision,
    pub size: u64,
}
wire_struct!(Entry { hash, size });

/// Checks a path that came from someone else and says it the way this crate does: relative, with `/`. It must be a name
/// every system can have, inside the project, and not in a hidden folder (`.git`, `.spark`).
pub fn check_path(path: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("'{}': {why}", path.chars().take(120).collect::<String>()));
    let name = vfs::game_relative(path)?;
    if name != path || name.len() > 400 {
        return bad("the path is not in its plain form");
    }
    for part in name.split('/') {
        if part.starts_with('.') {
            return bad("hidden files are not shared");
        }
        if part.ends_with(['.', ' ']) || part.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | '\\')) {
            return bad("not every system can have this name");
        }
        let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
        let numbered =
            |kind: &str| stem.strip_prefix(kind).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| "123456789¹²³".contains(c)));
        if DEVICES.contains(&stem.as_str()) || numbered("com") || numbered("lpt") {
            return bad("Windows keeps this name for a device");
        }
    }
    if name.split('/').next().is_some_and(|top| OWN.iter().any(|own| top.eq_ignore_ascii_case(own))) {
        return bad("every computer builds this folder itself");
    }
    Ok(name)
}

/// The shared name of a file below `root`, if it is one that is shared.
pub fn is_shared(root: &Path, file: &Path) -> Option<String> {
    let name = file.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
    check_path(&name).ok()
}

/// The file of a checked path. No part of it may be a link: it could lead out of the project.
fn place(root: &Path, path: &str) -> Result<PathBuf, String> {
    vfs::cache_path(root, &check_path(path)?)
}

/// The bytes of a shared file; `None` = there is none.
pub fn read(root: &Path, path: &str) -> Result<Option<Vec<u8>>, String> {
    let file = place(root, path)?;
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > LARGEST) {
        return Err(format!("'{path}' is larger than {} MB and is not shared", LARGEST >> 20));
    }
    file_tx::read_optional(&file).map_err(|e| format!("'{path}': {e}"))
}

/// Replaces a file if it still is what `expected` says.
pub fn write(root: &Path, path: &str, expected: Option<Revision>, bytes: &[u8]) -> Result<(), String> {
    let file = place(root, path)?;
    if expected.is_none() {
        // A project may bring thousands of new files: nothing can be lost here, so none waits for the disk.
        let done = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
            let mut new = std::fs::OpenOptions::new().write(true).create_new(true).open(&file)?;
            new.write_all(bytes).inspect_err(|_| _ = std::fs::remove_file(&file))
        });
        return done.map_err(|e| e.to_string());
    }
    file_tx::save(&file, expected, bytes).map(|_| ()).map_err(|e| e.to_string())
}

/// A folder for what is about to be replaced: `.spark/collab-backup/<date and time>`.
pub fn backup_folder(root: &Path) -> PathBuf {
    let seconds = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rest) = ((seconds / 86_400) as i64, seconds % 86_400);
    // Days since 1970 to a date (proleptic Gregorian calendar, years that begin in March).
    let day = days + 719_468;
    let era = day.div_euclid(146_097);
    let of_era = day.rem_euclid(146_097);
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let date = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    let stamp = format!("{year:04}-{month:02}-{date:02}_{:02}-{:02}-{:02}", rest / 3600, rest / 60 % 60, rest % 60);
    root.join(".spark").join("collab-backup").join(stamp)
}

/// Copies a file into the backup folder before it is replaced or deleted. The first copy in a folder stays.
pub fn back_up(root: &Path, folder: &Path, path: &str) -> Result<(), String> {
    let from = place(root, path)?;
    let to = folder.join(path);
    if !from.is_file() || to.exists() {
        return Ok(());
    }
    let made = to.parent().map_or(Ok(()), std::fs::create_dir_all);
    made.and_then(|()| std::fs::copy(&from, &to)).map(|_| ()).map_err(|e| format!("'{path}' cannot be backed up: {e}"))
}

/// Deletes a file (a copy stays in the backup folder) and the folders this leaves empty.
pub fn remove(root: &Path, path: &str) -> Result<(), String> {
    back_up(root, &backup_folder(root), path)?;
    let file = place(root, path)?;
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("'{path}': {e}")),
        _ => {}
    }
    let mut folder = file.parent();
    while let Some(dir) = folder.filter(|d| *d != root) {
        // The guard file of the writers is all that is left of a folder nobody uses.
        let only_guard = std::fs::read_dir(dir)
            .is_ok_and(|mut list| list.all(|e| e.is_ok_and(|e| e.file_name().to_str().is_some_and(file_tx::is_guard_name))));
        if !only_guard || std::fs::remove_dir_all(dir).is_err() {
            break;
        }
        folder = dir.parent();
    }
    Ok(())
}

/// The shared files of a project as they are on disk, with the texts that may have to be merged.
pub struct Files {
    root: PathBuf,
    /// Hashes by path; a file is read again only when its time or size changed.
    read: HashMap<String, (Option<SystemTime>, u64, Revision)>,
    /// By the hash as text.
    texts: HashMap<String, Arc<[u8]>>,
    order: VecDeque<String>,
    held: usize,
}

impl Files {
    pub fn new(root: &Path) -> Self {
        Self { root: root.to_path_buf(), read: HashMap::new(), texts: HashMap::new(), order: VecDeque::new(), held: 0 }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Keeps a text for a later merge; the oldest ones go when there is too much.
    pub fn remember(&mut self, hash: Revision, bytes: &[u8]) {
        let key = hash.to_string();
        if bytes.len() > REMEMBERED || self.texts.contains_key(&key) || std::str::from_utf8(bytes).is_err() {
            return;
        }
        self.held += bytes.len();
        self.texts.insert(key.clone(), bytes.into());
        self.order.push_back(key);
        while self.held > MEMORY {
            let Some(old) = self.order.pop_front() else { break };
            self.held -= self.texts.remove(&old).map_or(0, |t| t.len());
        }
    }

    pub fn remembered(&self, hash: Revision) -> Option<Arc<[u8]>> {
        self.texts.get(&hash.to_string()).cloned()
    }

    /// What the file is now. `Ok(None)` = there is none.
    pub fn look(&mut self, path: &str) -> Result<Option<Entry>, String> {
        let file = place(&self.root, path)?;
        let Some(meta) = std::fs::metadata(&file).ok().filter(|m| m.is_file()) else {
            self.read.remove(path);
            return Ok(None);
        };
        let time = meta.modified().ok();
        if let Some((then, size, hash)) = self.read.get(path)
            && (*then, *size) == (time, meta.len())
            && then.is_some_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 3))
        {
            return Ok(Some(Entry { hash: *hash, size: *size }));
        }
        let Some(bytes) = read(&self.root, path)? else { return Ok(None) };
        let hash = Revision::of(&bytes);
        self.remember(hash, &bytes);
        self.read.insert(path.to_owned(), (time, bytes.len() as u64, hash));
        Ok(Some(Entry { hash, size: bytes.len() as u64 }))
    }
}

/// Looks through the project in small steps, so that the connection goes on meanwhile.
pub struct Scan {
    folders: Vec<PathBuf>,
    waiting: Vec<String>,
    names: HashSet<String>,
    total: u64,
    pub found: BTreeMap<String, Entry>,
    /// Too large or too many.
    pub left_out: Vec<String>,
}

impl Scan {
    pub fn new(root: &Path) -> Self {
        Self {
            folders: vec![root.to_path_buf()],
            waiting: Vec::new(),
            names: HashSet::new(),
            total: 0,
            found: BTreeMap::new(),
            left_out: Vec::new(),
        }
    }

    /// Works for about `budget`; true = everything was seen.
    pub fn step(&mut self, files: &mut Files, budget: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < budget {
            if let Some(name) = self.waiting.pop() {
                self.add(files, name);
                continue;
            }
            let Some(folder) = self.folders.pop() else { return true };
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
                let Some(name) = is_shared(files.root(), &path) else { continue };
                // Links are neither: they are not shared.
                if kind.is_dir() {
                    self.folders.push(path);
                } else if kind.is_file() {
                    self.waiting.push(name);
                }
            }
        }
        false
    }

    fn add(&mut self, files: &mut Files, name: String) {
        // Two names that differ only in case are one file on Windows.
        if self.found.len() >= MOST || !self.names.insert(name.to_lowercase()) {
            self.left_out.push(name);
            return;
        }
        match files.look(&name) {
            Ok(Some(entry)) if self.total + entry.size <= PROJECT => {
                self.total += entry.size;
                self.found.insert(name, entry);
            }
            Ok(None) => {}
            Ok(Some(_)) => self.left_out.push(name),
            Err(why) => {
                log::warn!("collaboration: {why}");
                self.left_out.push(name);
            }
        }
    }
}

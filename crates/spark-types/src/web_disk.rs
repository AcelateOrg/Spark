//! The files a game writes in a browser: saves, `storage` and what else lives in the player's folder.
//!
//! A page has no disk and its database answers later, never at once. So the files stay in memory, the page reads them
//! from its database before the game starts, and takes the changes from here to write them down.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Where the folders of all games are, like `%APPDATA%` on Windows.
pub const USER_DIR: &str = "/user";

#[derive(Default)]
struct Disk {
    files: BTreeMap<String, Vec<u8>>,
    /// Names the page has not taken yet; a name without a file was removed.
    changed: BTreeSet<String>,
}

impl Disk {
    /// Only the player's folder is kept. What a game writes into its own folder lasts until the page is closed, or the
    /// next version of the game would find old files in place of its own.
    fn note(&mut self, name: String) {
        if name.starts_with(USER_DIR.trim_start_matches('/')) {
            self.changed.insert(name);
        }
    }
}

static DISK: Mutex<Option<Disk>> = Mutex::new(None);

fn disk() -> MutexGuard<'static, Option<Disk>> {
    DISK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn name_of(path: &Path) -> String {
    crate::vfs::key_of(path)
}

/// A file the page found in its database.
pub fn restore(path: &str, bytes: Vec<u8>) {
    disk().get_or_insert_default().files.insert(name_of(Path::new(path)), bytes);
}

pub fn read(path: &Path) -> Option<Vec<u8>> {
    disk().as_ref()?.files.get(&name_of(path)).cloned()
}

pub fn size(path: &Path) -> Option<u64> {
    disk().as_ref()?.files.get(&name_of(path)).map(|f| f.len() as u64)
}

pub fn write(path: &Path, bytes: &[u8]) {
    let mut disk = disk();
    let disk = disk.get_or_insert_default();
    let name = name_of(path);
    disk.files.insert(name.clone(), bytes.to_vec());
    disk.note(name);
}

/// Whether there was such a file.
pub fn remove(path: &Path) -> bool {
    let mut disk = disk();
    let disk = disk.get_or_insert_default();
    let name = name_of(path);
    let there = disk.files.remove(&name).is_some();
    if there {
        disk.note(name);
    }
    there
}

/// Names and sizes of the files right in a folder.
pub fn list(dir: &Path) -> Vec<(String, u64)> {
    let prefix = format!("{}/", name_of(dir).trim_end_matches('/'));
    let disk = disk();
    let files = disk.iter().flat_map(|d| &d.files);
    files
        .filter_map(|(name, bytes)| Some((name.strip_prefix(&prefix)?, bytes.len() as u64)))
        .filter(|(name, _)| !name.contains('/'))
        .map(|(name, size)| (name.to_string(), size))
        .collect()
}

/// What was written (`Some`) or removed (`None`) since the last call.
pub fn take_changes() -> Vec<(String, Option<Vec<u8>>)> {
    let mut disk = disk();
    let Some(disk) = disk.as_mut() else { return Vec::new() };
    let names = std::mem::take(&mut disk.changed);
    names.into_iter().map(|name| (disk.files.get(&name).cloned(), name)).map(|(bytes, name)| (name, bytes)).collect()
}

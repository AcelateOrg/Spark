//! The files of a person who joined: which version the host has, which one is on disk, and what to do about it.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use spark_core::file_tx::Revision;

use crate::files::{self, Entry, Files};
use crate::protocol::{Announce, Blob, Up};

/// A file that was different on both sides when the person joined.
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    pub path: String,
    pub mine: u64,
    pub theirs: u64,
}

/// What a file is on its way to be.
#[derive(Clone, Debug, PartialEq)]
struct Upload {
    path: String,
    mine: Option<bool>,
}

pub struct Client {
    files: Files,
    /// What the host has.
    host: BTreeMap<String, Entry>,
    /// The version both sides had last.
    agreed: BTreeMap<String, Revision>,
    /// Sent (`None` = deleted), the host has not answered.
    sent: BTreeMap<String, Option<Revision>>,
    /// Waits for the person's decision.
    asked: BTreeSet<String>,
    /// Only here since before the session; not sent until it changes.
    private: BTreeMap<String, Revision>,
    wanted: BTreeSet<String>,
    uploads: Vec<Upload>,
    /// Bytes that arrived since nothing was wanted.
    arrived: u64,
    pub clashes: Vec<String>,
    pub out: Vec<Up>,
    announce: Announce,
    /// What was agreed before this editor wrote a shared document.
    before: BTreeMap<String, Option<Revision>>,
    /// What went wrong with a file.
    pub trouble: Vec<String>,
}

impl Client {
    pub fn new(files: Files, announce: Announce) -> Self {
        Self {
            files,
            host: BTreeMap::new(),
            agreed: BTreeMap::new(),
            sent: BTreeMap::new(),
            asked: BTreeSet::new(),
            private: BTreeMap::new(),
            wanted: BTreeSet::new(),
            uploads: Vec::new(),
            arrived: 0,
            clashes: Vec::new(),
            out: Vec::new(),
            announce,
            before: BTreeMap::new(),
            trouble: Vec::new(),
        }
    }

    pub fn files(&mut self) -> &mut Files {
        &mut self.files
    }

    /// The host said what it has. What was under way over the old connection is not any more.
    pub fn welcome(&mut self, files: Vec<(String, Entry)>) {
        self.host = files.into_iter().filter(|(path, _)| files::check_path(path).is_ok()).take(files::MOST).collect();
        self.sent.clear();
        self.wanted.clear();
        self.uploads.clear();
        self.arrived = 0;
    }

    /// First comparison of the two projects. Files that differ are left for the person to decide.
    pub fn compare(&mut self, local: &BTreeMap<String, Entry>) -> Vec<Difference> {
        let mut out = Vec::new();
        for (path, mine) in local {
            match self.host.get(path) {
                None => _ = self.private.insert(path.clone(), mine.hash),
                Some(theirs) if theirs.hash == mine.hash => _ = self.agreed.insert(path.clone(), mine.hash),
                Some(theirs) => {
                    self.asked.insert(path.clone());
                    out.push(Difference { path: path.clone(), mine: mine.size, theirs: theirs.size });
                }
            }
        }
        out
    }

    /// Looks at every file again, after [`Client::welcome`].
    pub fn settle_all(&mut self, local: &BTreeMap<String, Entry>) {
        let paths: BTreeSet<String> = self.host.keys().chain(self.agreed.keys()).chain(local.keys()).cloned().collect();
        for path in paths {
            self.settle(&path);
        }
    }

    /// The person decided about a difference or a clash.
    pub fn decide(&mut self, path: &str, mine: bool) {
        if !self.asked.remove(path) {
            return;
        }
        let kept = files::back_up(self.files.root(), &files::backup_folder(self.files.root()), path);
        if let Err(why) = kept {
            self.trouble.push(why);
            self.asked.insert(path.to_owned());
            return;
        }
        if self.agreed.contains_key(path) || mine {
            // The host merges what does not collide.
            self.uploads.push(Upload { path: path.to_owned(), mine: Some(mine) });
        } else if let Ok(Some(entry)) = self.files.look(path) {
            self.agreed.insert(path.to_owned(), entry.hash);
            self.settle(path);
        }
    }

    pub fn touched(&mut self, path: &str) {
        if files::check_path(path).is_ok() {
            self.settle(path);
        }
    }

    /// The editor wrote a shared document itself; the host does the same, so this is no change to send.
    pub fn wrote(&mut self, path: &str, hash: Revision) {
        let old = self.agreed.insert(path.to_owned(), hash);
        self.before.entry(path.to_owned()).or_insert(old);
    }

    /// A document that was saved without a connection was closed: its file is compared like any other.
    pub fn closed_offline(&mut self, path: &str) {
        match self.before.remove(path) {
            Some(Some(hash)) => _ = self.agreed.insert(path.to_owned(), hash),
            Some(None) => _ = self.agreed.remove(path),
            None => {}
        }
    }

    pub fn changed(&mut self, path: String, entry: Option<Entry>) {
        if files::check_path(&path).is_err() || (self.host.len() >= files::MOST && !self.host.contains_key(&path)) {
            return;
        }
        match entry {
            Some(entry) => _ = self.host.insert(path.clone(), entry),
            None => _ = self.host.remove(&path),
        }
        self.before.remove(&path);
        self.settle(&path);
    }

    /// The host's answer to what was sent.
    pub fn taken(&mut self, path: String, entry: Option<Entry>, clash: bool) {
        let sent = self.sent.remove(&path).flatten();
        if clash {
            if let Some(entry) = entry {
                self.host.insert(path.clone(), entry);
            }
            if self.asked.insert(path.clone()) {
                self.clashes.push(path);
            }
            return;
        }
        match sent {
            // It is part of the host's version now.
            Some(hash) => _ = self.agreed.insert(path.clone(), hash),
            None => _ = self.agreed.remove(&path),
        }
        self.changed(path, entry);
    }

    fn settle(&mut self, path: &str) {
        if self.asked.contains(path) || self.sent.contains_key(path) || self.uploads.iter().any(|u| u.path == path) {
            return;
        }
        let local = match self.files.look(path) {
            Ok(entry) => entry.map(|e| e.hash),
            Err(why) => return self.trouble.push(why),
        };
        let host = self.host.get(path).map(|e| e.hash);
        let agreed = self.agreed.get(path).copied();
        if local == host {
            self.wanted.remove(path);
            match local {
                Some(hash) => _ = self.agreed.insert(path.to_owned(), hash),
                None => _ = self.agreed.remove(path),
            }
        } else if local == agreed || (local.is_none() && host.is_some() && agreed.is_none()) {
            if host.is_some() {
                if self.wanted.insert(path.to_owned()) {
                    self.out.push(Up::Need { path: path.to_owned() });
                }
            } else {
                match files::remove(self.files.root(), path) {
                    Ok(()) => _ = self.agreed.remove(path),
                    Err(why) => self.trouble.push(why),
                }
            }
        } else if let Some(hash) = local {
            if self.private.get(path) != Some(&hash) {
                self.private.remove(path);
                self.uploads.push(Upload { path: path.to_owned(), mine: None });
            }
        } else if let (Some(base), Some(_)) = (agreed, host) {
            self.sent.insert(path.to_owned(), None);
            self.out.push(Up::Remove { path: path.to_owned(), base });
        }
    }

    /// The next file to send.
    pub fn upload(&mut self) -> Option<Blob> {
        while !self.uploads.is_empty() {
            let Upload { path, mine } = self.uploads.remove(0);
            match files::read(self.files.root(), &path) {
                Ok(Some(bytes)) => {
                    let hash = Revision::of(&bytes);
                    self.files.remember(hash, &bytes);
                    self.sent.insert(path.clone(), Some(hash));
                    let base = self.agreed.get(&path).copied();
                    return Some(Blob { path, base, mine, bytes });
                }
                Ok(None) => self.settle(&path),
                Err(why) => self.trouble.push(why),
            }
        }
        None
    }

    /// A file from the host.
    pub fn blob(&mut self, blob: Blob) {
        let path = blob.path;
        if !self.wanted.remove(&path) {
            return;
        }
        let new = Revision::of(&blob.bytes);
        self.arrived += blob.bytes.len() as u64;
        let local = match self.files.look(&path) {
            Ok(entry) => entry.map(|e| e.hash),
            Err(why) => return self.trouble.push(why),
        };
        let agreed = self.agreed.get(&path).copied();
        // Changed again on either side meanwhile: looks once more.
        if self.host.get(&path).map(|e| e.hash) != Some(new) || local != agreed || self.asked.contains(&path) {
            return self.settle(&path);
        }
        (self.announce)(&path);
        match files::write(self.files.root(), &path, local, &blob.bytes) {
            Ok(()) => {
                self.files.remember(new, &blob.bytes);
                self.agreed.insert(path, new);
            }
            Err(why) => self.trouble.push(format!("'{path}': {why}")),
        }
    }

    /// Bytes that arrived and bytes in all, while files are on their way here.
    pub fn progress(&mut self) -> Option<(u64, u64)> {
        if self.wanted.is_empty() {
            self.arrived = 0;
            return None;
        }
        let left: u64 = self.wanted.iter().filter_map(|path| self.host.get(path)).map(|e| e.size).sum();
        Some((self.arrived, self.arrived + left))
    }

    /// Files whose difference nobody decided about.
    pub fn undecided(&self) -> HashSet<String> {
        self.asked.iter().cloned().collect()
    }
}

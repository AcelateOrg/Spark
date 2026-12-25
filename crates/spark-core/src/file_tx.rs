//! Revision-checked replacement for Spark's on-disk authoring tools.
//!
//! The lock is on a persistent sibling, not the file being replaced: an atomic rename changes that file's identity.
//! One guard per directory also gives differently spelled paths to the same entry (e.g. on Windows) the same lock.
//! This coordinates Spark writers, not arbitrary text editors, and does not make a multi-file edit power-loss safe.

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::clock::Instant;
use crate::sha256::{Sha256, hex};

const GUARD_FILE: &str = ".spark-write.guard";

/// Reserved even in the editor's hidden-file view: replacing the guard splits the lock across two files.
pub fn is_guard_name(name: &str) -> bool {
    name.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(GUARD_FILE)
}

/// Identity of the exact file bytes, independent of timestamps and text encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Revision([u8; 32]);

impl Revision {
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = Sha256::new();
        hash.update(bytes);
        Self(hash.finalize())
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl std::str::FromStr for Revision {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "expected a 64-digit hexadecimal file revision";
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(INVALID);
        }
        let mut bytes = [0; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| INVALID)?;
        }
        Ok(Self(bytes))
    }
}

#[derive(Debug)]
pub enum SaveError {
    Conflict { path: PathBuf, expected: Option<Revision>, current: Option<Revision> },
    Io { path: PathBuf, operation: SaveOperation, source: io::Error },
}

#[derive(Debug)]
pub enum SaveOperation {
    CreateParent,
    Lock,
    Read,
    Write,
}

impl SaveError {
    /// The on-disk baseline changed or could not be read. Do not retry as an unconditional overwrite.
    pub fn needs_review(&self) -> bool {
        matches!(self, Self::Conflict { .. } | Self::Io { operation: SaveOperation::Read, .. })
    }
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict { path, expected, current } => {
                let rev = |r: &Option<Revision>| r.map_or_else(|| "missing".into(), |r| r.to_string());
                write!(
                    f,
                    "'{}' changed on disk (expected {}, current {}); review the file before retrying",
                    path.display(),
                    rev(expected),
                    rev(current)
                )
            }
            Self::Io { path, operation, source } => {
                let verb = match operation {
                    SaveOperation::CreateParent => "create a parent directory for",
                    SaveOperation::Lock => "lock writes to",
                    SaveOperation::Read => "read",
                    SaveOperation::Write => "write",
                };
                write!(f, "cannot {verb} '{}': {source}", path.display())
            }
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Conflict { .. } => None,
        }
    }
}

fn parent(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

fn regular_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file (links are not replaced)")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An absent file is a valid baseline; an unreadable file or a link is not.
pub fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if cfg!(target_arch = "wasm32") {
        return Ok(crate::web_disk::read(path));
    }
    if !regular_file(path)? {
        return Ok(None);
    }
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn read_revision(path: &Path) -> io::Result<Option<Revision>> {
    Ok(read_optional(path)?.as_deref().map(Revision::of))
}

/// Holds an OS-exclusive authoring lock until dropped, including when Spark exits unexpectedly.
/// Do not remove the guard file: another process may already be waiting on its handle.
pub struct DirectoryGuard {
    _lock: File,
}

impl DirectoryGuard {
    /// Use this directly for operations spanning multiple files (acquire directories in a consistent order).
    /// Single-file saves should use [`save`].
    pub fn acquire(dir: &Path) -> io::Result<Self> {
        let path = dir.join(GUARD_FILE);
        regular_file(&path)?;
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(Self { _lock: lock }),
                Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(2) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "another Spark write is in progress; retry"));
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
    }
}

/// Replaces `path` only if its current revision is `expected` (`None` means it must not exist).
/// Reading the current bytes, comparing and replacing all take place under the same cross-process lock.
pub fn save(path: &Path, expected: Option<Revision>, bytes: &[u8]) -> Result<Revision, SaveError> {
    let next = Revision::of(bytes);
    if cfg!(target_arch = "wasm32") {
        // One page, one thread: nobody else writes between the look and the write.
        let current = read_revision(path).ok().flatten();
        if current != expected {
            return Err(SaveError::Conflict { path: path.to_path_buf(), expected, current });
        }
        crate::web_disk::write(path, bytes);
        return Ok(next);
    }
    let io = |operation, source| SaveError::Io { path: path.to_path_buf(), operation, source };
    let dir = parent(path);
    if expected.is_none() {
        fs::create_dir_all(dir).map_err(|e| io(SaveOperation::CreateParent, e))?;
    }
    let _guard = match DirectoryGuard::acquire(dir) {
        Ok(guard) => guard,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !dir.exists() => {
            return Err(SaveError::Conflict { path: path.to_path_buf(), expected, current: None });
        }
        Err(e) => return Err(io(SaveOperation::Lock, e)),
    };
    let current = read_revision(path).map_err(|e| io(SaveOperation::Read, e))?;
    if current != expected {
        return Err(SaveError::Conflict { path: path.to_path_buf(), expected, current });
    }
    write_atomic(path, bytes).map_err(|e| io(SaveOperation::Write, e))?;
    Ok(next)
}

/// Flush and replace with a unique sibling temporary file. Does not perform a revision check.
/// For authored files, use [`save`] or hold the directory guard and validate the revision yourself.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if path.file_name().and_then(|n| n.to_str()).is_some_and(is_guard_name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the Spark write guard cannot be replaced"));
    }
    if cfg!(target_arch = "wasm32") {
        crate::web_disk::write(path, bytes);
        return Ok(());
    }
    // A rename would unlink a symlink rather than update the file we read.
    // Keep unchecked (save game / checkpoint) writes consistent with revision-checked saves.
    regular_file(path)?;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let (tmp, mut file) = loop {
        let tmp = parent(path).join(format!(".spark-write-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let flushed = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let written = flushed.and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(tmp);
    }
    written
}

//! Crash recovery: unsaved text is kept as a draft in the user's data folder (never next to the original), and offered
//! when the file is opened again. Save removes only this writer's draft and the exact recovery it restored.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use engine::file_tx::{self, DirectoryGuard, Revision};

/// The path as the key of its draft: the same for `a/b` and `a\\b` on Windows.
fn name_of(path: &Path) -> String {
    path.components().collect::<PathBuf>().display().to_string()
}

/// How often unsaved changes are written.
const EVERY: Duration = Duration::from_secs(10);

pub struct Drafts {
    dir: Option<PathBuf>,
    next: Instant,
    /// Hash of the text last written per draft file: an unchanged document is not written again.
    written: RefCell<HashMap<PathBuf, u64>>,
    /// Writes the files off the UI thread (they are synced to disk).
    writer: Writer,
    /// Writers in different editor sessions must not erase each other's recovery copies.
    scene_slot: String,
    restored: RefCell<HashMap<(PathBuf, SceneDraftKind), DraftFile>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SceneDraftKind {
    Visual,
    /// Read all text recoveries without opening a tab (e.g. before asset import).
    Text,
    /// A reopened tab must not own an earlier tab's unreviewed recovery, even in the same workspace.
    TextTab(usize),
}

impl SceneDraftKind {
    pub fn text_tab() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        Self::TextTab(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Visual => ".visual.scene-draft",
            Self::Text | Self::TextTab(_) => ".text.scene-draft",
        }
    }
}

#[derive(Clone, Debug)]
struct DraftFile {
    path: PathBuf,
    revision: Revision,
}

#[derive(Clone, Debug)]
pub struct SceneDraft {
    file: DraftFile,
    /// The original document, not the recovery slot. Different scenes may have identical bytes.
    pub source: PathBuf,
    pub text: String,
    pub base: Option<Revision>,
}

impl SceneDraft {
    /// Pre-revision text drafts stored LF-normalized editor buffers, not the original line endings.
    pub fn is_legacy(&self) -> bool {
        self.file.path.extension().is_some_and(|ext| ext == "draft")
    }
}

/// A thread that writes draft files; `wait` returns when everything handed to it is on disk.
struct Writer {
    tx: Option<mpsc::Sender<(PathBuf, String)>>,
    pending: Arc<(Mutex<usize>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Writer {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel::<(PathBuf, String)>();
        let pending = Arc::new((Mutex::new(0usize), Condvar::new()));
        let p = pending.clone();
        let thread = std::thread::Builder::new()
            .name("spark drafts".into())
            .spawn(move || {
                for (file, text) in rx {
                    if let Err(e) = write_draft(&file, &text) {
                        log::warn!("draft: {e}");
                    }
                    let (m, cv) = &*p;
                    *m.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                    cv.notify_all();
                }
            })
            .ok();
        Self { tx: thread.is_some().then_some(tx), pending, thread }
    }

    fn send(&self, file: PathBuf, text: String) {
        match &self.tx {
            Some(tx) => {
                *self.pending.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                if let Err(mpsc::SendError((file, text))) = tx.send((file, text)) {
                    *self.pending.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                    if let Err(e) = write_draft(&file, &text) {
                        log::warn!("draft: {e}");
                    }
                }
            }
            None => {
                if let Err(e) = write_draft(&file, &text) {
                    log::warn!("draft: {e}");
                }
            }
        }
    }

    fn wait(&self) {
        let (m, cv) = &*self.pending;
        let mut n = m.lock().unwrap_or_else(|e| e.into_inner());
        while *n > 0 {
            n = cv.wait(n).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn write_draft(file: &Path, text: &str) -> Result<(), String> {
    let dir = file.parent().ok_or("recovery file has no parent")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Synchronize with another editor removing the exact draft it recovered.
    let _guard = DirectoryGuard::acquire(dir).map_err(|e| e.to_string())?;
    file_tx::write_atomic(file, text.as_bytes()).map_err(|e| format!("cannot write '{}': {e}", file.display()))
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl Drafts {
    /// `%LOCALAPPDATA%\\Spark\\drafts`, `~/.local/share/Spark/drafts`, `~/Library/Application Support/Spark/drafts`.
    pub fn new() -> Self {
        Self::at(dirs::data_local_dir().map(|d| d.join("Spark").join("drafts")))
    }

    pub fn at(dir: Option<PathBuf>) -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let time = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let scene_slot = format!("{}-{time}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        Self {
            dir,
            next: Instant::now() + EVERY,
            written: RefCell::default(),
            writer: Writer::new(),
            scene_slot,
            restored: RefCell::default(),
        }
    }

    /// Number of draft files handed to the writer since this was made (for tests).
    #[cfg(test)]
    fn writes(&self) -> usize {
        self.written.borrow().len()
    }

    /// True once every few seconds: time to write the drafts of what is unsaved.
    pub fn due(&mut self) -> bool {
        if Instant::now() < self.next {
            return false;
        }
        self.next = Instant::now() + EVERY;
        true
    }

    /// The draft file of a path: its hash (FNV-1a), so that any path gives a short valid name.
    fn file(&self, path: &Path) -> Option<PathBuf> {
        let h = hash(&name_of(path));
        Some(self.dir.as_ref()?.join(format!("{h:016x}.draft")))
    }

    /// Reproduce the shared recovery format written by older editors.
    #[cfg(test)]
    pub fn write_legacy(&self, path: &Path, text: &str) {
        write_draft(&self.file(path).unwrap(), &format!("{}\n{text}", name_of(path))).unwrap();
    }

    fn queue(&self, file: PathBuf, all: String) {
        let h = hash(&all);
        if self.written.borrow_mut().insert(file.clone(), h) == Some(h) {
            return;
        }
        self.writer.send(file, all);
    }

    fn scene_file(&self, path: &Path, kind: SceneDraftKind) -> Option<PathBuf> {
        let ext = match kind {
            SceneDraftKind::TextTab(tab) => format!("{}-{tab}{}", self.scene_slot, kind.suffix()),
            _ => format!("{}{}", self.scene_slot, kind.suffix()),
        };
        Some(self.file(path)?.with_extension(ext))
    }

    pub fn write_scene(&self, path: &Path, kind: SceneDraftKind, text: &str, base: Option<Revision>, now: bool) -> Result<(), String> {
        let file = self.scene_file(path, kind).ok_or("Spark's recovery directory is unavailable")?;
        let base = base.map_or_else(|| "missing".into(), |r| r.to_string());
        let all = format!("{}\n{base}\n{text}", name_of(path));
        if now {
            // A rejected explicit save should be recoverable even if the editor quits before the next autosave.
            self.writer.wait();
            write_draft(&file, &all)?;
            self.written.borrow_mut().insert(file, hash(&all));
        } else {
            self.queue(file, all);
        }
        Ok(())
    }

    pub fn read_scene(&self, path: &Path, kind: SceneDraftKind, current: Option<Revision>) -> Option<SceneDraft> {
        self.writer.wait();
        let legacy = self.file(path)?;
        // Re-selecting a tab after Undo must not offer its own last autosave as a new recovery.
        let own = if matches!(kind, SceneDraftKind::TextTab(_)) { self.scene_file(path, kind) } else { None };
        let prefix = format!("{}.", legacy.file_stem()?.to_str()?);
        let files = std::fs::read_dir(self.dir.as_ref()?)
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| Some(p) != own.as_ref())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix) && n.ends_with(kind.suffix())));
        let name = name_of(path);
        files
            .chain(std::iter::once(legacy.clone()))
            .filter_map(|file| {
                let all = std::fs::read_to_string(&file).ok()?;
                let (owner, body) = all.split_once('\n')?;
                if owner != name {
                    return None;
                }
                let (base, text) = if file == legacy {
                    (None, body) // an old draft has no proof that it was based on the current bytes
                } else {
                    let (revision, text) = body.split_once('\n')?;
                    let base = if revision == "missing" { None } else { Some(revision.parse().ok()?) };
                    (base, text)
                };
                if let Some(current) = current
                    && (Revision::of(text.as_bytes()) == current
                        || (file == legacy
                            && kind != SceneDraftKind::Visual
                            && current == Revision::of(text.replace('\n', "\r\n").as_bytes())))
                {
                    return None;
                }
                let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
                Some((
                    modified,
                    SceneDraft {
                        file: DraftFile { path: file, revision: Revision::of(all.as_bytes()) },
                        source: path.to_path_buf(),
                        text: text.to_owned(),
                        base,
                    },
                ))
            })
            .max_by(|(a, da), (b, db)| a.cmp(b).then_with(|| da.file.path.cmp(&db.file.path)))
            .map(|(_, draft)| draft)
    }

    pub fn mark_restored(&self, path: &Path, kind: SceneDraftKind, draft: &SceneDraft) {
        self.restored.borrow_mut().insert((path.to_path_buf(), kind), draft.file.clone());
    }

    pub fn discard_scene_draft(&self, draft: &SceneDraft) {
        self.remove_recovered(&draft.file);
    }

    pub fn remove_scene(&self, path: &Path, kind: SceneDraftKind) {
        if let Some(file) = self.scene_file(path, kind) {
            self.remove_file(&file);
        }
        if let Some(file) = self.restored.borrow_mut().remove(&(path.to_path_buf(), kind)) {
            self.remove_recovered(&file);
        }
    }

    fn remove_recovered(&self, file: &DraftFile) {
        self.writer.wait();
        let result = (|| {
            let dir = file.path.parent().ok_or_else(|| std::io::Error::other("recovery file has no parent"))?;
            let _guard = DirectoryGuard::acquire(dir)?;
            if file_tx::read_revision(&file.path)? == Some(file.revision) {
                std::fs::remove_file(&file.path)?;
                self.written.borrow_mut().remove(&file.path);
            }
            Ok::<_, std::io::Error>(())
        })();
        if let Err(e) = result {
            log::warn!("cannot remove recovery file '{}': {e}", file.path.display());
        }
    }

    fn remove_file(&self, file: &Path) {
        self.writer.wait();
        self.written.borrow_mut().remove(file);
        let _ = std::fs::remove_file(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_are_kept_per_path() {
        let dir = std::env::temp_dir().join(format!("spark-drafts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = Drafts::at(Some(dir.clone()));
        let (a, b) = (Path::new("/g/a.luau"), Path::new("/g/b.luau"));
        let tab = SceneDraftKind::text_tab();
        assert!(d.read_scene(a, SceneDraftKind::Text, None).is_none());
        d.write_scene(a, tab, "one\ntwo\n", None, false).unwrap();
        assert!(d.read_scene(a, tab, None).is_none(), "a tab does not offer its own last autosave");
        let reopened = SceneDraftKind::text_tab();
        assert_eq!(d.read_scene(a, reopened, None).unwrap().text, "one\ntwo\n");
        d.remove_scene(a, reopened); // Saving a reopened tab cannot retire a different tab's autosave.
        assert_eq!(d.read_scene(a, SceneDraftKind::Text, None).unwrap().text, "one\ntwo\n");
        assert!(d.read_scene(b, SceneDraftKind::Text, None).is_none());
        d.remove_scene(a, tab);
        assert!(d.read_scene(a, SceneDraftKind::Text, None).is_none());
        assert!(Drafts::at(None).read_scene(a, SceneDraftKind::Text, None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unchanged_draft_is_not_written_again() {
        let dir = std::env::temp_dir().join(format!("spark-drafts-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = Drafts::at(Some(dir.clone()));
        let a = Path::new("/g/a.luau");
        let tab = SceneDraftKind::text_tab();
        let write = |text| d.write_scene(a, tab, text, None, false).unwrap();
        let read = || d.read_scene(a, SceneDraftKind::Text, None).map(|draft| draft.text);
        write("x");
        assert_eq!(read().as_deref(), Some("x"));
        // Someone removes the file behind the editor's back: an unchanged text does not write it again.
        std::fs::remove_file(d.scene_file(a, tab).unwrap()).unwrap();
        write("x");
        assert!(read().is_none());
        write("y");
        assert_eq!(read().as_deref(), Some("y"));
        // After a remove the same text is a new draft.
        d.remove_scene(a, tab);
        write("y");
        assert_eq!(read().as_deref(), Some("y"));
        assert_eq!(d.writes(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

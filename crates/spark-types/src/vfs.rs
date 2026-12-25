//! Game files: a folder on disk, or a pack embedded in the executable (`spark build`).
//!
//! Every engine file read (scripts, textures, sounds, models, fonts, shaders, game.toml) goes
//! through [`read`]. When a pack is mounted, paths under its root are served from the pack
//! first and from the disk second (so loose files next to the exe still work, e.g. for mods).
//!
//! Pack layout, appended to the end of the executable:
//! `[entry data ...][index][pack_start: u64][index_start: u64][MAGIC: 8 bytes]`
//! index = `count: u32` then per entry `name_len: u16, name (utf-8, '/' separated), offset: u64,
//! stored: u64, size: u64, method: u8 (0 = stored, 1 = deflate)`; offsets are relative to `pack_start`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use crate::clock::SystemTime;

const MAGIC: &[u8; 8] = b"SPARKPK1";
const FOOTER: u64 = 24;

struct Entry {
    offset: u64,
    stored: u64,
    size: u64,
    deflate: bool,
}

/// Game files packed into an executable.
pub struct Pack {
    file: Mutex<File>,
    start: u64,
    /// Where the index begins: entry data must end before it.
    index_start: u64,
    entries: HashMap<String, Entry>,
    names: Vec<String>,
}

struct Mounted {
    root: PathBuf,
    root_key: String,
    pack: Pack,
}

static MOUNTED: OnceLock<Mounted> = OnceLock::new();

/// Files fetched by the browser build, keyed like [`key_of`]. The web target has no filesystem, so the JS bootstrap
/// fetches every game file over HTTP and registers it here before the game starts.
static WEB_FILES: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);

/// Registers one game file for the browser build (`name` is relative to the game folder, '/' separated).
pub fn web_add_file(root: &Path, name: &str, bytes: Vec<u8>) {
    let key = key_of(&root.join(name));
    let mut files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
    files.get_or_insert_with(HashMap::new).insert(key, bytes);
}

/// Number of files registered by the browser bootstrap (diagnostics for the web runner).
pub fn web_file_count() -> usize {
    WEB_FILES.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map_or(0, HashMap::len)
}

fn from_web(path: &Path) -> Option<Vec<u8>> {
    if let Some(written) = crate::web_disk::read(path) {
        return Some(written);
    }
    let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
    files.as_ref().and_then(|f| f.get(&key_of(path)).cloned())
}

fn web_contains(path: &Path) -> bool {
    if crate::web_disk::size(path).is_some() {
        return true;
    }
    let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
    files.as_ref().is_some_and(|f| f.contains_key(&key_of(path)))
}

/// Whether the page fetched a file below this folder.
pub fn web_has_dir(path: &Path) -> bool {
    let prefix = format!("{}/", key_of(path).trim_end_matches('/'));
    let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
    files.as_ref().is_some_and(|f| f.keys().any(|key| key.starts_with(&prefix)))
}

/// The files of a mod: a folder on disk or one packed file.
pub enum ModFiles {
    Pack(Pack),
    /// Lower-case name ('/' separated) and where the file is.
    Folder(HashMap<String, PathBuf>),
}

impl ModFiles {
    /// The files under `dir` as they are now; links are not followed.
    pub fn folder(dir: &Path) -> Self {
        fn walk(dir: &Path, prefix: &str, out: &mut HashMap<String, PathBuf>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                let name = format!("{prefix}{}", entry.file_name().to_string_lossy().to_lowercase());
                if kind.is_dir() {
                    walk(&entry.path(), &format!("{name}/"), out);
                } else if kind.is_file() {
                    out.insert(name, entry.path());
                }
            }
        }
        let mut files = HashMap::new();
        walk(dir, "", &mut files);
        Self::Folder(files)
    }

    pub fn contains(&self, name: &str) -> bool {
        match self {
            Self::Pack(p) => p.contains(name),
            Self::Folder(f) => f.contains_key(name),
        }
    }

    pub fn read(&self, name: &str) -> Option<Result<Vec<u8>, String>> {
        match self {
            Self::Pack(p) => p.read(name),
            Self::Folder(f) => f.get(name).map(|path| read_disk(path)),
        }
    }

    fn any_under(&self, prefix: &str) -> bool {
        match self {
            Self::Pack(p) => p.entries.keys().any(|k| k.starts_with(prefix)),
            Self::Folder(f) => f.keys().any(|k| k.starts_with(prefix)),
        }
    }
}

struct Addon {
    root_key: String,
    /// `mods/<id>/`: where its files are seen.
    prefix: String,
    files: ModFiles,
}

/// Mods in the order they were mounted: a later one wins.
static MODS: RwLock<Vec<Arc<Addon>>> = RwLock::new(Vec::new());

/// Files of a mod under this folder stand in for the game's own.
const REPLACE: &str = "replace/";
/// The game keeps these whatever a mod brings: they say what the game may do.
const KEPT: &[&str] = &["game.toml"];

/// Makes the files of a mod part of the game at `root`: as `mods/<id>/...`, and those under `replace/` in place of the
/// game's. `id` is a plain folder name in small letters.
pub fn mount_mod(root: &Path, id: &str, files: ModFiles) {
    let addon = Addon { root_key: key_of(root), prefix: format!("mods/{id}/"), files };
    MODS.write().unwrap_or_else(PoisonError::into_inner).push(Arc::new(addon));
}

/// The mod that serves `path`, its number and the name of the file in it.
fn from_mod(path: &Path) -> Option<(usize, Arc<Addon>, String)> {
    let mods = MODS.read().unwrap_or_else(PoisonError::into_inner);
    let root = &mods.first()?.root_key;
    let key = key_of(path);
    let name = if path.is_relative() { key.as_str() } else { key.strip_prefix(root.as_str())?.strip_prefix('/')? };
    mods.iter().enumerate().rev().find_map(|(i, m)| {
        let inside = match name.strip_prefix(&m.prefix) {
            Some(own) => own.to_string(),
            None if KEPT.contains(&name) => return None,
            None => format!("{REPLACE}{name}"),
        };
        m.files.contains(&inside).then(|| (i, m.clone(), inside))
    })
}

/// True when a mod serves the file at `path`.
pub fn in_mod(path: &Path) -> bool {
    from_mod(path).is_some()
}

/// True when a mod has files in the folder `name` (relative to the game).
pub fn mod_has_dir(name: &str) -> bool {
    let name = format!("{}/", name.trim_end_matches('/').to_lowercase());
    MODS.read().unwrap_or_else(PoisonError::into_inner).iter().any(|m| match name.strip_prefix(&m.prefix) {
        Some(own) => m.files.any_under(own),
        None => m.files.any_under(&format!("{REPLACE}{name}")),
    })
}

impl Pack {
    /// The pack embedded in the running executable, if any. In a macOS bundle it is a file of its own ([`BUNDLED`]).
    pub fn embedded() -> Option<Pack> {
        let exe = std::env::current_exe().ok()?;
        let own = Self::open(&exe).ok().flatten();
        #[cfg(target_os = "macos")]
        let own = own.or_else(|| Self::open(&exe.parent()?.parent()?.join(BUNDLED)).ok().flatten());
        own
    }

    /// Reads the pack at the end of `path` (`Ok(None)` = the file has no pack).
    pub fn open(path: &Path) -> Result<Option<Pack>, String> {
        let err = |e: std::io::Error| format!("cannot read pack '{}': {e}", shown(path));
        let mut f = File::open(path).map_err(err)?;
        let Some((start, index)) = footer(&mut f).map_err(err)? else { return Ok(None) };
        let len = pack_end(&mut f).map_err(err)?;
        f.seek(SeekFrom::Start(index)).map_err(err)?;
        let mut buf = Vec::new();
        (&mut f).take(len - FOOTER - index).read_to_end(&mut buf).map_err(err)?;
        let bad = || format!("'{}': damaged game pack (rebuild with spark build)", shown(path));
        let mut r = Reader(&buf);
        let count = r.u32().ok_or_else(bad)?;
        let mut entries = HashMap::new();
        let mut names = Vec::new();
        for _ in 0..count {
            let n = r.u16().ok_or_else(bad)? as usize;
            let name = String::from_utf8(r.bytes(n).ok_or_else(bad)?.to_vec()).map_err(|_| bad())?;
            let e = Entry {
                offset: r.u64().ok_or_else(bad)?,
                stored: r.u64().ok_or_else(bad)?,
                size: r.u64().ok_or_else(bad)?,
                deflate: r.u8().ok_or_else(bad)? == 1,
            };
            entries.insert(name.to_lowercase(), e);
            names.push(name);
        }
        Ok(Some(Pack { file: Mutex::new(f), start, index_start: index, entries, names }))
    }

    /// File names in the pack ('/' separated, as packed).
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(&name.to_lowercase())
    }

    /// A packed folder exists if at least one entry descends from it. Check once when opening a
    /// streamed world, never once per cell. Compare an entire component (not `world2` for `world`).
    pub fn contains_dir(&self, name: &str) -> bool {
        let prefix = format!("{}/", name.trim_end_matches('/').to_lowercase());
        self.entries.keys().any(|key| key.starts_with(&prefix))
    }

    /// Contents of one packed file (`name` is case-insensitive, '/' separated).
    pub fn read(&self, name: &str) -> Option<Result<Vec<u8>, String>> {
        self.read_bounded(name, MAX_FILE_BYTES)
    }

    /// A piece of one packed file. Compressed entries have to be unpacked whole first.
    fn read_range(&self, name: &str, offset: u64, len: usize) -> Option<Result<Vec<u8>, String>> {
        let e = self.entries.get(&name.to_lowercase())?;
        let damaged = || format!("'{name}' is damaged in the game pack (rebuild with spark build)");
        let inside = offset.checked_add(len as u64).is_some_and(|end| end <= e.size)
            && self.start.checked_add(e.offset).and_then(|o| o.checked_add(e.stored)).is_some_and(|end| end <= self.index_start);
        if !inside {
            return Some(Err(damaged()));
        }
        if e.deflate {
            return self
                .read(name)
                .map(|r| r.and_then(|b| b.get(offset as usize..offset as usize + len).map(<[u8]>::to_vec).ok_or_else(damaged)));
        }
        let mut data = vec![0u8; len];
        let mut f = self.file.lock().unwrap_or_else(|p| p.into_inner());
        let read = f.seek(SeekFrom::Start(self.start + e.offset + offset)).and_then(|_| f.read_exact(&mut data));
        Some(read.map(|_| data).map_err(|e| format!("cannot read '{name}' from the game pack: {e}")))
    }

    /// Reject a large on-disk entry or inflated size before allocating either buffer.
    fn read_bounded(&self, name: &str, limit: u64) -> Option<Result<Vec<u8>, String>> {
        let e = self.entries.get(&name.to_lowercase())?;
        // Sizes come from the file: check them before allocating.
        let end = self.start.checked_add(e.offset).and_then(|o| o.checked_add(e.stored));
        if e.stored > MAX_FILE_BYTES || e.size > MAX_FILE_BYTES || end.is_none_or(|end| end > self.index_start) {
            return Some(Err(format!("'{name}' is damaged in the game pack (rebuild with spark build)")));
        }
        if e.stored > limit || e.size > limit {
            return Some(Err(format!("'{name}' exceeds the {limit}-byte asset limit")));
        }
        let mut data = vec![0u8; e.stored as usize];
        let res = {
            let mut f = self.file.lock().unwrap_or_else(|p| p.into_inner());
            f.seek(SeekFrom::Start(self.start + e.offset)).and_then(|_| f.read_exact(&mut data))
        };
        if let Err(e) = res {
            return Some(Err(format!("cannot read '{name}' from the game pack: {e}")));
        }
        if !e.deflate {
            return Some(Ok(data));
        }
        Some(
            miniz_oxide::inflate::decompress_to_vec_with_limit(&data, e.size as usize)
                .map_err(|_| format!("'{name}' is damaged in the game pack")),
        )
    }
}

/// Where the pack lies in `<Name>.app/Contents`: macOS signs a program only when nothing hangs on its end.
pub const BUNDLED: &str = "Resources/game.pack";

/// Where the pack of a file ends. A signature of Windows is added behind it and noted in the head of the program.
fn pack_end(f: &mut File) -> std::io::Result<u64> {
    let len = f.metadata()?.len();
    let mut head = [0u8; 4096];
    f.seek(SeekFrom::Start(0))?;
    let mut have = 0;
    while have < head.len() {
        match f.read(&mut head[have..])? {
            0 => break,
            n => have += n,
        }
    }
    let Some(at) = signature(&head[..have], len) else { return Ok(len) };
    // The signature starts at a multiple of eight; zeros fill the gap.
    let mut tail = [0u8; 16];
    let from = at.saturating_sub(16);
    f.seek(SeekFrom::Start(from))?;
    f.read_exact(&mut tail[..(at - from) as usize])?;
    let gap = (0..8).find(|gap| tail[..16 - gap].ends_with(MAGIC)).unwrap_or(0);
    Ok(at - gap as u64)
}

/// Where the signature of a Windows program of `len` bytes begins, from its first bytes.
fn signature(head: &[u8], len: u64) -> Option<u64> {
    let number = |at: usize| Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?));
    let entry = signature_entry(head)?;
    let (at, size) = (u64::from(number(entry)?), u64::from(number(entry + 4)?));
    (at >= FOOTER && size > 0 && at + size <= len).then_some(at)
}

/// The place in the head of a 64-bit Windows program that says where its signature is.
fn signature_entry(head: &[u8]) -> Option<usize> {
    let pe = u32::from_le_bytes(head.get(0x3c..0x40)?.try_into().ok()?) as usize;
    let known = head.starts_with(b"MZ") && head.get(pe..pe + 4)? == b"PE\0\0" && head.get(pe + 24..pe + 26)? == [0x0b, 0x02];
    known.then_some(pe + 24 + 112 + 4 * 8)
}

/// Takes the signature off a Windows program: it does not fit a changed one, and a pack goes to the end.
pub fn strip_signature(exe: &mut Vec<u8>) {
    let head = &exe[..exe.len().min(4096)];
    if let (Some(at), Some(entry)) = (signature(head, exe.len() as u64), signature_entry(head)) {
        exe.truncate(at as usize);
        exe[entry..entry + 8].fill(0);
    }
}

/// `(pack_start, index_start)` from the footer, if the file ends with one.
fn footer(f: &mut File) -> std::io::Result<Option<(u64, u64)>> {
    let len = pack_end(f)?;
    if len < FOOTER {
        return Ok(None);
    }
    f.seek(SeekFrom::Start(len - FOOTER))?;
    let mut b = [0u8; FOOTER as usize];
    f.read_exact(&mut b)?;
    if &b[16..] != MAGIC {
        return Ok(None);
    }
    let start = u64::from_le_bytes(b[0..8].try_into().unwrap());
    let index = u64::from_le_bytes(b[8..16].try_into().unwrap());
    if start > index || index > len - FOOTER {
        return Ok(None);
    }
    Ok(Some((start, index)))
}

/// Size of `exe` without an appended pack (to rebuild from an executable that already has one).
pub fn strip_pack(exe: &[u8]) -> &[u8] {
    let n = exe.len();
    if n < FOOTER as usize || &exe[n - 8..] != MAGIC {
        return exe;
    }
    let start = u64::from_le_bytes(exe[n - 24..n - 16].try_into().unwrap()) as usize;
    if start <= n { &exe[..start] } else { exe }
}

/// The pack at the end of `exe` as a file of its own.
pub fn detach_pack(exe: &[u8]) -> Vec<u8> {
    let start = strip_pack(exe).len();
    let mut pack = exe[start..].to_vec();
    if let Some(at) = pack.len().checked_sub(FOOTER as usize) {
        // The places in the footer count from the beginning of the file.
        for at in [at, at + 8] {
            let place = u64::from_le_bytes(pack[at..at + 8].try_into().unwrap()).saturating_sub(start as u64);
            pack[at..at + 8].copy_from_slice(&place.to_le_bytes());
        }
    }
    pack
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.bytes(2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
    }
    fn u32(&mut self) -> Option<u32> {
        self.bytes(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.bytes(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
}

/// Builds a pack: add files, then [`PackWriter::finish`] appends it to an executable image.
#[derive(Default)]
pub struct PackWriter {
    data: Vec<u8>,
    index: Vec<u8>,
    count: u32,
    /// Sum of original file sizes.
    pub raw_bytes: u64,
    /// Lower-case name -> name, to refuse names that differ only in case.
    names: HashMap<String, String>,
}

pub mod module;

/// Extensions (lower case) of the files a game reads: code, settings, levels, prefabs, images, models, sounds,
/// shaders, fonts, texts. A tool that shows the game (the editor's preview) rebuilds it when one of these changes.
pub const GAME_FILE_EXTENSIONS: &[&str] = &[
    "luau",
    "lua",
    "toml",
    "json",
    "csv",
    "scene",
    "prefab",
    "png",
    "jpg",
    "jpeg",
    "webp",
    "bmp",
    "ktx2",
    "ies",
    "cube",
    "hdr",
    "exr",
    "glb",
    "gltf",
    "fbx",
    "blend",
    "obj",
    "wav",
    "ogg",
    "mp3",
    "flac",
    "wgsl",
    "ttf",
    "otf",
    "bin",
    "spmdl",
    "sptex",
    "spvgm",
    "tmj",
    "tsj",
    "spv",
    "sparkgi",
    "sparklight",
];

/// True when `path` is a file a game reads (see [`GAME_FILE_EXTENSIONS`]).
pub fn is_game_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| GAME_FILE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Already compressed formats: deflate would only cost time.
const STORED_EXT: &[&str] = &["png", "jpg", "jpeg", "ogg", "mp3", "flac", "webp", "zip", "gz", "ktx2", "basis", "spmdl", "sptex", "spvgm"];

impl PackWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one file under `name` ('/' separated, relative to the game folder). Names in a pack are looked up without
    /// case (as on Windows and macOS), so two names that differ only in case are an error, and so is a file above the
    /// size a game may read.
    pub fn add(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("'{name}' is {} MiB; a game reads at most {} MiB per file", bytes.len() >> 20, MAX_FILE_BYTES >> 20));
        }
        if let Some(other) = self.names.insert(name.to_lowercase(), name.to_string()) {
            return Err(format!("'{name}' and '{other}' differ only in case: a packed game cannot tell them apart (rename one of them)"));
        }
        let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let packed = if STORED_EXT.contains(&ext.as_str()) || bytes.len() < 64 {
            None
        } else {
            let c = miniz_oxide::deflate::compress_to_vec(bytes, 6);
            (c.len() < bytes.len() - bytes.len() / 20).then_some(c)
        };
        let offset = self.data.len() as u64;
        let deflate = packed.is_some();
        let stored = packed.as_deref().unwrap_or(bytes);
        self.data.extend_from_slice(stored);
        self.index.extend_from_slice(&(name.len() as u16).to_le_bytes());
        self.index.extend_from_slice(name.as_bytes());
        self.index.extend_from_slice(&offset.to_le_bytes());
        self.index.extend_from_slice(&(stored.len() as u64).to_le_bytes());
        self.index.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        self.index.push(deflate as u8);
        self.count += 1;
        self.raw_bytes += bytes.len() as u64;
        Ok(())
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    /// `exe` (any old pack removed) + this pack.
    pub fn finish(self, exe: &[u8]) -> Vec<u8> {
        let exe = strip_pack(exe);
        let start = exe.len() as u64;
        let mut out = Vec::with_capacity(exe.len() + self.data.len() + self.index.len() + 32);
        out.extend_from_slice(exe);
        out.extend_from_slice(&self.data);
        let index_start = out.len() as u64;
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&self.index);
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&index_start.to_le_bytes());
        out.extend_from_slice(MAGIC);
        out
    }
}

/// Serves files under `root` from `pack` for the rest of the process (once; later calls are ignored).
pub fn mount(root: &Path, pack: Pack) {
    let root_key = key_of(root);
    let _ = MOUNTED.set(Mounted { root: root.to_path_buf(), root_key, pack });
}

/// True when the game runs from a pack embedded in the executable.
pub fn is_packed() -> bool {
    MOUNTED.get().is_some()
}

/// Root folder of the mounted pack (the executable's folder).
pub fn pack_root() -> Option<&'static Path> {
    MOUNTED.get().map(|m| m.root.as_path())
}

/// The index mounted at this exact game root. Identity recovery must not mix in
/// unrelated loose files next to the executable when looking for a rename.
pub fn mounted_pack(root: &Path) -> Option<&'static Pack> {
    let m = MOUNTED.get()?;
    (root.is_absolute() == m.root.is_absolute() && key_of(root) == m.root_key).then_some(&m.pack)
}

/// A path as people read it: without the `\\?\` that Windows puts before a resolved one.
pub fn shown(path: &Path) -> String {
    let s = path.display().to_string();
    if let Some(share) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
}

/// Lowercase, '/' separated, `.` / `..` resolved.
pub(crate) fn key_of(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut prefix = String::new();
    for c in path.components() {
        match c {
            Component::Prefix(p) => {
                // `\\?\C:` and `C:` are the same folder.
                let s = p.as_os_str().to_string_lossy().to_lowercase();
                prefix = s.trim_start_matches(r"\\?\").to_string();
            }
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(n) => parts.push(n.to_string_lossy().to_lowercase()),
        }
    }
    let body = parts.join("/");
    if prefix.is_empty() { body } else { format!("{prefix}/{body}") }
}

/// The pack name for `path`, if it lies under the mounted root (or is relative).
fn pack_name(m: &Mounted, path: &Path) -> Option<String> {
    if path.is_relative() {
        return Some(key_of(path));
    }
    let k = key_of(path);
    k.strip_prefix(&m.root_key).and_then(|r| r.strip_prefix('/')).map(str::to_string)
}

fn from_pack(path: &Path) -> Option<Result<Vec<u8>, String>> {
    let m = MOUNTED.get()?;
    let name = pack_name(m, path)?;
    m.pack.read(&name)
}

/// Largest single game file the engine reads (scripts, images, models, sounds, fonts): 1 GiB.
pub const MAX_FILE_BYTES: u64 = 1 << 30;

/// A path written in game code (`"assets/hero.png"`, `"./sfx/hit.wav"`) as a game-relative path,
/// '/' separated, with `.` / `..` resolved.
///
/// Game code may only reach files inside the game folder, so this rejects absolute paths (`/etc/x`,
/// `C:\x`, `\\server\share`), drive-relative paths (`C:x`), anything with `:` (Windows drive letters and
/// NTFS streams), NUL bytes and `..` that leaves the game folder. Both '/' and '\' separate folders.
pub fn game_relative(path: &str) -> Result<String, String> {
    let bad = |why: &str| {
        Err(format!(
            "'{path}': {why}. Game code can only open files inside the game folder; use a path relative to it, \
             e.g. \"assets/hero.png\""
        ))
    };
    if path.is_empty() {
        return bad("empty path");
    }
    if path.contains('\0') {
        return bad("contains a NUL byte");
    }
    if path.contains(':') {
        return bad("drive letters, URLs and ':' are not allowed");
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return bad("absolute paths are not allowed");
    }
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split(['/', '\\']) {
        match p {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return bad("'..' goes above the game folder");
                }
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return bad("needs a file name");
    }
    Ok(parts.join("/"))
}

/// Resolves a dependency written relative to its owning file, rather than to the game folder.
/// Both paths use game-file conventions; `..` may leave the owner's directory but not the game.
pub fn asset_relative(owner: &str, dependency: &str) -> Result<String, String> {
    if dependency.is_empty() || dependency.starts_with(['/', '\\']) {
        return Err(format!("'{dependency}': expected a path relative to '{owner}'"));
    }
    let owner = game_relative(owner)?;
    match owner.rsplit_once('/') {
        Some((folder, _)) => game_relative(&format!("{folder}/{dependency}")),
        None => game_relative(dependency),
    }
}

/// [`game_relative`] joined to the game folder `root`.
pub fn jail(root: &Path, path: &str) -> Result<PathBuf, String> {
    Ok(root.join(game_relative(path)?))
}

/// Optional generated asset with a format-specific size limit. An installed pack is authoritative:
/// a missing cache should fall back to live data, not a possibly unrelated loose file beside the exe.
pub fn read_cache(root: &Path, relative: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let name = game_relative(relative)?;
    let limit = limit.min(MAX_FILE_BYTES);
    if let Some((_, m, name)) = from_mod(&root.join(&name)) {
        return match m.files.read(&name) {
            Some(Ok(bytes)) if bytes.len() as u64 > limit => Err(format!("'{name}' exceeds the {limit}-byte asset limit")),
            other => other.transpose(),
        };
    }
    if let Some(pack) = mounted_pack(root) {
        return pack.read_bounded(&name, limit).transpose();
    }
    let path = cache_path(root, &name)?;
    let err = |e: std::io::Error| format!("cannot read '{name}': {e}");
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e)),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(err)?;
    if bytes.len() as u64 > limit {
        return Err(format!("'{name}' exceeds the {limit}-byte asset limit"));
    }
    Ok(Some(bytes))
}

/// Check every existing component for the loose-file cache reader and authoring writer. Do not
/// follow a directory link or Windows junction into a location outside the project.
pub fn cache_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let mut path = root.to_path_buf();
    let name = game_relative(relative)?;
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        if part.ends_with(['.', ' ']) {
            return Err(format!("'{name}': invalid cache path component"));
        }
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(format!("'{name}': cache path contains a reparse point"));
                    }
                }
                if (parts.peek().is_some() && !meta.is_dir()) || (parts.peek().is_none() && !meta.is_file()) {
                    return Err(format!("'{name}': expected regular directories and a file, not links"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("'{name}': {e}")),
        }
    }
    Ok(path)
}

/// Contents of a game file (browser overlay, pack, then disk).
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    if let Some(bytes) = from_web(path) {
        return Ok(bytes);
    }
    if let Some((_, m, name)) = from_mod(path)
        && let Some(r) = m.files.read(&name)
    {
        return r;
    }
    if let Some(r) = from_pack(path) {
        return r;
    }
    read_disk(path)
}

fn read_disk(path: &Path) -> Result<Vec<u8>, String> {
    let err = |e: std::io::Error| format!("cannot read '{}': {e}", shown(path));
    let len = std::fs::metadata(path).map_err(err)?.len();
    if len > MAX_FILE_BYTES {
        return Err(format!("'{}' is {} MiB; the limit is {} MiB per file", shown(path), len >> 20, MAX_FILE_BYTES >> 20));
    }
    std::fs::read(path).map_err(err)
}

/// `len` bytes of a game file from `offset` on, from the same place as [`read`]. Large files that are read piece by piece
/// (cluster pages) never enter memory whole: a pack keeps their extension uncompressed.
pub fn read_range(path: &Path, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    let end = offset.checked_add(len as u64).filter(|_| len as u64 <= MAX_FILE_BYTES);
    let part = |bytes: Vec<u8>| {
        let range = offset as usize..end.unwrap_or(u64::MAX) as usize;
        bytes.get(range).map(<[u8]>::to_vec).ok_or_else(|| format!("'{}' is shorter than expected", shown(path)))
    };
    if web_contains(path) {
        let written = crate::web_disk::read(path);
        let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
        return match (written, files.as_ref().and_then(|f| f.get(&key_of(path)))) {
            (Some(bytes), _) => part(bytes),
            (None, Some(bytes)) => bytes
                .get(offset as usize..end.unwrap_or(u64::MAX) as usize)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| format!("'{}' is shorter than expected", shown(path))),
            (None, None) => Err(format!("cannot read '{}'", shown(path))),
        };
    }
    if let Some((_, m, name)) = from_mod(path) {
        match &m.files {
            ModFiles::Pack(p) => {
                if let Some(r) = p.read_range(&name, offset, len) {
                    return r;
                }
            }
            ModFiles::Folder(f) => {
                if let Some(real) = f.get(&name) {
                    return read_disk_range(real, offset, len);
                }
            }
        }
    }
    if let Some(m) = MOUNTED.get()
        && let Some(name) = pack_name(m, path)
        && let Some(r) = m.pack.read_range(&name, offset, len)
    {
        return r;
    }
    read_disk_range(path, offset, len)
}

fn read_disk_range(path: &Path, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    let err = |e: std::io::Error| format!("cannot read '{}': {e}", shown(path));
    let mut file = File::open(path).map_err(err)?;
    // The length of the file bounds the allocation, whatever a damaged table asks for.
    if offset.checked_add(len as u64).is_none_or(|end| file.metadata().is_ok_and(|m| end > m.len())) {
        return Err(format!("'{}' is shorter than expected", shown(path)));
    }
    file.seek(SeekFrom::Start(offset)).map_err(err)?;
    let mut bytes = vec![0u8; len];
    file.read_exact(&mut bytes).map_err(err)?;
    Ok(bytes)
}

/// A text file, without a UTF-8 BOM (Windows editors like to add one; Luau and TOML reject it).
pub fn read_string(path: &Path) -> Result<String, String> {
    let bytes = read(path)?;
    let s = String::from_utf8(bytes).map_err(|_| format!("'{}' is not UTF-8 text", shown(path)))?;
    Ok(match s.strip_prefix('\u{feff}') {
        Some(t) => t.to_string(),
        None => s,
    })
}

#[derive(PartialEq, Eq)]
enum Layer {
    Web,
    Mod(usize),
    Pack,
    Disk,
}

// Follow the same precedence as `read`, including relative paths used by embedded hosts.
fn layer(path: &Path) -> Layer {
    if web_contains(path) {
        return Layer::Web;
    }
    if let Some((i, ..)) = from_mod(path) {
        return Layer::Mod(i);
    }
    if let Some(m) = MOUNTED.get()
        && pack_name(m, path).is_some_and(|n| m.pack.contains(&n))
    {
        return Layer::Pack;
    }
    Layer::Disk
}

/// Whether two paths resolve through the same file provider. An optional derivative of a
/// packed file must not fall through to a neighbour on disk. Two loose paths match even
/// after one is deleted, so hot reload can still invalidate a removed cache.
pub fn same_layer(source: &Path, companion: &Path) -> bool {
    layer(source) == layer(companion)
}

/// Read one companion within an asset's own directory and provider. A packed
/// asset cannot fall back to loose data, or vice versa. For disk files, apply
/// the same component checks as the cache reader before opening anything.
pub fn read_companion(owner: &Path, relative: &str) -> Result<Vec<u8>, String> {
    let relative = game_relative(relative)?;
    let dir = owner.parent().unwrap_or(Path::new(""));
    let path = dir.join(&relative);
    let provider = layer(owner);
    if layer(&path) != provider {
        return Err(format!("'{relative}' is not in the same asset layer as the model"));
    }
    if provider == Layer::Disk {
        cache_path(dir, &relative)?;
    }
    read(&path)
}

/// True if the file exists in the browser overlay, the pack or on disk.
pub fn is_file(path: &Path) -> bool {
    layer(path) != Layer::Disk || path.is_file()
}

/// Modification time on disk; `None` for packed and browser files (they never change, so no hot reload).
pub fn modified(path: &Path) -> Option<SystemTime> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((_, m, name)) = from_mod(path)
        && let ModFiles::Folder(files) = &m.files
    {
        return files.get(&name).and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
    }
    if layer(path) != Layer::Disk {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        // The browser overlay is fixed when the page declares it, and bare wasm has no filesystem clock.
        let _ = path;
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::metadata(path).and_then(|m| m.modified()).ok()
    }
}

/// Size in bytes of a game file as stored (browser overlay, pack, then disk); `None` when there is no such file.
pub fn size(path: &Path) -> Option<u64> {
    if let Some(written) = crate::web_disk::size(path) {
        return Some(written);
    }
    {
        let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = files.as_ref().and_then(|f| f.get(&key_of(path))) {
            return Some(n.len() as u64);
        }
    }
    if let Some((_, m, name)) = from_mod(path) {
        return match &m.files {
            ModFiles::Pack(p) => p.entries.get(&name).map(|e| e.stored),
            ModFiles::Folder(f) => f.get(&name).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()),
        };
    }
    if let Some(m) = MOUNTED.get()
        && let Some(n) = pack_name(m, path)
        && let Some(e) = m.pack.entries.get(&n.to_lowercase())
    {
        return Some(e.stored);
    }
    std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len())
}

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
use std::sync::{Mutex, OnceLock};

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
    let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
    files.as_ref().and_then(|f| f.get(&key_of(path)).cloned())
}

fn web_contains(path: &Path) -> bool {
    let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
    files.as_ref().is_some_and(|f| f.contains_key(&key_of(path)))
}

impl Pack {
    /// The pack embedded in the running executable, if any.
    pub fn embedded() -> Option<Pack> {
        Self::open(&std::env::current_exe().ok()?).ok().flatten()
    }

    /// Reads the pack at the end of `path` (`Ok(None)` = the file has no pack).
    pub fn open(path: &Path) -> Result<Option<Pack>, String> {
        let err = |e: std::io::Error| format!("cannot read pack '{}': {e}", path.display());
        let mut f = File::open(path).map_err(err)?;
        let Some((start, index)) = footer(&mut f).map_err(err)? else { return Ok(None) };
        f.seek(SeekFrom::Start(index)).map_err(err)?;
        let len = f.metadata().map_err(err)?.len();
        let mut buf = Vec::new();
        (&mut f).take(len - FOOTER - index).read_to_end(&mut buf).map_err(err)?;
        let bad = || format!("'{}': damaged game pack (rebuild with spark build)", path.display());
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

/// `(pack_start, index_start)` from the footer, if the file ends with one.
fn footer(f: &mut File) -> std::io::Result<Option<(u64, u64)>> {
    let len = f.metadata()?.len();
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
    "luau", "lua", "toml", "json", "csv", "scene", "prefab", "png", "jpg", "jpeg", "webp", "bmp", "ktx2", "hdr", "glb", "gltf", "fbx",
    "obj", "wav", "ogg", "mp3", "flac", "wgsl", "ttf", "otf", "bin", "spmdl", "sptex", "tmj", "tsj", "spv", "sparkgi",
];

/// True when `path` is a file a game reads (see [`GAME_FILE_EXTENSIONS`]).
pub fn is_game_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| GAME_FILE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Already compressed formats: deflate would only cost time.
const STORED_EXT: &[&str] = &["png", "jpg", "jpeg", "ogg", "mp3", "flac", "webp", "zip", "gz", "ktx2", "basis", "spmdl", "sptex"];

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

/// Lowercase, '/' separated, `.` / `..` resolved.
fn key_of(path: &Path) -> String {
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
    if let Some(r) = from_pack(path) {
        return r;
    }
    let err = |e: std::io::Error| format!("cannot read '{}': {e}", path.display());
    let len = std::fs::metadata(path).map_err(err)?.len();
    if len > MAX_FILE_BYTES {
        return Err(format!("'{}' is {} MiB; the limit is {} MiB per file", path.display(), len >> 20, MAX_FILE_BYTES >> 20));
    }
    std::fs::read(path).map_err(err)
}

/// A text file, without a UTF-8 BOM (Windows editors like to add one; Luau and TOML reject it).
pub fn read_string(path: &Path) -> Result<String, String> {
    let bytes = read(path)?;
    let s = String::from_utf8(bytes).map_err(|_| format!("'{}' is not UTF-8 text", path.display()))?;
    Ok(match s.strip_prefix('\u{feff}') {
        Some(t) => t.to_string(),
        None => s,
    })
}

#[derive(PartialEq, Eq)]
enum Layer {
    Web,
    Pack,
    Disk,
}

// Follow the same precedence as `read`, including relative paths used by embedded hosts.
fn layer(path: &Path) -> Layer {
    if web_contains(path) {
        return Layer::Web;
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
    {
        let files = WEB_FILES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = files.as_ref().and_then(|f| f.get(&key_of(path))) {
            return Some(n.len() as u64);
        }
    }
    if let Some(m) = MOUNTED.get()
        && let Some(n) = pack_name(m, path)
        && let Some(e) = m.pack.entries.get(&n.to_lowercase())
    {
        return Some(e.stored);
    }
    std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_formats_are_game_files() {
        for f in ["levels/a.scene", "prefabs/Door.PREFAB", "models/x.fbx", "src/main.luau", "t.png", "text/en.csv", "map.tmj", "atlas.TSJ"]
        {
            assert!(is_game_file(Path::new(f)), "{f}");
        }
        for f in ["error.log", ".spark/editor.json.tmp", "notes.md", "noext"] {
            assert!(!is_game_file(Path::new(f)), "{f}");
        }
    }

    #[test]
    fn asset_paths_use_the_owning_file_without_escaping_the_game() {
        assert_eq!(asset_relative("maps/area/level.tmj", "../tiles\\forest.tsj").unwrap(), "maps/tiles/forest.tsj");
        assert_eq!(asset_relative("level.tmj", "./forest.tsj").unwrap(), "forest.tsj");
        for bad in ["/atlas.png", "\\atlas.png", "../../atlas.png", "C:atlas.png", "file:///atlas.png", ""] {
            assert!(asset_relative("maps/tiles.tsj", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pack_roundtrip() {
        let mut w = PackWriter::new();
        let text = "print('hi')\n".repeat(50);
        w.add("main.luau", text.as_bytes()).unwrap();
        w.add("src/Player.luau", b"return {}").unwrap();
        w.add("assets/a.png", &[1, 2, 3]).unwrap();
        let exe = b"MZ fake exe".to_vec();
        let out = w.finish(&exe);
        // Rebuilding from a packed exe drops the old pack.
        assert_eq!(strip_pack(&out), &exe[..]);
        let dir = std::env::temp_dir().join(format!("spark-vfs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("game.exe");
        std::fs::write(&file, &out).unwrap();
        let pack = Pack::open(&file).unwrap().expect("has a pack");
        assert_eq!(pack.read("main.luau").unwrap().unwrap(), text.as_bytes());
        assert!(pack.read_bounded("main.luau", 4).unwrap().is_err());
        assert_eq!(pack.read("SRC/player.luau").unwrap().unwrap(), b"return {}");
        assert_eq!(pack.read("assets/a.png").unwrap().unwrap(), vec![1, 2, 3]);
        assert!(pack.read("nope").is_none());
        assert!(pack.contains_dir("ASSETS"));
        assert!(!pack.contains_dir("asset"));
        assert!(!pack.contains_dir("assets/a.png"));
        assert_eq!(pack.names().len(), 3);
        std::fs::write(dir.join("plain.exe"), &exe).unwrap();
        assert!(Pack::open(&dir.join("plain.exe")).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_that_differ_only_in_case_are_refused() {
        let mut w = PackWriter::new();
        w.add("assets/Hero.png", &[1]).unwrap();
        let e = w.add("assets/hero.png", &[2]).unwrap_err();
        assert!(e.contains("differ only in case") && e.contains("Hero.png"), "{e}");
        assert_eq!(w.count(), 1);
    }

    #[test]
    fn game_relative_paths_stay_in_the_game_folder() {
        assert_eq!(game_relative("assets/a.png").unwrap(), "assets/a.png");
        assert_eq!(game_relative("./assets\\x/../b.png").unwrap(), "assets/b.png");
        for bad in [
            "/etc/passwd",
            "../../../etc/passwd",
            "a/../../x",
            "C:/Windows/win.ini",
            "C:x",
            "./C:/Windows/win",
            "\\\\server\\share\\x",
            "\\x",
            "a.png:stream",
            "file:///etc/passwd",
            "",
            ".",
            "a\0b",
        ] {
            let e = game_relative(bad).unwrap_err();
            assert!(e.contains("inside the game folder"), "{bad}: {e}");
        }
        let root = Path::new("game");
        assert_eq!(jail(root, "x/y.wav").unwrap(), root.join("x/y.wav"));
    }

    #[test]
    fn damaged_pack_sizes_do_not_allocate() {
        let mut w = PackWriter::new();
        w.add("a.txt", b"hello").unwrap();
        let mut out = w.finish(b"EXE");
        // Index entry: count(4) name_len(2) "a.txt"(5) offset(8) stored(8) size(8) method(1).
        let index_start = u64::from_le_bytes(out[out.len() - 16..out.len() - 8].try_into().unwrap()) as usize;
        let stored_at = index_start + 4 + 2 + 5 + 8;
        out[stored_at..stored_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        let dir = std::env::temp_dir().join(format!("spark-vfs-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("bad.exe");
        std::fs::write(&file, &out).unwrap();
        let pack = Pack::open(&file).unwrap().expect("has a pack");
        assert!(pack.read("a.txt").unwrap().unwrap_err().contains("damaged"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_overlay_serves_registered_files() {
        let root = PathBuf::from(format!("/spark-web-{}", std::process::id()));
        web_add_file(&root, "assets/hero.txt", b"hi".to_vec());
        let path = root.join("assets/hero.txt");
        assert_eq!(read(&path).unwrap(), b"hi");
        assert!(is_file(&path));
        assert_eq!(size(&path), Some(2));
        assert_eq!(modified(&path), None);
        assert_eq!(read_string(&path).unwrap(), "hi");
        assert!(read(&root.join("assets/missing.txt")).is_err());
        assert!(!is_file(&root.join("assets/missing.txt")));
        assert_eq!(web_file_count(), 1);
    }

    #[test]
    fn keys() {
        assert_eq!(key_of(Path::new("a/./b/../C.png")), "a/c.png");
        if cfg!(windows) {
            assert_eq!(key_of(Path::new(r"\\?\C:\Games\X")), key_of(Path::new(r"C:\games\x")));
        }
    }
}

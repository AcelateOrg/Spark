//! Stable asset ids (GUID) and the import cache that maps them to files.
//!
//! A scene names an asset by a *reference*: either `guid:<32 hex digits>`, which survives a rename of the file, or a
//! project path (`tex/wall.png`), which is the migration form and stays valid forever. The import cache
//! (`<Assets::root>/spark.import_cache`, tab separated text, one asset per line, sorted by guid) remembers which guid a
//! file has and what it last hashed; `spark assets --update` writes it and it is safe to commit.
//!
//! An entry is *persisted* when the sidecar file knows it (read from it, or written by [`GuidStore::save`]). A store
//! also keeps entries this session merely *registered* (`Assets::load_texture` of a path); only persisted entries may
//! be emitted as `guid:` references, so a writer never rewrites a file just because the engine loaded an asset.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::file_tx::{self, Revision};
use crate::sha256::{Sha256, hex};
use crate::vfs;

/// Name of the import cache inside a game folder.
pub const IMPORT_CACHE_FILE: &str = "spark.import_cache";

/// First line of the import cache.
const CACHE_HEADER: &str = "# spark import cache: stable asset ids (GUID). Written by \u{60}spark assets --update\u{60}; safe to commit.";

/// Format version the engine reads and writes.
const CACHE_VERSION: &str = "1";

/// Prefix of an identity reference.
const GUID_PREFIX: &str = "guid:";

/// Folders a rename search never looks into (never an asset, and possibly huge).
const SKIP_DIRS: [&str; 3] = [".git", "target", ".spark"];

/// A stable asset id: 16 bytes, shown as 32 lowercase hex digits.
///
/// A scene value is that hex string (`guid:<hex>` where an asset is allowed), see [`AssetGuid::reference`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetGuid([u8; 16]);

impl AssetGuid {
    /// The id of a project path: the first 16 bytes of the SHA-256 of `"spark-asset\0" + normalized path`.
    ///
    /// Deterministic, so two sessions that see the same file under the same path agree on its id without a cache.
    pub fn from_path(path: &str) -> AssetGuid {
        let mut hash = Sha256::new();
        hash.update(b"spark-asset\0");
        hash.update(normalize_path(path).as_bytes());
        let digest = hash.finalize();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        AssetGuid(bytes)
    }

    /// The original path-derived id may still belong to a file moved elsewhere.
    /// Keep that identity and choose a deterministic unused id for this new file.
    pub fn available_for_path(path: &str, occupied: impl Fn(AssetGuid) -> bool) -> Self {
        let path = normalize_path(path);
        let mut guid = Self::from_path(&path);
        let mut attempt = 0u64;
        while occupied(guid) {
            attempt += 1;
            // A NUL cannot occur in a real project path.
            guid = Self::from_path(&format!("{path}\0{attempt}"));
        }
        guid
    }

    pub fn from_bytes(bytes: [u8; 16]) -> AssetGuid {
        AssetGuid(bytes)
    }

    pub fn bytes(&self) -> [u8; 16] {
        self.0
    }

    /// The 32 lowercase hex digits (the same text [`std::fmt::Display`] writes).
    pub fn hex(&self) -> String {
        hex(&self.0)
    }

    /// The reference a document carries where an asset path is allowed: `guid:<32 hex>`.
    pub fn reference(&self) -> String {
        format!("guid:{}", self.hex())
    }
}

impl std::fmt::Display for AssetGuid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.hex())
    }
}

impl std::str::FromStr for AssetGuid {
    type Err = String;

    fn from_str(text: &str) -> Result<AssetGuid, String> {
        Ok(AssetGuid(parse_hex(text)?))
    }
}

/// A guid is a string in a document, so it serializes as its 32 hex digits.
impl serde::Serialize for AssetGuid {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl<'de> serde::Deserialize<'de> for AssetGuid {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<AssetGuid, D::Error> {
        struct HexVisitor;

        impl serde::de::Visitor<'_> for HexVisitor {
            type Value = AssetGuid;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a stable asset id as 32 hex digits")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<AssetGuid, E> {
                text.parse::<AssetGuid>().map_err(serde::de::Error::custom)
            }
        }

        deserializer.deserialize_str(HexVisitor)
    }
}

/// The guid a reference names, or [`None`] when it is not `guid:<32 hex>` (a plain project path, say).
pub fn guid_of_reference(reference: &str) -> Option<AssetGuid> {
    let body = reference.get(GUID_PREFIX.len()..).filter(|_| is_guid_reference(reference))?;
    body.parse().ok()
}

/// True when the text is shaped like an identity reference (`guid:` and a body), whether or not the body is a valid id.
///
/// A caller that gets [`true`] but no [`guid_of_reference`] has a damaged reference to report, not a path to load.
pub fn is_guid_reference(reference: &str) -> bool {
    reference.get(..GUID_PREFIX.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(GUID_PREFIX))
}

/// A project path with `/` separators: backslashes become slashes, `.` and empty parts go, `..` folds away.
///
/// The same text for the same file on every platform, so a guid made from it does not depend on the OS.
pub fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else {
                    parts.push(part);
                }
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// One line of the import cache: an asset, the file it lives in now, and what it hashed when the line was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuidEntry {
    pub guid: AssetGuid,
    /// Project path, `/` separated, relative to the store's root.
    pub path: String,
    /// Lowercase hex SHA-256 of the file ([`None`] when the line has `-`): what a rename is recognised by.
    pub sha256: Option<String>,
}

/// What [`GuidStore::resolve`] found: the id, the path it means *now* and whether the entry was moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub guid: AssetGuid,
    /// Project path the reference means now (`/` separated, relative to the root).
    pub path: String,
    /// The file was renamed (the entry's path was rewritten in memory).
    pub moved: bool,
}

/// The import cache of one game folder: guid -> (path, sha256).
///
/// Cheap to keep: [`GuidStore::load`] is one text file, an empty store when there is none.
#[derive(Clone, Debug, Default)]
pub struct GuidStore {
    root: PathBuf,
    /// Guid -> entry, in guid order (the sidecar order).
    entries: BTreeMap<AssetGuid, GuidEntry>,
    /// The entries the sidecar file knows: the only ones a writer may emit as `guid:` references.
    persisted: BTreeSet<AssetGuid>,
    /// The exact bytes read from disk; never overwrite another writer's cache.
    revision: Option<Revision>,
}

impl GuidStore {
    /// An empty store for `root` that reads nothing (see [`GuidStore::load`]).
    pub fn new(root: impl AsRef<Path>) -> GuidStore {
        GuidStore { root: root.as_ref().to_path_buf(), entries: BTreeMap::new(), persisted: BTreeSet::new(), revision: None }
    }

    /// Reads `<root>/spark.import_cache`. A missing file is an empty store; a malformed line is an error that names it.
    pub fn load(root: impl AsRef<Path>) -> Result<GuidStore, String> {
        let mut store = GuidStore::new(root);
        if store.root.as_os_str().is_empty() {
            // No game folder bound yet (a bare `Assets::new()`): never read a file from the current directory.
            return Ok(store);
        }
        let path = store.file_path();
        // A packed game's identity index and all its rename candidates must come
        // from the same pack, even if a stale loose copy is next to the player.
        let bytes = if let Some(pack) = vfs::mounted_pack(&store.root) {
            let Some(contents) = pack.read(IMPORT_CACHE_FILE) else { return Ok(store) };
            contents?
        } else {
            if !vfs::is_file(&path) {
                return Ok(store);
            }
            vfs::read(&path)?
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| format!("'{}' is not UTF-8 text", path.display()))?;
        store.parse(text.trim_start_matches('\u{feff}'), &path)?;
        store.revision = Some(Revision::of(&bytes));
        Ok(store)
    }

    /// Reads a sidecar text without touching the disk (tools and tests).
    pub fn from_text(root: impl AsRef<Path>, text: &str) -> Result<GuidStore, String> {
        let mut store = GuidStore::new(root);
        let path = store.file_path();
        store.parse(text.trim_start_matches('\u{feff}'), &path)?;
        store.revision = Some(Revision::of(text.as_bytes()));
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// True when the store was loaded for `root` (an [`Assets`](crate::Assets) compares it before trusting the paths).
    pub fn matches_root(&self, root: &Path) -> bool {
        self.root.is_absolute() == root.is_absolute()
            && normalize_path(&self.root.to_string_lossy()) == normalize_path(&root.to_string_lossy())
    }

    pub fn file_path(&self) -> PathBuf {
        self.root.join(IMPORT_CACHE_FILE)
    }

    /// The entries with their ids, in guid order.
    pub fn entries(&self) -> impl Iterator<Item = (AssetGuid, &GuidEntry)> {
        self.entries.iter().map(|(guid, entry)| (*guid, entry))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, guid: AssetGuid) -> Option<&GuidEntry> {
        self.entries.get(&guid)
    }

    /// The id the cache has for a project path (registered in memory or persisted).
    pub fn guid_of_path(&self, path: &str) -> Option<AssetGuid> {
        let path = self.to_relative(path);
        self.entries.values().find(|entry| entry.path == path).map(|entry| entry.guid)
    }

    /// The same as [`GuidStore::guid_of_path`], the name tools read better.
    pub fn guid_for_path(&self, path: &str) -> Option<AssetGuid> {
        self.guid_of_path(path)
    }

    /// Drops an entry: the file is gone, or `spark assets --update` removed it from the cache.
    pub fn forget(&mut self, guid: AssetGuid) -> bool {
        self.persisted.remove(&guid);
        self.entries.remove(&guid).is_some()
    }

    /// The id of a path the sidecar file knows: what a writer may emit as a `guid:` reference.
    pub fn persisted_guid_of(&self, path: &str) -> Option<AssetGuid> {
        let guid = self.guid_of_path(path)?;
        self.is_persisted(guid).then_some(guid)
    }

    /// True when the sidecar knows this entry (read from it, or written by [`GuidStore::save`]).
    pub fn is_persisted(&self, guid: AssetGuid) -> bool {
        self.persisted.contains(&guid)
    }

    /// Registers a project path **in memory only**: the engine seeing a path in a document does not make its id one a
    /// writer may emit, so a scene save never rewrites a file because an asset was loaded.
    ///
    /// Hashes the file when the cache holds persisted entries (a rename is only ever recognised against those).
    pub fn remember(&mut self, path: &str) -> AssetGuid {
        let path = self.to_relative(path);
        if let Some(guid) = self.entries.values().find(|entry| entry.path == path).map(|entry| entry.guid) {
            return guid;
        }
        let sha256 = if self.persisted.is_empty() { None } else { self.sha_of(&path) };
        self.upsert(&path, sha256, None)
    }

    /// Registers a project path as the sidecar's to keep (`spark assets --update`), with the sha256 it already computed.
    pub fn register(&mut self, path: &str, sha256: Option<String>) -> AssetGuid {
        self.register_with_hint(path, sha256, None)
    }

    /// Keep the registry's known identity when rebuilding a missing cache. Existing cache rows
    /// and recognised moves take precedence over a hint, and no id is assigned twice.
    pub fn register_with_hint(&mut self, path: &str, sha256: Option<String>, hint: Option<AssetGuid>) -> AssetGuid {
        let guid = self.upsert(&self.to_relative(path), sha256, hint);
        self.persisted.insert(guid);
        guid
    }

    /// Inserts or updates the entry of a path, following a move when the sha256 says the file only changed its name.
    fn upsert(&mut self, path: &str, sha256: Option<String>, hint: Option<AssetGuid>) -> AssetGuid {
        if let Some(entry) = self.entries.values_mut().find(|entry| entry.path == path) {
            if sha256.is_some() {
                entry.sha256 = sha256;
            }
            return entry.guid;
        }
        if let Some(guid) = self.guid_of_moved_file(path, sha256.as_deref(), hint.is_none()) {
            return guid;
        }
        let guid = hint
            .filter(|guid| !self.entries.contains_key(guid))
            .unwrap_or_else(|| AssetGuid::available_for_path(path, |id| self.entries.contains_key(&id)));
        self.entries.insert(guid, GuidEntry { guid, path: path.to_string(), sha256 });
        guid
    }

    /// Record an explicit move in memory before refreshing hashes. A moved glTF or Tiled file
    /// can change its own contents when its dependency paths are rewritten.
    pub fn move_path(&mut self, from: &str, to: &str) -> Result<(), String> {
        let guid = self.guid_of_path(from).ok_or_else(|| format!("no import cache entry for '{from}'"))?;
        if self.guid_of_path(to).is_some_and(|other| other != guid) {
            return Err(format!("'{to}' already has a different asset id"));
        }
        let path = self.to_relative(to);
        let entry = self.entries.get_mut(&guid).ok_or_else(|| format!("no import cache entry for '{from}'"))?;
        entry.path = path;
        Ok(())
    }

    /// Registers a path *and* writes it to the sidecar on [`GuidStore::save`] (what `spark assets --update` does).
    ///
    /// Hashes the file, so a later rename can be recognised. Errors name the file when it cannot be read.
    pub fn persist(&mut self, path: &str) -> Result<AssetGuid, String> {
        let path = self.to_relative(path);
        let sha256 =
            self.sha_of(&path).ok_or_else(|| format!("cannot read '{}' to record its sha256 (root '{}')", path, self.root.display()))?;
        let guid = self.upsert(&path, Some(sha256), None);
        self.persisted.insert(guid);
        Ok(guid)
    }

    /// Resolves a reference to the file it means now: `guid:<hex>` (rename aware) or a path (registered as an alias).
    pub fn resolve(&mut self, reference: &str) -> Result<Resolved, String> {
        if is_guid_reference(reference) {
            let guid = guid_of_reference(reference)
                .ok_or_else(|| format!("'{reference}' is not a stable asset id: expected \"guid:\" and 32 hex digits"))?;
            return self.resolve_guid_inner(guid, reference);
        }
        let path = self.to_relative(reference);
        if let Some(guid) = self.entries.values().find(|entry| entry.path == path).map(|entry| entry.guid) {
            if self.exists(&path) {
                return Ok(Resolved { guid, path, moved: false });
            }
            // The file this path named is gone: follow it to where it went, like any other reference to the asset.
            return self.resolve_guid_inner(guid, reference);
        }
        let sha256 = if self.persisted.is_empty() { None } else { self.sha_of(&path) };
        let guid = self.upsert(&path, sha256, None);
        Ok(Resolved { guid, path, moved: false })
    }

    /// Whether the file exists in the game's identity namespace.
    pub fn exists(&self, path: &str) -> bool {
        let Ok(name) = vfs::game_relative(path) else { return false };
        match vfs::mounted_pack(&self.root) {
            Some(pack) => pack.contains(&name),
            None => vfs::is_file(&self.root.join(name)),
        }
    }

    /// Writes the sidecar canonically: the header, the version, then the persisted entries sorted by guid.
    ///
    /// Saving twice with no change writes the same bytes, so `spark assets --update` does not dirty a tree.
    pub fn save(&mut self) -> Result<(), String> {
        let path = self.file_path();
        let text = self.to_text();
        self.revision = Some(file_tx::save(&path, self.revision, text.as_bytes()).map_err(|e| e.to_string())?);
        Ok(())
    }

    /// The sidecar text [`GuidStore::save`] writes.
    pub fn to_text(&self) -> String {
        let mut out = String::from(CACHE_HEADER);
        out.push('\n');
        out.push_str("version\t");
        out.push_str(CACHE_VERSION);
        out.push('\n');
        for guid in &self.persisted {
            let Some(entry) = self.entries.get(guid) else { continue };
            out.push_str(&entry.guid.hex());
            out.push('\t');
            out.push_str(&entry.path);
            out.push('\t');
            out.push_str(entry.sha256.as_deref().unwrap_or("-"));
            out.push('\n');
        }
        out
    }

    fn parse(&mut self, text: &str, path: &Path) -> Result<(), String> {
        let bad = |line: usize, message: &str| format!("'{}': line {line}: {message}", path.display());
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split('\t');
            let first = fields.next().unwrap_or_default();
            if first == "version" {
                let value = fields.next().ok_or_else(|| bad(number, "version needs a number after a tab"))?;
                if fields.next().is_some() {
                    return Err(bad(number, "version takes nothing after its number"));
                }
                if value.trim() != CACHE_VERSION {
                    return Err(bad(number, &format!("unsupported import cache version '{value}'; this engine reads {CACHE_VERSION}")));
                }
                continue;
            }
            let field_path = fields.next().ok_or_else(|| bad(number, "expected <guid>, a tab, <path>, a tab, <sha256 or ->"))?;
            let field_sha = fields.next().ok_or_else(|| bad(number, "expected <guid>, a tab, <path>, a tab, <sha256 or ->"))?;
            if fields.next().is_some() {
                return Err(bad(number, "too many tab separated fields"));
            }
            let guid: AssetGuid = first.parse().map_err(|e: String| bad(number, &e))?;
            let rel = vfs::game_relative(field_path).map_err(|why| bad(number, &why))?;
            let sha256 = match field_sha.trim() {
                "-" => None,
                sha if is_sha256(sha) => Some(sha.to_ascii_lowercase()),
                sha => return Err(bad(number, &format!("'{sha}' is not a 64 hex digit sha256 or '-'"))),
            };
            if self.entries.contains_key(&guid) {
                return Err(bad(number, &format!("'{guid}' is already in the cache")));
            }
            if let Some(other) = self.entries.values().find(|entry| entry.path == rel) {
                return Err(bad(number, &format!("'{rel}' is already the file of '{}'", other.guid)));
            }
            self.entries.insert(guid, GuidEntry { guid, path: rel, sha256 });
            self.persisted.insert(guid);
        }
        Ok(())
    }

    /// Resolves a guid the cache knows to the file it means now (rename aware).
    pub fn resolve_guid(&mut self, guid: AssetGuid) -> Result<Resolved, String> {
        let reference = guid.reference();
        self.resolve_guid_inner(guid, &reference)
    }

    fn resolve_guid_inner(&mut self, guid: AssetGuid, reference: &str) -> Result<Resolved, String> {
        let Some(entry) = self.entries.get(&guid) else {
            return Err(format!(
                "reference '{reference}' names asset '{guid}', which the import cache does not know ('{}')",
                self.file_path().display()
            ));
        };
        let path = entry.path.clone();
        let sha256 = entry.sha256.clone();
        if self.exists(&path) {
            return Ok(Resolved { guid, path, moved: false });
        }
        let found = match sha256 {
            Some(sha) => self.missing_with_sha(&sha).and_then(|_| self.find_by_sha(&sha)).map_err(|why| {
                format!("asset '{guid}' (reference '{reference}') was at '{path}'; ambiguous rename: {why}")
            })?.ok_or_else(|| {
                format!(
                    "asset '{guid}' (reference '{reference}') was at '{path}', which is gone, and no file under '{}' has its sha256 {sha}",
                    self.root.display()
                )
            })?,
            None => self
                .find_by_name(&path)
                .map_err(|candidates| {
                    format!(
                        "asset '{guid}' (reference '{reference}') was at '{path}', which is gone; it has no sha256 in the cache and {} files under '{}' have that name ({})",
                        candidates.len(),
                        self.root.display(),
                        candidates.join(", ")
                    )
                })?
                .ok_or_else(|| {
                    format!(
                        "asset '{guid}' (reference '{reference}') was at '{path}', which is gone, and no file with that name is under '{}'",
                        self.root.display()
                    )
                })?,
        };
        if let Some(other) = self.guid_of_path(&found)
            && other != guid
        {
            return Err(format!("asset '{guid}': '{found}' is already registered as '{other}'"));
        }
        if let Some(entry) = self.entries.get_mut(&guid) {
            entry.path = found.clone();
        }
        Ok(Resolved { guid, path: found, moved: true })
    }

    /// A file with another path whose sha256 is this one (a rename), among the persisted entries whose file is gone.
    fn guid_of_moved_file(&mut self, path: &str, sha256: Option<&str>, verify_destination: bool) -> Option<AssetGuid> {
        let sha256 = sha256?;
        let guid = self.missing_with_sha(sha256).ok()??;
        // A path alias may be loaded before the GUID. Do not let load order choose
        // between two byte-identical copies. Registry reconciliation supplies its
        // own explicit hints and has already scanned the project.
        if verify_destination && self.find_by_sha(sha256).ok().flatten().as_deref() != Some(path) {
            return None;
        }
        if let Some(entry) = self.entries.get_mut(&guid) {
            entry.path = path.to_string();
        }
        Some(guid)
    }

    fn missing_with_sha(&self, sha256: &str) -> Result<Option<AssetGuid>, String> {
        let mut missing = self.persisted.iter().copied().filter(|guid| {
            self.entries.get(guid).is_some_and(|entry| entry.sha256.as_deref() == Some(sha256) && !self.exists(&entry.path))
        });
        let first = missing.next();
        if let (Some(a), Some(b)) = (first, missing.next()) {
            return Err(format!("missing assets '{a}' and '{b}' have the same sha256 {sha256}"));
        }
        Ok(first)
    }

    /// Never reassign a path already owned by a different identity. Most entries
    /// in a packed project are known, so avoid decompressing and hashing them.
    fn candidates(&self) -> Vec<String> {
        let folded = cfg!(windows) || vfs::mounted_pack(&self.root).is_some();
        let key = |name: &str| if folded { name.to_lowercase() } else { name.to_owned() };
        let claimed: BTreeSet<_> = self.persisted.iter().filter_map(|guid| self.entries.get(guid)).map(|entry| key(&entry.path)).collect();
        let mut files = files_under(&self.root);
        files.retain(|name| !claimed.contains(&key(name)));
        files
    }

    fn find_by_sha(&self, sha256: &str) -> Result<Option<String>, String> {
        let mut matches = self.candidates().into_iter().filter(|path| self.sha_of(path).as_deref() == Some(sha256));
        let first = matches.next();
        if let (Some(a), Some(b)) = (&first, matches.next()) {
            return Err(format!("'{a}' and '{b}' have the same sha256 {sha256}"));
        }
        Ok(first)
    }

    /// The one file with that name in the game folder, [`None`] when there is none, [`Err(candidates)`] when the name
    /// is ambiguous.
    fn find_by_name(&self, path: &str) -> Result<Option<String>, Vec<String>> {
        let name = Path::new(path).file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
        let found: Vec<String> = self
            .candidates()
            .into_iter()
            .filter(|candidate| Path::new(candidate).file_name().is_some_and(|other| other == name.as_str()))
            .collect();
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            _ => Err(found),
        }
    }

    fn sha_of(&self, path: &str) -> Option<String> {
        let name = vfs::game_relative(path).ok()?;
        let bytes = match vfs::mounted_pack(&self.root) {
            Some(pack) => pack.read(&name)?.ok()?,
            None => vfs::read(&self.root.join(name)).ok()?,
        };
        let mut hash = Sha256::new();
        hash.update(&bytes);
        Some(hex(&hash.finalize()))
    }

    /// Relative names are already project-relative, even when the first component matches
    /// the project folder. Only an absolute input can include the root to strip.
    fn to_relative(&self, path: &str) -> String {
        let normalized = normalize_path(path);
        if !Path::new(path).is_absolute() || self.root.as_os_str().is_empty() {
            return normalized;
        }
        let Ok(root) = std::path::absolute(&self.root) else { return normalized };
        let root = normalize_path(&root.to_string_lossy());
        match strip_root(&normalized, &root) {
            Some(rest) => rest.to_owned(),
            None => normalized,
        }
    }
}

/// Compare complete path components, including canonical and ordinary Windows spellings.
fn strip_root<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    fn comparable(s: &str) -> &str {
        if cfg!(windows) { s.strip_prefix("?/UNC/").or_else(|| s.strip_prefix("?/")).unwrap_or(s) } else { s }
    }
    let root = comparable(root);
    let (prefix, rest) = comparable(path).split_at_checked(root.len())?;
    if prefix == root || cfg!(windows) && prefix.eq_ignore_ascii_case(root) { rest.strip_prefix('/') } else { None }
}

/// Every file under `root` as a project path (sorted, so a search finds the same file every time).
fn files_under(root: &Path) -> Vec<String> {
    if let Some(pack) = vfs::mounted_pack(root) {
        let mut names: Vec<_> = pack
            .names()
            .iter()
            .filter(|name| vfs::game_relative(name).is_ok_and(|clean| clean == name.as_str()))
            .filter(|name| !name.rsplit('/').skip(1).any(|folder| SKIP_DIRS.contains(&folder)))
            .cloned()
            .collect();
        names.sort();
        return names;
    }
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.contains([':', '\\']) {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            // Do not descend into directory junctions or other reparse points.
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                let Ok(meta) = entry.metadata() else { continue };
                if meta.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            let relative = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if kind.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                stack.push((entry.path(), relative));
            } else if kind.is_file() {
                out.push(relative);
            }
        }
    }
    out.sort();
    out
}

fn parse_hex(text: &str) -> Result<[u8; 16], String> {
    let bytes = text.as_bytes();
    if bytes.len() != 32 {
        return Err(format!("a stable asset id is 32 hex digits, got {} characters", bytes.len()));
    }
    let mut out = [0u8; 16];
    for (index, slot) in out.iter_mut().enumerate() {
        let pair = bytes.get(2 * index..2 * index + 2).ok_or_else(|| format!("'{text}' is not 32 hex digits"))?;
        let [high, low] = pair else { return Err(format!("'{text}' is not 32 hex digits")) };
        *slot = (hex_digit(*high) << 4) | hex_digit(*low);
    }
    Ok(out)
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

/// True for 64 hex digits (the text a non-`-` sha256 field must be).
fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

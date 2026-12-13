//! The asset registry of a game (Gate 2): what files the game owns, their content hashes, stable ids that survive
//! renames and edits, and which scripts, scenes and prefabs refer to which file.
//!
//! - [`scan`] lists the asset files of a game folder with size, SHA-256 and kind.
//! - [`Registry`] is `spark.assets.toml`: one stable id (`a0001`) per asset. [`reconcile`] compares it with a scan:
//!   a new path is *added*, a path with a new hash is *modified* (same id), a unique match between a missing and a new
//!   path is a *rename* (same id). An ambiguous match is never published as a guessed rename.
//! - [`references`] reads the paths (and the `guid:<32 hex>` identity references) in scripts, scenes, prefabs,
//!   `game.toml`, glTF and Tiled JSON files and resolves the ones that name an asset; the ones that do not resolve are
//!   *broken* (with a suggestion where the file went).
//!
//! Every asset has two names: the stable [`AssetGuid`] the engine knows (its import cache `spark.import_cache`, written
//! by `spark assets --update`) and the human `a0001` id. An engine reference is `guid:<32 hex>`; a path is the alias
//! and keeps loading forever, so old files and old readers stay valid. `spark.assets.toml` records the guid of every
//! asset, so the registry and the engine cache cannot disagree. A registry written before guids existed (no
//! `guid = "..."` lines) still reads: each asset gets `AssetGuid::from_path`, the same id the engine would assign, and
//! the next `--update` writes it out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub use spark_core::assets::guid::{AssetGuid, GuidStore, IMPORT_CACHE_FILE};
use spark_core::assets::guid::{guid_of_reference, is_guid_reference};
use spark_core::file_tx::{self, DirectoryGuard, Revision};

use crate::sha256::{Sha256, hex};

pub mod validate;

/// Name of the registry file in the game folder.
pub const REGISTRY_FILE: &str = "spark.assets.toml";

/// Directory names ignored by the scanner and by the editor's import toolbar.
pub const SKIP_DIRS: &[&str] = &["dist", "target", "node_modules", "screenshots", "docs", "tests"];

/// `(extension, kind)` of every file the registry tracks.
const KINDS: &[(&str, &str)] = &[
    ("tga", "texture"),
    ("hdr", "texture"),
    ("gltf", "model"),
    ("glb", "model"),
    ("bin", "data"),
    ("fbx", "model"),
    ("obj", "model"),
    ("wgsl", "shader"),
    ("ogg", "audio"),
    ("wav", "audio"),
    ("mp3", "audio"),
    ("flac", "audio"),
    ("spv", "video"),
    ("ttf", "font"),
    ("otf", "font"),
    ("tmx", "tilemap"),
    ("tmj", "tilemap"),
    ("tsj", "tileset"),
    ("csv", "data"),
    ("scene", "scene"),
    ("prefab", "prefab"),
];

/// The kind of a file by its extension (`None`: not an asset).
pub fn kind_of(path: &str) -> Option<&'static str> {
    let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
    if spark_core::ImageData::SOURCE_EXTENSIONS.contains(&ext.as_str()) {
        return Some("texture");
    }
    KINDS.iter().find(|(e, _)| *e == ext).map(|(_, k)| *k)
}

/// One file of the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Path relative to the game folder, with `/`.
    pub path: String,
    pub size: u64,
    /// SHA-256 of the content, lowercase hex.
    pub sha256: String,
    pub kind: &'static str,
}

/// An entry with its stable id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registered {
    /// The human id (`a0001`), unique within the game's registry.
    pub id: String,
    /// The engine's stable identity for the asset; a rename keeps it (see `spark.import_cache`).
    pub guid: AssetGuid,
    pub entry: Entry,
}

/// The contents of `spark.assets.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    /// The number the next new asset gets (`a0001` is 1).
    pub next_id: u64,
    pub assets: Vec<Registered>,
}

/// What differs between a registry and the files on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Added { path: String },
    Removed { id: String, path: String },
    Renamed { id: String, from: String, to: String },
    Modified { id: String, path: String },
}

/// A string in a source file that names an asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The file that contains the string (relative path).
    pub from: String,
    pub line: u32,
    /// The string as written.
    pub text: String,
    /// The asset it resolves to; `None` when no such asset exists (broken).
    pub resolved: Option<String>,
    /// For a broken reference: an asset that probably is the one meant.
    pub suggestion: Option<String>,
}

/// The files of a game folder that the registry tracks, sorted by path.
pub fn scan(dir: &Path) -> Result<Vec<Entry>, String> {
    scan_matching(dir, |_, _| true)
}

/// Enumerate with the registry's exact spelling and link exclusions, but only
/// read and hash the files needed by this operation.
pub(crate) fn scan_matching(dir: &Path, mut include: impl FnMut(&str, &'static str) -> bool) -> Result<Vec<Entry>, String> {
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    let mut out = Vec::new();
    for rel in files {
        let Some(kind) = kind_of(&rel) else { continue };
        if !include(&rel, kind) {
            continue;
        }
        let full = dir.join(&rel);
        let bytes = std::fs::read(&full).map_err(|e| format!("cannot read '{}': {e}", full.display()))?;
        let mut h = Sha256::new();
        h.update(&bytes);
        out.push(Entry { path: rel, size: bytes.len() as u64, sha256: hex(&h.finalize()), kind });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = read.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let Ok(kind) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk(root, &e.path(), out);
            }
        } else if kind.is_file()
            && let Ok(rel) = e.path().strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

impl Registry {
    /// The registry as the text of `spark.assets.toml`.
    pub fn to_toml(&self) -> String {
        let mut s = String::from(
            "# The assets of this game with stable ids. Written by `spark assets --update`; commit it.\n\
             # A renamed or edited file keeps its id; `spark assets` lists what changed since this file was written.\n",
        );
        s.push_str(&format!("format_version = 1\nnext_id = {}\n", self.next_id));
        for a in &self.assets {
            s.push_str(&format!(
                "\n[[asset]]\nid = \"{}\"\nguid = \"{}\"\npath = \"{}\"\nsha256 = \"{}\"\nsize = {}\nkind = \"{}\"\n",
                a.id,
                a.guid,
                a.entry.path.replace('\\', "\\\\").replace('"', "\\\""),
                a.entry.sha256,
                a.entry.size,
                a.entry.kind
            ));
        }
        s
    }

    /// Reads `spark.assets.toml` of the game folder; a missing file is an empty registry.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(REGISTRY_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("cannot read '{}': {e}", path.display())),
        };
        Self::parse(&text).map_err(|e| format!("{REGISTRY_FILE}: {e}"))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let table: toml::Table = text.parse().map_err(|e| format!("{e}"))?;
        match table.get("format_version").and_then(toml::Value::as_integer) {
            Some(1) => {}
            Some(v) => return Err(format!("format_version {v} is not supported (this Spark reads 1)")),
            None => return Err("format_version is missing".into()),
        }
        let next_id = table.get("next_id").and_then(toml::Value::as_integer).filter(|n| *n >= 1).ok_or("next_id is missing")? as u64;
        let mut assets = Vec::new();
        let mut ids = BTreeSet::new();
        let mut paths = BTreeSet::new();
        for (n, a) in table.get("asset").and_then(toml::Value::as_array).into_iter().flatten().enumerate() {
            let field =
                |k: &str| a.get(k).and_then(toml::Value::as_str).map(str::to_string).ok_or(format!("asset #{}: '{k}' is missing", n + 1));
            let (id, path, sha256) = (field("id")?, field("path")?, field("sha256")?);
            // A registry written before asset guids existed has no `guid` line: the asset gets the same id the engine
            // would assign for its path, so reading an old file is not an error and `--update` can write it out.
            let guid = match a.get("guid").and_then(toml::Value::as_str) {
                Some(text) => text.parse::<AssetGuid>().map_err(|e| format!("asset #{}: 'guid': {e}", n + 1))?,
                None => AssetGuid::from_path(&path),
            };
            let size =
                a.get("size").and_then(toml::Value::as_integer).filter(|s| *s >= 0).ok_or(format!("asset #{}: 'size' is missing", n + 1))?
                    as u64;
            let kind = kind_of(&path).ok_or(format!("asset '{path}' has no known asset extension"))?;
            if !ids.insert(id.clone()) {
                return Err(format!("the id '{id}' is used twice"));
            }
            if !paths.insert(path.clone()) {
                return Err(format!("the path '{path}' is listed twice"));
            }
            assets.push(Registered { guid, id, entry: Entry { path, size, sha256, kind } });
        }
        Ok(Self { next_id, assets })
    }

    /// Writes the registry atomically (temp file, then rename).
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        write_reference(&dir.join(REGISTRY_FILE), self.to_toml().as_bytes())
    }

    /// The id of the asset at `path`.
    pub fn id_of(&self, path: &str) -> Option<&str> {
        self.assets.iter().find(|a| a.entry.path == path).map(|a| a.id.as_str())
    }

    /// The engine guid of the asset at `path`.
    pub fn guid_of(&self, path: &str) -> Option<AssetGuid> {
        self.assets.iter().find(|a| a.entry.path == path).map(|a| a.guid)
    }

    /// The guid of the asset with this human id (`a0001`).
    pub fn guid_by_id(&self, id: &str) -> Option<AssetGuid> {
        self.assets.iter().find(|a| a.id == id).map(|a| a.guid)
    }
}

/// A matching hash is evidence of a move only after existing paths have been claimed, and
/// only if there is exactly one possible source AND destination. Group by digest like GuidStore.
#[derive(Default)]
struct HandMoves {
    destinations: BTreeMap<String, String>,
    conflict: Option<String>,
}

impl HandMoves {
    fn infer<'a>(index: &str, old: impl Iterator<Item = (&'a str, Option<&'a str>)>, files: &[Entry]) -> Self {
        let mut unclaimed: BTreeMap<_, _> = files.iter().map(|e| (e.path.as_str(), e)).collect();
        let mut missing = BTreeMap::<&str, Vec<&str>>::new();
        for (path, sha) in old {
            if unclaimed.remove(path).is_none()
                && let Some(sha) = sha
            {
                missing.entry(sha).or_default().push(path);
            }
        }
        let mut added = BTreeMap::<&str, Vec<&Entry>>::new();
        for file in unclaimed.into_values().filter(|e| missing.contains_key(e.sha256.as_str())) {
            added.entry(&file.sha256).or_default().push(file);
        }
        let mut moves = Self::default();
        for (sha, new) in added {
            let old = &missing[sha];
            if let ([from], [to]) = (old.as_slice(), new.as_slice()) {
                if kind_of(from) == Some(to.kind) {
                    moves.destinations.insert((*from).to_owned(), to.path.clone());
                }
            } else if moves.conflict.is_none() {
                moves.conflict = Some(format!(
                    "SPK-1609: ambiguous asset rename in {index}: {} missing path(s) including '{}' and {} new path(s) including '{}' \
                     share SHA-256 {sha}; restore the original paths, then use 'spark assets . --rename OLD NEW' for each intended move",
                    old.len(),
                    old[0],
                    new.len(),
                    new[0].path
                ));
            }
        }
        moves
    }

    fn registry(old: &Registry, files: &[Entry]) -> Self {
        Self::infer(REGISTRY_FILE, old.assets.iter().map(|a| (a.entry.path.as_str(), Some(a.entry.sha256.as_str()))), files)
    }
}

/// A preview shows ambiguous groups as removals and additions, not invented moves. Updating
/// either index refuses such a group until the author identifies the intended originals.
pub fn reconcile(old: &Registry, scan: &[Entry]) -> (Registry, Vec<Change>) {
    reconcile_with(old, scan, &HandMoves::registry(old, scan))
}

fn reconcile_with(old: &Registry, scan: &[Entry], moves: &HandMoves) -> (Registry, Vec<Change>) {
    let mut changes = Vec::new();
    let mut fresh: BTreeMap<&str, &Entry> = scan.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut result = Vec::new();
    for a in &old.assets {
        let path = &a.entry.path;
        let destination = moves.destinations.get(path).unwrap_or(path);
        let Some(now) = fresh.remove(destination.as_str()) else {
            changes.push(Change::Removed { id: a.id.clone(), path: path.clone() });
            continue;
        };
        if destination != path {
            changes.push(Change::Renamed { id: a.id.clone(), from: path.clone(), to: destination.clone() });
        } else if now.sha256 != a.entry.sha256 {
            changes.push(Change::Modified { id: a.id.clone(), path: path.clone() });
        }
        result.push(Registered { id: a.id.clone(), guid: a.guid, entry: now.clone() });
    }
    let mut next = old.next_id.max(1);
    let mut occupied: BTreeSet<_> = old.assets.iter().map(|asset| asset.guid).collect();
    for e in fresh.into_values() {
        changes.push(Change::Added { path: e.path.clone() });
        let guid = AssetGuid::available_for_path(&e.path, |id| occupied.contains(&id));
        occupied.insert(guid);
        result.push(Registered { id: format!("a{next:04}"), guid, entry: e.clone() });
        next += 1;
    }
    result.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
    changes.sort_by_key(|c| match c {
        Change::Added { path } | Change::Removed { path, .. } | Change::Modified { path, .. } => path.clone(),
        Change::Renamed { to, .. } => to.clone(),
    });
    (Registry { next_id: next, assets: result }, changes)
}

/// Extensions of the files whose string literals are read for references.
const SOURCE_EXTS: &[&str] = &["luau", "lua", "scene", "prefab", "toml", "gltf", "glb", "tmj", "tsj"];

fn is_model_source(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gltf") || ext.eq_ignore_ascii_case("glb"))
}

struct ModelSource<'a> {
    json: serde_json::Value,
    binary_tail: Option<&'a [u8]>,
}

impl<'a> ModelSource<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.starts_with(b"glTF") {
            let header = bytes.get(..20)?;
            let u32_at = |offset: usize| -> Option<u32> { Some(u32::from_le_bytes(header.get(offset..offset + 4)?.try_into().ok()?)) };
            if u32_at(4)? != 2 || u32_at(8)? as usize != bytes.len() || &header[16..20] != b"JSON" {
                return None;
            }
            let end = 20usize.checked_add(u32_at(12)? as usize)?;
            Some(Self { json: serde_json::from_slice(bytes.get(20..end)?).ok()?, binary_tail: Some(bytes.get(end..)?) })
        } else {
            Some(Self { json: serde_json::from_slice(bytes).ok()?, binary_tail: None })
        }
    }

    fn uris(&mut self) -> impl Iterator<Item = &mut serde_json::Value> {
        self.json
            .as_object_mut()
            .into_iter()
            .flat_map(|object| object.iter_mut())
            .filter(|(key, _)| matches!(key.as_str(), "buffers" | "images"))
            .flat_map(|(_, value)| value.as_array_mut().into_iter().flatten())
            .filter_map(|entry| entry.get_mut("uri"))
    }

    fn encode(self) -> Result<Vec<u8>, String> {
        let Some(tail) = self.binary_tail else {
            return serde_json::to_vec_pretty(&self.json).map_err(|error| error.to_string());
        };
        let mut json = serde_json::to_vec(&self.json).map_err(|error| error.to_string())?;
        json.resize(json.len().next_multiple_of(4), b' ');
        let json_len = u32::try_from(json.len()).map_err(|_| "GLB JSON is too large")?;
        let size = u32::try_from(20 + json.len() + tail.len()).map_err(|_| "GLB is too large")?;
        let mut bytes = Vec::with_capacity(size as usize);
        bytes.extend_from_slice(b"glTF");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&json_len.to_le_bytes());
        bytes.extend_from_slice(b"JSON");
        bytes.extend_from_slice(&json);
        bytes.extend_from_slice(tail);
        Ok(bytes)
    }
}

/// Whether the glTF 2.0 source can be copied without fetching sibling buffers or images.
/// This checks packaging, not geometry; the model importer still validates the asset itself.
pub fn standalone_model_source(bytes: &[u8]) -> bool {
    let Some(mut source) = ModelSource::parse(bytes) else { return false };
    if source.json.pointer("/asset/version").and_then(|v| v.as_str()) != Some("2.0") {
        return false;
    }
    source.uris().all(|uri| uri.as_str().is_some_and(|text| text.starts_with("data:")))
}

fn model_target(folder: &str, uri: &str) -> Option<String> {
    let local = spark_core::model::external_model_path(uri)?;
    join(folder, &local.to_str()?.replace('\\', "/"))
}

fn model_uri(path: &str) -> String {
    use std::fmt::Write;
    let mut uri = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

#[derive(Clone, Copy)]
enum TiledSource {
    Map,
    Tileset,
}

impl TiledSource {
    fn of(path: &str) -> Option<Self> {
        let (_, ext) = path.rsplit_once('.')?;
        if ext.eq_ignore_ascii_case("tmj") {
            Some(Self::Map)
        } else if ext.eq_ignore_ascii_case("tsj") {
            Some(Self::Tileset)
        } else {
            None
        }
    }

    fn paths(self, json: &mut serde_json::Value) -> Vec<&mut serde_json::Value> {
        match self {
            Self::Map => json
                .get_mut("tilesets")
                .and_then(serde_json::Value::as_array_mut)
                .into_iter()
                .flatten()
                .filter_map(|set| {
                    let key = if set.get("source").is_some() { "source" } else { "image" };
                    set.get_mut(key)
                })
                .collect(),
            Self::Tileset => json.get_mut("image").into_iter().collect(),
        }
    }
}

/// Known loads use the game root. Module paths and unknown literals keep their previous relative lookup.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LiteralContext {
    GamePath,
    Module,
    AttachedScript,
    Path,
    Prose,
    Unknown,
}

fn literal_context(prefix: &str, luau: bool) -> LiteralContext {
    use LiteralContext::*;
    let prefix = prefix.trim_end();
    if luau {
        // Luau also accepts a single string argument without parentheses.
        let callee = prefix.strip_suffix('(').unwrap_or(prefix);
        let separator = |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':'));
        let name = callee.trim_end().rsplit(separator).next().unwrap_or("");
        match name {
            "print" | "warn" | "error" | "test.step" => return Prose,
            "require" => return Module,
            _ if name.ends_with(":attach_script") => return AttachedScript,
            "scene.save" | "scene.snapshot" | "storage.write" | "fs.write" => return Prose,
            "spawn" | "scene.load" | "Texture.load" | "Texture.load_async" | "Model.load" | "Model.load_async" | "Shader.load"
            | "Font.load" | "Tilemap.load" | "Material.texture" | "draw.sprite" | "sound.play" | "Video.load" | "locale.load"
            | "Skeleton2d.load" | "asset" => return GamePath,
            _ => {}
        }
    } else if let Some(key) = prefix.strip_suffix('=') {
        // This may be one key of an inline recipe: `lod = [{ distance = 10, asset = "..." }]`.
        let name = key.trim_end().rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
        match name {
            "asset"
            | "path"
            | "prefab"
            | "texture"
            | "shader"
            | "normal_map"
            | "orm_map"
            | "emissive_map"
            | "sheen_color_map"
            | "sheen_roughness_map"
            | "cubemap" => return Path,
            "name" | "title" | "description" => return Prose,
            _ => {}
        }
    }
    Unknown
}

/// Different calls on the same line can give identical strings different meanings. Keep the byte position for rename only.
struct ScriptSite {
    offset: usize,
    game_path: bool,
}

/// Definite loads in inline API options, not every user table with a key named "texture".
/// Walk only code between strings; comments are already blank. Each frame keeps the start of
/// its current argument/field so a nested call, table or subscript cannot borrow its parent's role.
fn luau_table_paths(text: &str, strings: Vec<std::ops::Range<usize>>) -> BTreeSet<usize> {
    #[derive(Clone, Copy)]
    enum Scope {
        Call(usize, usize),
        Texture,
        Maps,
        Terrain,
        Layers,
        Layer,
        Sprites,
        Other,
    }
    use Scope::*;

    fn word(s: &str) -> (&str, &str) {
        let s = s.trim_end();
        let rest = s.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        (rest.trim_end(), &s[rest.len()..])
    }
    fn options(prefix: &str, arg: usize) -> Scope {
        let (rest, name) = word(prefix);
        let (before, owner) = match rest.strip_suffix('.') {
            Some(receiver) => word(receiver),
            None => (rest, ""),
        };
        if before.ends_with(['.', ':']) || (owner.is_empty() && rest.ends_with('.')) {
            return Other;
        }
        match (owner, name, arg) {
            ("decals", "add", 0) | ("Tilemap", "new", 0) | ("line", "create", 1) | ("trail", "attach", 1) => Texture,
            ("", "spawn", 1 | 2) | ("", "group", 0) => Maps,
            ("draw", "sprites", 0) => Sprites,
            ("terrain", "create", 0) => Terrain,
            _ => Other,
        }
    }
    fn key(prefix: &str) -> &str {
        let Some(key) = prefix.trim().strip_suffix('=') else { return "" };
        let key = key.trim_end();
        let Some(inner) = key.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else { return key };
        let inner = inner.trim();
        ['\'', '"'].into_iter().find_map(|q| inner.strip_prefix(q)?.strip_suffix(q)).unwrap_or("")
    }

    let mut paths = BTreeSet::new();
    let mut stack: Vec<(Scope, usize)> = Vec::new();
    let mut cursor = 0;
    for span in strings {
        for (i, &byte) in text.as_bytes()[cursor..span.start].iter().enumerate() {
            let at = cursor + i;
            match byte {
                b'(' => stack.push((Call(at, 0), at + 1)),
                b'[' => stack.push((Other, at + 1)),
                b'{' => {
                    let scope = match stack.last().copied() {
                        Some((Call(open, arg), start)) if text[start..at].trim().is_empty() => options(&text[..open], arg),
                        Some((Terrain, start)) if key(&text[start..at]) == "layers" => Layers,
                        Some((Layers, start)) if text[start..at].trim().is_empty() => Layer,
                        Some((Sprites, start)) if text[start..at].trim().is_empty() => Texture,
                        _ => options(&text[..at], 0), // Luau also accepts decals.add { ... }.
                    };
                    stack.push((scope, at + 1));
                }
                b')' | b']' | b'}' => {
                    stack.pop();
                }
                b',' | b';' => {
                    if let Some((scope, start)) = stack.last_mut() {
                        *start = at + 1;
                        if let Call(_, arg) = scope {
                            *arg += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(&(scope, start)) = stack.last()
            && matches!(
                (scope, key(&text[start..span.start])),
                (Texture | Layer, "texture")
                    | (Maps | Layer, "normal_map")
                    | (Maps, "orm_map" | "emissive_map")
                    | (Terrain, "height" | "splat")
            )
        {
            paths.insert(span.start);
        }
        cursor = span.end;
    }
    paths
}

/// String literals with the location of their first byte. The original source itself is never rewritten
/// for scanning: even a multi-line comment with non-ASCII text keeps all following rename offsets stable.
fn luau_literals(text: &str) -> Vec<(u32, String, LiteralContext, Option<ScriptSite>)> {
    use crate::luau::{Kind, fragments};
    let mut found = Vec::new();
    let mut masked = None;
    let mut strings = Vec::new();
    for token in fragments(text) {
        match token.kind {
            Kind::Comment => {
                let bytes = masked.get_or_insert_with(|| text.as_bytes().to_vec());
                bytes[token.range].fill(b' ');
            }
            Kind::LongString => strings.push(token.range),
            Kind::Quoted(value) => {
                strings.push(token.range.clone());
                if text.as_bytes()[token.range.start] == b'`' && value.contains('{') {
                    // Interpolated strings need execution to know the actual path.
                    continue;
                }
                found.push((token.line, token.offset, token.range, value));
            }
        }
    }
    let text = masked.as_deref().and_then(|b| std::str::from_utf8(b).ok()).unwrap_or(text);
    let mut out = Vec::new();
    let table_paths = luau_table_paths(text, strings);
    let mut found = found.into_iter().peekable();
    while let Some((line, offset, range, mut value)) = found.next() {
        let left = &text[..range.start];
        let mut end = range.end;
        // A chain of literal operands is one path, including across newlines and comments.
        while let Some((_, _, tail, rest)) = found.next_if(|(_, _, next, _)| text[end..next.start].trim() == "..") {
            value.push_str(&rest);
            end = tail.end;
        }
        let before = left.trim_end_matches(|c: char| c.is_whitespace() || c == '(');
        let after = text[end..].trim_start_matches(|c: char| c.is_whitespace() || c == ')');
        if before.ends_with("..") || after.starts_with("..") {
            // Computed concatenations are not partial path errors.
            continue;
        }
        let context = if table_paths.contains(&range.start) && text[end..].trim_start().starts_with([',', ';', '}']) {
            LiteralContext::GamePath
        } else {
            literal_context(left, true)
        };
        let site = ScriptSite { offset, game_path: context == LiteralContext::GamePath };
        out.push((line, value, context, Some(site)));
    }
    out
}

/// Match the actual TOML value, not every property called 'heightmap' (e.g. arbitrary script data).
/// A span also distinguishes identical strings on one line and lets rename keep the game-relative spelling.
fn terrain_paths(text: &str) -> BTreeMap<usize, (usize, String)> {
    use toml_edit::{Document, Item};

    let mut paths = BTreeMap::new();
    let Ok(doc) = Document::parse(text) else { return paths };
    let Some(nodes) = doc.get("node") else { return paths };
    let mut note = |item: Option<&Item>| {
        if let Some(item) = item
            && let (Some(span), Some(path)) = (item.span(), item.as_str())
        {
            paths.insert(span.start, (span.end, path.to_owned()));
        }
    };
    // Indexing handles [[node]] and an inline array of tables alike.
    for node in (0usize..).map_while(|i| nodes.get(i)) {
        note(node.get("terrain").and_then(|v| v.get("heightmap")));
        if let Some(overrides) = node.get("overrides").and_then(Item::as_table_like) {
            for (key, value) in overrides.iter() {
                match key.rsplit_once('/') {
                    Some((_, "terrain.heightmap")) => note(Some(value)),
                    Some((_, "terrain")) => note(value.get("heightmap")),
                    _ => {}
                }
            }
        }
    }
    paths
}

fn toml_literals(text: &str, scene: bool) -> Vec<(u32, String, LiteralContext, Option<ScriptSite>)> {
    let mut terrain = if scene && (text.contains("heightmap") || text.contains('\\')) { terrain_paths(text) } else { BTreeMap::new() };
    let mut out = Vec::new();
    let mut offset = 0;
    let mut skip_until = 0usize;
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += line.len();
        let bytes = line.as_bytes();
        let mut i = skip_until.saturating_sub(start);
        while i < bytes.len() && bytes[i] != b'#' {
            let quote = bytes[i];
            if !matches!(quote, b'"' | b'\'') {
                i += 1;
                continue;
            }
            if let Some((end, path)) = terrain.remove(&(start + i)) {
                let site = ScriptSite { offset: i, game_path: true };
                out.push((n as u32 + 1, path, LiteralContext::GamePath, Some(site)));
                skip_until = end;
                i = end - start;
                continue;
            }
            let mut j = i + 1;
            let mut part = j;
            let mut value = String::new();
            while j < bytes.len() && bytes[j] != quote {
                // In TOML, single-quoted literal strings do not have escapes.
                if bytes[j] == b'\\' && quote == b'"' && j + 1 < bytes.len() {
                    value.push_str(&line[part..j]);
                    j += 1;
                    part = j;
                }
                j += 1;
            }
            if j < bytes.len() {
                value.push_str(&line[part..j]);
                out.push((n as u32 + 1, value, literal_context(&line[..i], false), None));
            }
            i = j + 1;
        }
    }
    out
}

/// Joins `base` (a folder, `/`-separated) and `rel`, resolving `.` and `..`; `None` when it leaves the game folder.
fn join(base: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// The asset each `guid:<32 hex>` identity reference names: the registry's guids and the engine import cache's. A
/// writer only emits `guid:` for an asset the cache knows, so this is the set a scene may name.
pub fn identity_index(registry: Option<&Registry>, cache: Option<&[(AssetGuid, String)]>) -> BTreeMap<AssetGuid, String> {
    let mut index: BTreeMap<AssetGuid, String> = BTreeMap::new();
    for asset in registry.into_iter().flat_map(|registry| &registry.assets) {
        index.insert(asset.guid, asset.entry.path.clone());
    }
    for (guid, path) in cache.into_iter().flatten() {
        index.insert(*guid, path.clone());
    }
    index
}

/// Every string of the sources of the game that names an asset, resolved against `assets` (the result of [`scan`]).
pub fn references(dir: &Path, assets: &[Entry]) -> Result<Vec<Reference>, String> {
    references_with_registry(dir, assets, None)
}

/// Resolves known ids in scripts without rewriting them when an asset moves.
pub fn references_with_registry(dir: &Path, assets: &[Entry], registry: Option<&Registry>) -> Result<Vec<Reference>, String> {
    Ok(read_references(dir, assets, registry, &BTreeMap::new(), ReferenceScan::default(), |_, _, _| {}))
}

/// [`references_with_registry`] that also resolves `guid:<32 hex>` identity references through `guids` (see
/// [`identity_index`]). A guid the game does not know is a *broken* reference, like a path that does not exist.
pub fn references_with_identity(
    dir: &Path,
    assets: &[Entry],
    registry: Option<&Registry>,
    guids: &BTreeMap<AssetGuid, String>,
) -> Result<Vec<Reference>, String> {
    Ok(read_references(dir, assets, registry, guids, ReferenceScan::default(), |_, _, _| {}))
}

/// Keep the public inventory, optional rename locations, and definite export requirements separate.
/// For example, a path in `game.toml`'s exclude list is not a request to load the file.
#[derive(Default)]
struct ReferenceScan<'a> {
    references: Vec<Reference>,
    script_sites: Option<&'a mut BTreeMap<usize, ScriptSite>>,
    exports: Option<&'a mut validate::ExportDependencies>,
}

impl ReferenceScan<'_> {
    fn record(&mut self, reference: Reference, site: Option<ScriptSite>, required: bool) {
        if required
            && let Some(deps) = &mut self.exports
            && let Some(target) = &reference.resolved
        {
            deps.record(&reference.from, reference.line, target);
        }
        if let (Some(sites), Some(site)) = (&mut self.script_sites, site) {
            sites.insert(self.references.len(), site);
        }
        self.references.push(reference);
    }
}

fn read_references(
    dir: &Path,
    assets: &[Entry],
    registry: Option<&Registry>,
    guids: &BTreeMap<AssetGuid, String>,
    mut out: ReferenceScan<'_>,
    mut source_read: impl FnMut(String, Vec<u8>, &[Reference]),
) -> Vec<Reference> {
    let paths: BTreeSet<&str> = assets.iter().map(|e| e.path.as_str()).collect();
    let lower: BTreeMap<String, &str> = assets.iter().map(|e| (e.path.to_ascii_lowercase(), e.path.as_str())).collect();
    let mut sources = Vec::new();
    walk_sources(dir, dir, &mut sources);
    sources.sort();
    let ids: BTreeMap<_, _> =
        registry.into_iter().flat_map(|registry| &registry.assets).map(|asset| (asset.id.as_str(), asset.entry.path.as_str())).collect();
    let read_source = |rel: &str, bytes: &[u8], out: &mut ReferenceScan<'_>| {
        let folder = rel.rsplit_once('/').map_or("", |(f, _)| f);
        if is_model_source(rel) {
            if let Some(mut model) = ModelSource::parse(bytes) {
                for uri in model.uris().filter_map(|value| value.as_str().map(str::to_owned)) {
                    if let Some(target) = model_target(folder, &uri) {
                        let resolved = dir.join(&target).is_file().then_some(target);
                        let suggestion = resolved.is_none().then(|| suggest(&uri, assets)).flatten();
                        out.record(Reference { from: rel.into(), line: 1, text: uri, resolved, suggestion }, None, true);
                    }
                }
            }
            return;
        }
        let Ok(text) = std::str::from_utf8(bytes) else { return };
        if let Some(source) = TiledSource::of(rel) {
            if let Ok(mut json) = serde_json::from_str(text.trim_start_matches('\u{feff}')) {
                for value in source.paths(&mut json) {
                    let Some(path) = value.as_str() else { continue };
                    let resolved = spark_core::vfs::asset_relative(rel, path).ok().filter(|target| dir.join(target).is_file());
                    let suggestion = resolved.is_none().then(|| suggest(&path.replace('\\', "/"), assets)).flatten();
                    out.record(Reference { from: rel.into(), line: 1, text: path.into(), resolved, suggestion }, None, true);
                }
            }
            return;
        }
        let luau = rel.ends_with(".luau") || rel.ends_with(".lua");
        let scene = rel.ends_with(".scene") || rel.ends_with(".prefab");
        let strings = if luau { luau_literals(text) } else { toml_literals(text, scene) };
        for (line, s, context, site) in strings {
            if context == LiteralContext::Prose {
                continue;
            }
            if context == LiteralContext::Module {
                if let Some(deps) = &mut out.exports {
                    deps.module(dir, rel, line, &s);
                }
                continue;
            }
            if context == LiteralContext::AttachedScript {
                if let Some(deps) = &mut out.exports {
                    deps.module(dir, rel, line, &format!("@game/{s}"));
                }
                continue;
            }
            // JSON can also be arbitrary user data; do not make every JSON file an asset.
            if context == LiteralContext::GamePath
                && s.to_ascii_lowercase().ends_with(".json")
                && let Some(deps) = &mut out.exports
                && let Ok(target) = spark_core::vfs::game_relative(&s)
                && dir.join(&target).is_file()
            {
                deps.record(rel, line, &target);
            }
            let required = context == LiteralContext::GamePath || context == LiteralContext::Path && scene;
            if required
                && !luau
                && (s.ends_with(".luau") || s.ends_with(".lua"))
                && let Some(deps) = &mut out.exports
            {
                deps.module(dir, rel, line, &format!("@game/{s}"));
                continue;
            }
            if is_guid_reference(&s) {
                // An identity reference names the asset itself, never a file: it resolves through the engine import
                // cache and the registry (a guid the game does not know is *broken*, like a path that is gone), and a
                // rename of the file does not change it.
                let resolved =
                    guid_of_reference(&s).and_then(|guid| guids.get(&guid).filter(|path| paths.contains(path.as_str())).cloned());
                if required
                    && resolved.is_some()
                    && let Some(deps) = &mut out.exports
                {
                    deps.record(rel, line, IMPORT_CACHE_FILE);
                }
                out.record(Reference { from: rel.into(), line, text: s, resolved, suggestion: None }, None, required);
                continue;
            }
            if luau && let Some(path) = ids.get(s.as_str()) {
                let resolved = paths.contains(path).then(|| (*path).to_owned());
                if required && let Some(deps) = &mut out.exports {
                    deps.record(rel, line, REGISTRY_FILE);
                }
                out.record(Reference { from: rel.into(), line, text: s, resolved, suggestion: None }, None, required);
                continue;
            }
            if s.len() > 260 || s.contains("://") || kind_of(&s).is_none() {
                continue;
            }
            // Like Assets::resolve, known game paths never fall back to the source file's directory.
            let mut candidates = Vec::new();
            if context == LiteralContext::GamePath {
                candidates.extend(spark_core::vfs::game_relative(&s).ok());
            } else if s.starts_with("./") || s.starts_with("../") {
                candidates.extend(join(folder, &s));
            } else {
                candidates.extend(join("", &s));
                candidates.extend(join(folder, &s));
            }
            let resolved = candidates.iter().find(|c| paths.contains(c.as_str())).cloned();
            // Known path arguments and hierarchical literals can name a missing directory with spaces.
            // In display text, do not treat a status message containing a path as a dependency.
            if resolved.is_none() && s.contains(char::is_whitespace) && context == LiteralContext::Unknown && !s.contains('/') {
                continue;
            }
            let suggestion = if resolved.is_some() {
                None
            } else {
                candidates.iter().find_map(|c| lower.get(&c.to_ascii_lowercase()).map(|p| (*p).to_string())).or_else(|| suggest(&s, assets))
            };
            out.record(Reference { from: rel.into(), line, text: s, resolved, suggestion }, site, required);
        }
    };
    for rel in sources {
        if let Ok(bytes) = std::fs::read(dir.join(&rel)) {
            let start = out.references.len();
            read_source(&rel, &bytes, &mut out);
            source_read(rel, bytes, &out.references[start..]);
        }
    }
    out.references
}

/// An asset with the same file name (it moved), or the closest file name.
fn suggest(text: &str, assets: &[Entry]) -> Option<String> {
    let name = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    let wanted = name(text);
    if let Some(e) = assets.iter().find(|e| name(&e.path) == wanted) {
        return Some(e.path.clone());
    }
    let names: Vec<String> = assets.iter().map(|e| name(&e.path)).collect();
    let near = spark_core::names::closest(&wanted, names.iter().map(String::as_str))?;
    assets.iter().find(|e| name(&e.path) == near).map(|e| e.path.clone())
}

/// Both indexes form one authoring operation. Keep the original bytes, not a re-serialization:
/// when the second write fails, the first must go back exactly as it was.
struct IdentityFiles {
    registry_before: Option<Vec<u8>>,
    cache_before: Option<Vec<u8>>,
    registry: Registry,
    cache: GuidStore,
}

impl IdentityFiles {
    fn read(dir: &Path) -> Result<Self, String> {
        let read = |name: &str| file_tx::read_optional(&dir.join(name)).map_err(|e| format!("cannot read {name}: {e}"));
        let registry_before = read(REGISTRY_FILE)?;
        let cache_before = read(IMPORT_CACHE_FILE)?;
        let registry = match registry_before.as_deref() {
            Some(bytes) => Registry::parse(std::str::from_utf8(bytes).map_err(|e| format!("{REGISTRY_FILE}: {e}"))?)
                .map_err(|e| format!("{REGISTRY_FILE}: {e}"))?,
            None => Registry::default(),
        };
        let cache = match cache_before.as_deref() {
            Some(bytes) => GuidStore::from_text(dir, std::str::from_utf8(bytes).map_err(|e| format!("{IMPORT_CACHE_FILE}: {e}"))?)?,
            None => GuidStore::new(dir),
        };
        Ok(Self { registry_before, cache_before, registry, cache })
    }

    fn sync(&mut self, files: &[Entry], explicit: Option<&str>) -> Result<(), String> {
        let registry = HandMoves::registry(&self.registry, files);
        let cache = HandMoves::infer(IMPORT_CACHE_FILE, self.cache.entries().map(|(_, e)| (e.path.as_str(), e.sha256.as_deref())), files);
        let conflict = registry.conflict.as_ref().or(cache.conflict.as_ref());
        if let Some(error) = conflict {
            // An explicit rename may still move a known original. Keep all pending rows intact;
            // otherwise even an unrelated rename could silently retire the missing identities.
            let known = explicit.is_some_and(|path| {
                (self.registry_before.is_none() || self.registry.id_of(path).is_some())
                    && (self.cache_before.is_none() || self.cache.guid_of_path(path).is_some())
            });
            if !known {
                return Err(error.clone());
            }
        }
        if conflict.is_some() && self.registry_before.is_some() {
            // Refresh exact matches (including rewritten references), without inventing ids or
            // dropping unresolved rows. A cache-only project never publishes this registry.
            let disk: BTreeMap<_, _> = files.iter().map(|e| (e.path.as_str(), e)).collect();
            for asset in &mut self.registry.assets {
                if let Some(&now) = disk.get(asset.entry.path.as_str()) {
                    asset.entry = now.clone();
                }
            }
            self.registry.assets.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
        } else {
            self.registry = reconcile_with(&self.registry, files, &registry).0;
        }
        if conflict.is_none() {
            for (from, to) in cache.destinations {
                self.cache.move_path(&from, &to)?;
            }
        }
        // Do not let per-file hash inference override the batch decision (e.g. equal bytes of
        // different asset kinds). Reserve new paths without a hash before refreshing their rows.
        let indexed: BTreeSet<_> = self.cache.entries().map(|(_, row)| row.path.clone()).collect();
        let mut live = BTreeSet::new();
        for asset in &mut self.registry.assets {
            let entry = &asset.entry;
            if !indexed.contains(&entry.path) {
                if conflict.is_some() && self.cache_before.is_some() {
                    continue;
                }
                self.cache.register_with_hint(&entry.path, None, Some(asset.guid));
            }
            asset.guid = self.cache.register_with_hint(&entry.path, Some(entry.sha256.clone()), Some(asset.guid));
            // Check the reconciled pair, not the inputs: a missing index, an old registry without
            // GUIDs and a hand rename are all supported. Never publish two paths for one identity.
            let cached = self.cache.entry(asset.guid);
            if !live.insert(asset.guid) || cached.is_none_or(|row| row.path != entry.path || row.sha256.as_ref() != Some(&entry.sha256)) {
                return Err(format!("inconsistent asset identity for '{}' ({})", entry.path, asset.guid));
            }
        }
        if conflict.is_some() {
            return Ok(());
        }
        let gone: Vec<_> = self.cache.entries().map(|(guid, _)| guid).filter(|guid| !live.contains(guid)).collect();
        for guid in gone {
            self.cache.forget(guid);
        }
        Ok(())
    }

    /// The caller already holds the root directory guard. Do not acquire it again.
    fn publish(&self, dir: &Path, write_registry: bool, write_cache: bool) -> Result<(), String> {
        let registry = self.registry.to_toml();
        let cache = self.cache.to_text();
        let registry_path = dir.join(REGISTRY_FILE);
        let cache_path = dir.join(IMPORT_CACHE_FILE);
        let registry_changed = write_registry && self.registry_before.as_deref() != Some(registry.as_bytes());
        let cache_changed = write_cache && self.cache_before.as_deref() != Some(cache.as_bytes());
        let check = |path: &Path, before: Option<&[u8]>| {
            let current = file_tx::read_revision(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
            if current != before.map(Revision::of) {
                return Err(format!("'{}' changed while updating asset ids; retry", path.display()));
            }
            Ok(())
        };
        check(&registry_path, self.registry_before.as_deref())?;
        if registry_changed {
            write_reference(&registry_path, registry.as_bytes())?;
        }
        let publish_cache = || {
            check(&cache_path, self.cache_before.as_deref())?;
            if cache_changed {
                write_reference(&cache_path, cache.as_bytes())?;
            }
            Ok::<_, String>(())
        };
        if let Err(error) = publish_cache() {
            if registry_changed {
                let rollback = check(&registry_path, Some(registry.as_bytes())).and_then(|()| match &self.registry_before {
                    Some(bytes) => write_reference(&registry_path, bytes),
                    None => std::fs::remove_file(&registry_path).map_err(|e| format!("cannot remove {REGISTRY_FILE}: {e}")),
                });
                if let Err(rollback) = rollback {
                    return Err(format!("{error}; rollback: {rollback}"));
                }
            }
            return Err(error);
        }
        Ok(())
    }
}

/// Update both indexes for the scan that the CLI has just reported, or fail on a stale scan.
pub fn update_identities(dir: &Path, expected: &[Entry]) -> Result<Registry, String> {
    let _guard = DirectoryGuard::acquire(dir).map_err(|e| format!("cannot lock '{}': {e}", dir.display()))?;
    let mut indexes = IdentityFiles::read(dir)?;
    if scan(dir)? != expected {
        return Err("assets changed while updating the registry; retry".into());
    }
    indexes.sync(expected, None)?;
    indexes.publish(dir, true, true)?;
    Ok(indexes.registry)
}

/// What [`rename`] did (or, with `dry_run`, would do): the source files whose references were rewritten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Renamed {
    /// The id the asset keeps.
    pub id: Option<String>,
    /// The engine guid the asset keeps; `None` when neither identity file participates.
    pub guid: Option<AssetGuid>,
    /// `(file, line, old text, new text)` of every rewritten reference.
    pub edits: Vec<(String, u32, String, String)>,
}

/// `to` written relative to `folder` (`./x.png`, `../a/x.png`).
fn relative(folder: &str, to: &str) -> String {
    let from: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    let target: Vec<&str> = to.split('/').collect();
    let common = from.iter().zip(&target).take_while(|(a, b)| a == b).count().min(target.len().saturating_sub(1));
    let ups = from.len() - common;
    let mut parts: Vec<&str> = if ups == 0 { vec!["."] } else { vec![".."; ups] };
    parts.extend(&target[common..]);
    parts.join("/")
}

/// Moves the asset `from` to `to` (both relative to the game folder) and rewrites every reference to it, keeping the
/// style of each (`./x`, `../x`, game-relative). The registry keeps the asset's id when it is saved afterwards.
/// `dry_run` only reports. A stale plan is rejected before moving or rewriting any file.
pub fn rename(dir: &Path, from: &str, to: &str, dry_run: bool) -> Result<Renamed, String> {
    let plan = plan_rename(dir, from, to)?;
    if dry_run {
        let (id, guid) = plan.preview_identity(dir)?;
        return Ok(Renamed { id, guid, edits: plan.edits });
    }
    plan.commit(dir)
}

/// CLI rename also creates the import cache for projects that do not yet have one.
/// Workspace renames update existing indexes without opting a project into a new one.
pub fn rename_with_cache(dir: &Path, from: &str, to: &str) -> Result<Renamed, String> {
    let mut plan = plan_rename(dir, from, to)?;
    plan.create_cache = true;
    plan.commit(dir)
}

struct RenamePlan {
    create_cache: bool,
    assets: Vec<Entry>,
    from: String,
    to: String,
    moved_revision: Revision,
    originals: BTreeMap<String, Vec<u8>>,
    replacements: BTreeMap<String, Vec<u8>>,
    edits: Vec<(String, u32, String, String)>,
}

fn check_destination(from: &str, to: &str, old_full: &Path, new_full: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(new_full) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot inspect '{to}': {e}")),
        Ok(meta)
            if meta.is_file()
                && from != to
                && from.eq_ignore_ascii_case(to)
                && old_full.canonicalize().ok().zip(new_full.canonicalize().ok()).is_some_and(|(a, b)| a == b) =>
        {
            Ok(()) // case-only rename of the same directory entry
        }
        Ok(_) => Err(format!("'{to}' already exists")),
    }
}

fn plan_rename(dir: &Path, from: &str, to: &str) -> Result<RenamePlan, String> {
    let from = spark_core::vfs::game_relative(from)?;
    let to = spark_core::vfs::game_relative(to)?;
    if to.chars().any(char::is_control) {
        return Err("the new asset path cannot contain control characters".into());
    }
    let (old_full, new_full) = (dir.join(&from), dir.join(&to));
    let root = dir.canonicalize().map_err(|error| error.to_string())?;
    let ancestor = new_full.ancestors().skip(1).find(|path| path.exists()).ok_or("rename target has no existing parent")?;
    if !ancestor.canonicalize().map_err(|error| error.to_string())?.starts_with(&root) {
        return Err("the new asset folder resolves outside the project".into());
    }
    let assets = scan(dir)?;
    let source =
        assets.iter().find(|e| e.path == from).ok_or_else(|| format!("'{from}' is not an asset of this game (spark assets lists them)"))?;
    let moved_revision = source.sha256.parse()?;
    check_destination(&from, &to, &old_full, &new_full)?;
    let ext = |p: &str| p.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    if ext(&from) != ext(&to) {
        return Err(format!(
            "the new path must keep the extension '.{}' (it decides how the file is loaded)",
            ext(&from).unwrap_or_default()
        ));
    }
    // Keep the bytes that produced the reference locations, not another read of a potentially newer file.
    let mut originals = BTreeMap::new();
    let mut script_sites = BTreeMap::new();
    let refs = read_references(
        dir,
        &assets,
        None,
        &BTreeMap::new(),
        ReferenceScan { script_sites: Some(&mut script_sites), ..Default::default() },
        |file, bytes, found| {
            if file == from || found.iter().any(|r| r.resolved.as_deref() == Some(from.as_str())) {
                originals.insert(file, bytes);
            }
        },
    );
    let original = |file: &str| originals.get(file).ok_or_else(|| format!("cannot read '{file}' while planning the rename"));
    let mut edits = Vec::new();
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut model_paths: BTreeSet<_> =
        refs.iter().filter(|r| is_model_source(&r.from) && r.resolved.as_deref() == Some(from.as_str())).map(|r| r.from.clone()).collect();
    if is_model_source(&from) {
        model_paths.insert(from.clone());
    }
    for path in model_paths {
        let mut model = ModelSource::parse(original(&path)?).ok_or_else(|| format!("cannot read glTF dependencies in '{path}'"))?;
        let old_folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let new_folder = if path == from { to.rsplit_once('/').map_or("", |(folder, _)| folder) } else { old_folder };
        for value in model.uris() {
            let Some(uri) = value.as_str() else { continue };
            let Some(target) = model_target(old_folder, uri) else { continue };
            if target != from && old_folder == new_folder {
                continue;
            }
            let target = if target == from { &to } else { &target };
            let local = if new_folder.is_empty() {
                target.as_str()
            } else {
                target
                    .strip_prefix(new_folder)
                    .and_then(|path| path.strip_prefix('/'))
                    .ok_or_else(|| format!("'{path}' requires '{target}' inside its model folder"))?
            };
            let new = model_uri(local);
            if new != uri {
                edits.push((path.clone(), 1, uri.to_owned(), new.clone()));
                *value = serde_json::Value::String(new);
            }
        }
        if edits.iter().any(|(file, _, _, _)| file == &path) {
            files.insert(path, model.encode()?);
        }
    }
    let mut tiled: BTreeSet<_> = refs
        .iter()
        .filter(|r| TiledSource::of(&r.from).is_some() && r.resolved.as_deref() == Some(from.as_str()))
        .map(|r| r.from.clone())
        .collect();
    if TiledSource::of(&from).is_some() && from.rsplit_once('/').map(|(dir, _)| dir) != to.rsplit_once('/').map(|(dir, _)| dir) {
        tiled.insert(from.clone());
    }
    for path in tiled {
        let text = std::str::from_utf8(original(&path)?).map_err(|e| format!("cannot read '{path}': {e}"))?;
        let mut json = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|error| format!("cannot read Tiled dependencies in '{path}': {error}"))?;
        let Some(source) = TiledSource::of(&path) else { continue };
        let new_owner = if path == from { &to } else { &path };
        let new_folder = new_owner.rsplit_once('/').map_or("", |(folder, _)| folder);
        let mut changed = false;
        for value in source.paths(&mut json) {
            let Some(old) = value.as_str() else { continue };
            let Ok(target) = spark_core::vfs::asset_relative(&path, old) else { continue };
            if target != from && new_owner == &path {
                continue;
            }
            let new = relative(new_folder, if target == from { &to } else { &target });
            if new != old {
                edits.push((path.clone(), 1, old.to_owned(), new.clone()));
                *value = serde_json::Value::String(new);
                changed = true;
            }
        }
        if changed {
            files.insert(path, serde_json::to_vec_pretty(&json).map_err(|error| error.to_string())?);
        }
    }
    // Rewrite from right to left so earlier byte offsets remain valid. Return edits in source order as before.
    let first_text_edit = edits.len();
    for (index, r) in refs.iter().enumerate().rev() {
        if is_model_source(&r.from) || TiledSource::of(&r.from).is_some() || r.resolved.as_deref() != Some(from.as_str()) {
            continue;
        }
        let site = script_sites.get(&index);
        let folder = r.from.rsplit_once('/').map_or("", |(f, _)| f);
        let new = if site.is_some_and(|site| site.game_path) {
            if r.text.starts_with("./") { format!("./{to}") } else { to.clone() }
        } else if r.text.starts_with("./") || r.text.starts_with("../") {
            relative(folder, &to)
        } else if join("", &r.text).as_deref() == Some(from.as_str()) {
            to.clone()
        } else {
            // A plain name next to the file (glTF images): keep it plain when the new place is in that folder too.
            match to.strip_prefix(&format!("{folder}/")) {
                Some(rest) if !folder.is_empty() => rest.to_string(),
                _ => to.clone(),
            }
        };
        let bytes = match files.get(&r.from) {
            Some(bytes) => bytes,
            None => original(&r.from)?,
        };
        let text = std::str::from_utf8(bytes).map_err(|e| format!("cannot read '{}': {e}", r.from))?;
        let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let line = lines.get_mut(r.line as usize - 1).ok_or_else(|| format!("{}:{}: the file changed while renaming", r.from, r.line))?;
        // A valid filename can contain the quote used by the original script or TOML key.
        // TOML literal strings have no escape syntax: switch to a basic string when necessary.
        let quoted = |value: &str, q: char| format!("{q}{}{q}", value.replace(q, &format!("\\{q}")));
        let matches = |old: &str| match site {
            Some(site) => line.get(site.offset..).is_some_and(|rest| rest.starts_with(old)),
            None => line.contains(old),
        };
        let Some((q, old)) = ['"', '\''].into_iter().map(|q| (q, quoted(&r.text, q))).find(|(_, old)| matches(old)) else {
            return Err(format!(
                "{}:{}: cannot rewrite '{}' (written with an escape?); fix it by hand and run again",
                r.from, r.line, r.text
            ));
        };
        let delimiter = if new.contains(q) { '"' } else { q };
        let replacement = quoted(&new, delimiter);
        if let Some(site) = site {
            line.replace_range(site.offset..site.offset + old.len(), &replacement);
        } else {
            *line = line.replacen(&old, &replacement, 1);
        }
        files.insert(r.from.clone(), lines.join("\n").into_bytes());
        edits.push((r.from.clone(), r.line, r.text.clone(), new));
    }
    edits[first_text_edit..].reverse();
    if let Some(profile) = files.get(crate::import_profile::FILE) {
        // A stale pin at the destination must not turn a successful rename into an unreadable project.
        crate::import_profile::ImportProfile::parse(std::str::from_utf8(profile).map_err(|e| e.to_string())?)?;
    }
    originals.retain(|file, _| files.contains_key(file));
    Ok(RenamePlan { create_cache: false, assets, from, to, moved_revision, originals, replacements: files, edits })
}

impl RenamePlan {
    fn preview_identity(&self, dir: &Path) -> Result<(Option<String>, Option<AssetGuid>), String> {
        let mut indexes = IdentityFiles::read(dir)?;
        if indexes.registry_before.is_some() || indexes.cache_before.is_some() {
            indexes.sync(&self.assets, Some(&self.from))?;
            indexes.cache.move_path(&self.from, &self.to)?;
        }
        let id = indexes.registry_before.as_ref().and_then(|_| indexes.registry.id_of(&self.from)).map(str::to_string);
        Ok((id, indexes.registry.guid_of(&self.from)))
    }

    fn commit(self, dir: &Path) -> Result<Renamed, String> {
        let new_full = dir.join(&self.to);
        let new_parent = new_full.parent().ok_or("rename target has no parent")?;
        if !new_parent.is_dir() {
            // Reject a known conflict before making a directory. Check again under the locks below.
            self.preview_identity(dir)?;
            std::fs::create_dir_all(new_parent).map_err(|e| format!("cannot create '{}': {e}", new_parent.display()))?;
        }
        let Self { create_cache, assets, from, to, moved_revision, originals, replacements, edits } = self;
        let old_full = dir.join(&from);

        // Canonicalize, deduplicate and sort before acquiring any locks. All Spark saves (including at `to`) and
        // other asset renames now wait until this commit or its rollback is done.
        let mut dirs = BTreeSet::new();
        let paths =
            [old_full.clone(), new_full.clone(), dir.join(REGISTRY_FILE)].into_iter().chain(replacements.keys().map(|f| dir.join(f)));
        for path in paths {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
            dirs.insert(parent.canonicalize().map_err(|e| format!("cannot open '{}': {e}", parent.display()))?);
        }
        let _locks: Vec<_> = dirs
            .iter()
            .map(|p| DirectoryGuard::acquire(p).map_err(|e| format!("cannot lock '{}': {e}", p.display())))
            .collect::<Result<_, _>>()?;
        let mut indexes = IdentityFiles::read(dir)?;
        let write_registry = indexes.registry_before.is_some();
        let write_cache = create_cache || indexes.cache_before.is_some();

        check_destination(&from, &to, &old_full, &new_full)?;
        check_revision(&old_full, moved_revision)?;
        for (file, bytes) in &originals {
            check_revision(&dir.join(file), Revision::of(bytes))?;
        }

        // Match any hand renames while the source still exists, then carry its identity explicitly.
        // Rewriting the moved file's own relative URIs may change its hash.
        let (id, guid) = if write_registry || write_cache {
            if scan(dir)? != assets {
                return Err("assets changed while renaming; review the files and retry".into());
            }
            indexes.sync(&assets, Some(&from))?;
            indexes.cache.move_path(&from, &to)?;
            let moved = indexes
                .registry
                .assets
                .iter_mut()
                .find(|asset| asset.entry.path == from)
                .ok_or_else(|| format!("'{from}' is missing from the asset scan"))?;
            moved.entry.path = to.clone();
            (write_registry.then(|| moved.id.clone()), Some(moved.guid))
        } else {
            (None, None)
        };

        std::fs::rename(&old_full, &new_full).map_err(|e| format!("cannot move '{from}' to '{to}': {e}"))?;
        let mut written = Vec::new();
        let result = (|| {
            for (file, text) in &replacements {
                let full = if file == &from { new_full.clone() } else { dir.join(file) };
                write_reference(&full, text)?;
                written.push((file, full));
            }
            if write_registry || write_cache {
                indexes.sync(&scan(dir)?, Some(&to))?;
                if indexes.registry.guid_of(&to) != guid {
                    return Err(format!("'{to}' is not a tracked asset after renaming"));
                }
                indexes.publish(dir, write_registry, write_cache)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            let mut rollback = Vec::new();
            for (file, full) in written.into_iter().rev() {
                if let Err(error) =
                    check_revision(&full, Revision::of(&replacements[file])).and_then(|()| write_reference(&full, &originals[file]))
                {
                    rollback.push(error);
                }
            }
            if let Err(error) = check_destination(&to, &from, &new_full, &old_full)
                .and_then(|()| check_revision(&new_full, moved_revision))
                .and_then(|()| std::fs::rename(&new_full, &old_full).map_err(|e| e.to_string()))
            {
                rollback.push(format!("could not restore '{from}': {error}"));
            }
            return Err(if rollback.is_empty() { error } else { format!("{error}; rollback: {}", rollback.join(", ")) });
        }
        Ok(Renamed { id, guid, edits })
    }
}

fn check_revision(path: &Path, expected: Revision) -> Result<(), String> {
    match file_tx::read_revision(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))? {
        Some(current) if current == expected => Ok(()),
        _ => Err(format!("'{}' changed while renaming; review the file and retry", path.display())),
    }
}

fn write_reference(path: &Path, content: &[u8]) -> Result<(), String> {
    file_tx::write_atomic(path, content).map_err(|e| format!("cannot write '{}': {e}", path.display()))
}
fn walk_sources(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for e in read.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == REGISTRY_FILE {
            continue;
        }
        let path: PathBuf = e.path();
        if kind.is_dir() {
            if !["dist", "target", "node_modules", "screenshots", "docs"].contains(&name.as_str()) {
                walk_sources(root, &path, out);
            }
        } else if kind.is_file()
            && SOURCE_EXTS.iter().any(|x| name.to_ascii_lowercase().ends_with(&format!(".{x}")))
            && !name.ends_with(".d.luau")
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(files: &[(&str, &[u8])]) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("spark-assets-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        for (rel, bytes) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        dir
    }

    #[test]
    fn scan_lists_assets_with_stable_hashes_and_skips_the_rest() {
        let dir = game(&[
            ("assets/a.png", b"AAAA"),
            ("assets/sub/b.ogg", b"BBBB"),
            ("main.luau", b"-- code"),
            ("docs/x.png", b"skipped"),
            ("dist/y.png", b"skipped"),
            (".hidden/z.png", b"skipped"),
        ]);
        let first = scan(&dir).unwrap();
        assert_eq!(first.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["assets/a.png", "assets/sub/b.ogg"]);
        assert_eq!((first[0].kind, first[0].size), ("texture", 4));
        assert_eq!(first[0].sha256, "63c1dd951ffedf6f7fd968ad4efa39b8ed584f162f46e715114ee184f8de9201");
        assert_eq!(first, scan(&dir).unwrap(), "a scan of unchanged files is the same");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiled_asset_moves_rewrite_incoming_and_outgoing_paths() {
        let dir = game(&[
            ("main.luau", b"local map = Tilemap.load('maps/first level.tmj')\n"),
            ("maps/first level.tmj", br#"{"tilesets":[{"source":"../sets/source tiles.tsj"},{"image":"../art/inline.png"}]}"#),
            ("sets/source tiles.tsj", br#"{"image":"../art/atlas.png","name":"../art/atlas.png"}"#),
            ("art/atlas.png", b"atlas"),
            ("art/inline.png", b"inline"),
        ]);
        let registry = reconcile(&Registry::default(), &scan(&dir).unwrap()).0;
        registry.save(&dir).unwrap();
        let old_map = "maps/first level.tmj";
        let map = "levels/chapter one/first.tmj";
        let old_set = "sets/source tiles.tsj";
        let set = "assets/tiled/set.tsj";
        let atlas = "images/tiles.png";
        for (from, to) in [(old_map, map), (old_set, set), ("art/atlas.png", atlas)] {
            let result = rename(&dir, from, to, true).unwrap();
            assert!(dir.join(from).is_file() && !dir.join(to).exists());
            assert!(!result.edits.is_empty());
            assert_eq!(result.edits, rename(&dir, from, to, false).unwrap().edits);
            assert_eq!(Registry::load(&dir).unwrap().id_of(to), registry.id_of(from));
        }
        let refs = references(&dir, &scan(&dir).unwrap()).unwrap();
        assert_eq!(refs.len(), 4, "{refs:?}");
        for (owner, target) in [("main.luau", map), (map, set), (map, "art/inline.png"), (set, atlas)] {
            assert!(refs.iter().any(|r| r.from == owner && r.resolved.as_deref() == Some(target)), "{refs:?}");
        }
        let tileset: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(set)).unwrap()).unwrap();
        assert_eq!(tileset["name"], "../art/atlas.png", "only path fields are rewritten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ids_survive_edits_and_renames_and_new_files_get_the_next_number() {
        let dir = game(&[("a.png", b"one"), ("b.png", b"two"), ("c.wav", b"three")]);
        let (reg, changes) = reconcile(&Registry::default(), &scan(&dir).unwrap());
        assert_eq!(changes.len(), 3);
        assert_eq!(reg.assets.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["a0001", "a0002", "a0003"]);
        assert_eq!(reg.next_id, 4);
        reg.save(&dir).unwrap();
        let reg = Registry::load(&dir).unwrap();
        assert_eq!(reconcile(&reg, &scan(&dir).unwrap()).1, vec![], "nothing changed");

        // Edit a.png, rename b.png, remove c.wav, add d.png.
        std::fs::write(dir.join("a.png"), b"one edited").unwrap();
        std::fs::create_dir_all(dir.join("art")).unwrap();
        std::fs::rename(dir.join("b.png"), dir.join("art/b-new.png")).unwrap();
        std::fs::remove_file(dir.join("c.wav")).unwrap();
        std::fs::write(dir.join("d.png"), b"four").unwrap();
        let (next, changes) = reconcile(&reg, &scan(&dir).unwrap());
        assert_eq!(
            changes,
            vec![
                Change::Modified { id: "a0001".into(), path: "a.png".into() },
                Change::Renamed { id: "a0002".into(), from: "b.png".into(), to: "art/b-new.png".into() },
                Change::Removed { id: "a0003".into(), path: "c.wav".into() },
                Change::Added { path: "d.png".into() },
            ]
        );
        assert_eq!(next.id_of("art/b-new.png"), Some("a0002"));
        assert_eq!(next.id_of("a.png"), Some("a0001"));
        assert_eq!(next.id_of("d.png"), Some("a0004"), "a removed id is not reused");
        assert_eq!(next.next_id, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hand_moves_never_guess_between_identical_assets_or_publish_half_an_identity() {
        use std::fs;

        for (lost, copies, omit) in [(2, 1, None), (1, 2, None), (2, 2, None), (1, 2, Some(REGISTRY_FILE)), (2, 1, Some(IMPORT_CACHE_FILE))]
        {
            let dir = game(&[("a.png", b"same")]);
            if lost == 2 {
                fs::copy(dir.join("a.png"), dir.join("b.png")).unwrap();
            }
            let old = update_identities(&dir, &scan(&dir).unwrap()).unwrap();
            if let Some(index) = omit {
                fs::remove_file(dir.join(index)).unwrap();
            }
            fs::rename(dir.join("a.png"), dir.join("x.png")).unwrap();
            if lost == 2 {
                fs::remove_file(dir.join("b.png")).unwrap();
            }
            if copies == 2 {
                fs::copy(dir.join("x.png"), dir.join("y.png")).unwrap();
            }
            let files = scan(&dir).unwrap();
            let (preview, changes) = reconcile(&old, &files);
            assert!(!changes.iter().any(|c| matches!(c, Change::Renamed { .. })));
            assert!(preview.assets.iter().all(|a| old.assets.iter().all(|b| a.guid != b.guid && a.id != b.id)));
            let indexes = || [REGISTRY_FILE, IMPORT_CACHE_FILE].map(|name| fs::read(dir.join(name)).ok());
            let before = indexes();
            for error in [
                update_identities(&dir, &files).unwrap_err(),
                rename(&dir, "x.png", "nested/new.png", true).unwrap_err(),
                rename_with_cache(&dir, "x.png", "nested/new.png").unwrap_err(),
            ] {
                assert!(error.starts_with("SPK-1609:") && error.contains("--rename"), "{error}");
            }
            assert_eq!(indexes(), before);
            assert!(!dir.join("nested").exists());
            assert_eq!(scan(&dir).unwrap(), files);
            fs::remove_dir_all(dir).unwrap();
        }

        // One original is still known: it can be renamed explicitly without guessing where its twin went.
        let dir = game(&[("a.png", b"same"), ("b.png", b"same")]);
        let old = update_identities(&dir, &scan(&dir).unwrap()).unwrap();
        fs::rename(dir.join("b.png"), dir.join("x.png")).unwrap();
        fs::copy(dir.join("x.png"), dir.join("y.png")).unwrap();
        let moved = rename_with_cache(&dir, "a.png", "chosen.png").unwrap();
        assert_eq!(moved.guid, old.guid_of("a.png"));
        assert_eq!(moved.id.as_deref(), old.id_of("a.png"));
        assert_eq!(Registry::load(&dir).unwrap().id_of("b.png"), old.id_of("b.png"));
        assert_eq!(GuidStore::load(&dir).unwrap().guid_of_path("b.png"), old.guid_of("b.png"));
        fs::remove_file(dir.join("y.png")).unwrap();
        let now = update_identities(&dir, &scan(&dir).unwrap()).unwrap();
        let cache = GuidStore::load(&dir).unwrap();
        for (from, to) in [("a.png", "chosen.png"), ("b.png", "x.png")] {
            assert_eq!(now.id_of(to), old.id_of(from));
            assert_eq!(now.guid_of(to), old.guid_of(from));
            assert_eq!(cache.guid_of_path(to), old.guid_of(from));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rename_moves_the_file_and_rewrites_every_style_of_reference() {
        let dir = game(&[
            ("assets/hero.png", b"hero"),
            ("models/crate.gltf", br#"{"images":[{"uri":"crate_color.png"}]}"#),
            ("models/crate_color.png", b"color"),
            ("main.luau", b"local a = sprite('assets/hero.png')\nlocal b = \"assets/hero.png\" -- twice\n"),
            ("scenes/level.scene", b"texture = \"../assets/hero.png\"\nother = \"./hero2.png\"\n"),
        ]);
        let (reg, _) = reconcile(&Registry::default(), &scan(&dir).unwrap());
        reg.save(&dir).unwrap();

        let planned = rename(&dir, "assets/hero.png", "art/player.png", true).unwrap();
        assert_eq!(planned.edits.len(), 3, "{planned:?}");
        assert!(dir.join("assets/hero.png").is_file(), "a dry run changes nothing");

        let done = rename(&dir, "assets/hero.png", "art/player.png", false).unwrap();
        assert_eq!(done.id.as_deref(), Some("a0001"));
        assert!(!dir.join("assets/hero.png").exists() && dir.join("art/player.png").is_file());
        let main = std::fs::read_to_string(dir.join("main.luau")).unwrap();
        assert_eq!(main, "local a = sprite('art/player.png')\nlocal b = \"art/player.png\" -- twice\n");
        let scene = std::fs::read_to_string(dir.join("scenes/level.scene")).unwrap();
        assert_eq!(scene, "texture = \"../art/player.png\"\nother = \"./hero2.png\"\n");
        // The registry follows: the same id at the new path, no broken reference left.
        let (next, changes) = reconcile(&Registry::load(&dir).unwrap(), &scan(&dir).unwrap());
        // The command already saved the rename and rewritten scene in the registry.
        assert!(changes.is_empty(), "{changes:?}");
        assert_eq!(next.id_of("art/player.png"), Some("a0001"));
        let refs = references(&dir, &scan(&dir).unwrap()).unwrap();
        assert!(refs.iter().all(|r| r.resolved.is_some() || r.text == "./hero2.png"), "{refs:?}");

        // A file next to a glTF stays a plain name when it moves within the folder.
        let moved = rename(&dir, "models/crate_color.png", "models/tex/crate_color.png", false).unwrap();
        assert_eq!(moved.edits[0].3, "tex/crate_color.png");

        // A second rename keeps the same ID as well, including when the new directories contain spaces.
        let again = rename(&dir, "art/player.png", "Game Art/hero.png", false).unwrap();
        assert_eq!(again.id.as_deref(), Some("a0001"));
        let registry = Registry::load(&dir).unwrap();
        assert_eq!(registry.id_of("Game Art/hero.png"), Some("a0001"));
        assert_eq!(registry.id_of("art/player.png"), None);
        assert!(references(&dir, &scan(&dir).unwrap()).unwrap().iter().any(|r| r.resolved.as_deref() == Some("Game Art/hero.png")));

        // Refusals change nothing.
        assert!(rename(&dir, "assets/none.png", "x.png", false).unwrap_err().contains("not an asset"));
        let current = "Game Art/hero.png";
        assert!(rename(&dir, current, "main.luau", false).unwrap_err().contains("already exists"));
        assert!(rename(&dir, current, "Game Art/hero.jpg", false).unwrap_err().contains("extension"));
        assert!(rename(&dir, current, "../outside.png", false).unwrap_err().contains("inside the game folder"));
        assert!(dir.join(current).is_file());
        assert_eq!(Registry::load(&dir).unwrap().id_of(current), Some("a0001"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_keeps_quoted_paths_valid_and_refuses_a_conflicting_import_pin() {
        let dir = game(&[
            ("assets/view.png", b"view"),
            ("main.luau", b"local image = Texture.load('assets/view.png')\n"),
            (crate::import_profile::FILE, b"format_version = 1\n[textures]\n'assets/view.png' = {role='color'} # keep\n"),
        ]);
        let new = "assets/Pilot's View.png";
        rename(&dir, "assets/view.png", new, false).unwrap();
        let script = std::fs::read_to_string(dir.join("main.luau")).unwrap();
        assert_eq!(script, "local image = Texture.load(\"assets/Pilot's View.png\")\n");
        let file = dir.join(crate::import_profile::FILE);
        let profile = std::fs::read_to_string(&file).unwrap();
        assert!(profile.contains("# keep") && crate::import_profile::ImportProfile::parse(&profile).unwrap().get(new).is_some());
        std::fs::write(&file, format!("{profile}'assets/other.png' = {{role='normal'}}\n")).unwrap();
        assert!(rename(&dir, new, "assets/other.png", false).is_err());
        assert!(dir.join(new).is_file() && !dir.join("assets/other.png").exists());
        assert_eq!(std::fs::read_to_string(dir.join("main.luau")).unwrap(), script);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_asset_rename_preserves_scene_edits_and_an_occupied_destination() {
        let dir = game(&[
            ("art/old.png", b"texture"),
            ("scenes/level.scene", b"name = 'Original'\r\ntexture = 'art/old.png'\r\n"),
            ("prefabs/lamp.prefab", b"texture = 'art/old.png'\n"),
        ]);
        let scene = dir.join("scenes/level.scene");
        let base = file_tx::read_revision(&scene).unwrap();
        let rename = plan_rename(&dir, "art/old.png", "art/new.png").unwrap();
        assert_eq!(rename.edits.len(), 2);
        let winning = b"name = 'Edited'\r\ntexture = 'art/old.png'\r\n";
        file_tx::save(&scene, base, winning).unwrap();
        assert!(rename.commit(&dir).unwrap_err().contains("changed while renaming"));
        assert_eq!(std::fs::read(&scene).unwrap(), winning);
        assert_eq!(std::fs::read(dir.join("prefabs/lamp.prefab")).unwrap(), b"texture = 'art/old.png'\n");
        assert!(dir.join("art/old.png").is_file() && !dir.join("art/new.png").exists());

        let destination = "other/level.scene";
        let plan = plan_rename(&dir, "scenes/level.scene", destination).unwrap();
        let existing = b"[scene]\nformat_version = 2\nname = 'Already there'\n";
        file_tx::save(&dir.join(destination), None, existing).unwrap();
        assert!(plan.commit(&dir).unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read(&scene).unwrap(), winning);
        assert_eq!(std::fs::read(dir.join(destination)).unwrap(), existing);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_paths_climb_out_of_the_folder() {
        assert_eq!(relative("scenes", "art/player.png"), "../art/player.png");
        assert_eq!(relative("scenes", "scenes/a/x.png"), "./a/x.png");
        assert_eq!(relative("", "x.png"), "./x.png");
        assert_eq!(relative("a/b", "a/c/x.png"), "../c/x.png");
    }

    #[test]
    fn a_damaged_registry_is_an_error_not_a_guess() {
        let ok = Registry { next_id: 2, assets: vec![] }.to_toml();
        assert!(Registry::parse(&ok).is_ok());
        assert!(Registry::parse("next_id = 1").unwrap_err().contains("format_version"));
        assert!(Registry::parse("format_version = 9\nnext_id = 1").unwrap_err().contains("not supported"));
        let twice = "format_version = 1\nnext_id = 3\n[[asset]]\nid = \"a0001\"\npath = \"a.png\"\nsha256 = \"x\"\nsize = 1\n[[asset]]\nid = \"a0001\"\npath = \"b.png\"\nsha256 = \"y\"\nsize = 1\n";
        assert!(Registry::parse(twice).unwrap_err().contains("used twice"));
        assert!(Registry::parse("this is not toml [").is_err());
    }

    #[test]
    fn references_are_resolved_and_broken_ones_get_a_suggestion() {
        let dir = game(&[
            ("assets/hero.png", b"hero"),
            ("assets/music/theme.ogg", b"theme"),
            ("models/crate.gltf", br#"{"images":[{"uri":"crate_color.png"}]}"#),
            ("models/crate_color.png", b"color"),
            ("main.luau", b"local a = sprite('assets/hero.png')\nlocal b = Sound('assets/theme.ogg')\n-- 'assets/gone.png' in a comment\nlocal c = \"assets/Hero.PNG\"\nlocal d = 'https://x.example/a.png'\nlocal e = 'not a path.png'\n"),
            ("scenes/level.scene", b"mesh = \"../models/crate.gltf\"\n"),
        ]);
        let assets = scan(&dir).unwrap();
        let refs = references(&dir, &assets).unwrap();
        let find = |from: &str, text: &str| {
            refs.iter().find(|r| r.from == from && r.text == text).unwrap_or_else(|| panic!("{from} {text}: {refs:?}"))
        };
        assert_eq!(find("main.luau", "assets/hero.png").resolved.as_deref(), Some("assets/hero.png"));
        let moved = find("main.luau", "assets/theme.ogg");
        assert_eq!((moved.resolved.as_deref(), moved.suggestion.as_deref()), (None, Some("assets/music/theme.ogg")), "moved file");
        let case = find("main.luau", "assets/Hero.PNG");
        assert_eq!((case.resolved.as_deref(), case.suggestion.as_deref()), (None, Some("assets/hero.png")), "differs in case");
        assert_eq!(find("scenes/level.scene", "../models/crate.gltf").resolved.as_deref(), Some("models/crate.gltf"));
        assert_eq!(find("models/crate.gltf", "crate_color.png").resolved.as_deref(), Some("models/crate_color.png"));
        // Comments, URLs and strings with spaces are not references.
        assert!(!refs.iter().any(|r| r.text.contains("gone") || r.text.contains("http") || r.text.contains("not a path")), "{refs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_requires_terrain_heightmaps_but_not_lookalike_script_properties() {
        let scene = "[scene]\r\nformat_version = 2\r\n[[node]]\r\nid = 'hill'\r\n\
                     [node.terrain]\r\nheightmap = './assets/ridge.png'\r\n\
                     [node.script]\r\npath = 'main.luau'\r\n[node.script.props]\r\nheightmap = 'assets/optional.png'\r\n\
                     [[node]]\r\nid = 'land'\r\nprefab = 'parts/land.prefab'\r\n\
                     [node.overrides]\r\n'slope/terrain.heightmap' = 'assets/override.png'\r\n";
        let dir = game(&[
            ("main.luau", b"-- main\n"),
            ("assets/ridge.png", b"ridge"),
            ("scenes/assets/ridge.png", b"decoy"),
            ("assets/prefab.png", b"prefab"),
            ("assets/override.png", b"override"),
            ("assets/optional.png", b"props"),
            ("scenes/level.scene", scene.as_bytes()),
            ("parts/land.prefab", b"[prefab]\nformat_version = 2\n[[node]]\nid = 'slope'\nterrain = { heightmap = 'assets/prefab.png' }\n"),
        ]);
        let mut files = vec![PathBuf::from("main.luau"), "scenes/level.scene".into(), "parts/land.prefab".into()];
        let (mut report, deps) = validate::validate_for_export(&dir).unwrap();
        assert!(report.ok(), "{report:?}");
        deps.check(&files, &mut report);
        assert_eq!(
            report.errors().map(|f| (f.code, f.file.as_str(), f.line, f.target.as_deref())).collect::<Vec<_>>(),
            [
                (validate::CODE_NOT_SHIPPED, "parts/land.prefab", Some(5), Some("assets/prefab.png")),
                (validate::CODE_NOT_SHIPPED, "scenes/level.scene", Some(6), Some("assets/ridge.png")),
                (validate::CODE_NOT_SHIPPED, "scenes/level.scene", Some(15), Some("assets/override.png")),
            ]
        );
        rename(&dir, "assets/ridge.png", "art/mountain.png", false).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("scenes/level.scene")).unwrap(),
            scene.replace("./assets/ridge.png", "./art/mountain.png")
        );
        files.extend(["art/mountain.png", "assets/prefab.png", "assets/override.png"].map(PathBuf::from));
        let (mut report, deps) = validate::validate_for_export(&dir).unwrap();
        deps.check(&files, &mut report);
        assert!(report.ok(), "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn export_requires_inline_texture_loads_but_not_lookalike_tables() {
        let script = r#"function start()
    spawn(Mesh.cube(), "white")
    decals.add({texture="assets/contact.png", position=vec3(0,.5,0), size=1})
    decals . add { position = vec3(1,2,3), -- texture='assets/optional.png'
        ["texture"] = './assets/' .. 'second.png' }
    Tilemap.new({columns=1, data={0}, texture='assets/tiles.png'})
    line.create({vec3(0,0,0), vec3(1,0,0)}, {texture='assets/line.png'})
    draw.sprites({{x=0, y=0, texture='assets/sprite.png'}})
    terrain.create({layers={{texture='assets/layer.png'}}, height='assets/hill.png'})
    spawn(Mesh.cube(), "white", {normal_map='assets/normal.png'})
    trail.attach(part, {texture='assets/line.png'})
    local data = {texture='assets/optional.png', height='assets/optional.png'}
    other.decals.add({texture='assets/optional.png'})
    parent().group({normal_map='assets/optional.png'})
    local example = [[decals.add({texture="assets/optional.png"})]]
    decals.add({position=helper({texture='assets/optional.png'}), texture=dynamic .. 'suffix.png'})
end"#;
        let dir = game(&[
            ("main.luau", script.as_bytes()),
            ("assets/contact.png", b"a"),
            ("assets/second.png", b"b"),
            ("assets/tiles.png", b"c"),
            ("assets/line.png", b"d"),
            ("assets/sprite.png", b"e"),
            ("assets/layer.png", b"f"),
            ("assets/hill.png", b"g"),
            ("assets/normal.png", b"h"),
            ("assets/optional.png", b"unused"),
            ("src/demo.luau", b"decals.add({texture='assets/optional.png'})"),
        ]);
        let mut files = vec![PathBuf::from("main.luau")];
        let (mut report, deps) = validate::validate_for_export(&dir).unwrap();
        assert!(report.ok(), "{report:?}");
        deps.check(&files, &mut report);
        let expected = [
            (3, "assets/contact.png"),
            (5, "assets/second.png"),
            (6, "assets/tiles.png"),
            (7, "assets/line.png"),
            (8, "assets/sprite.png"),
            (9, "assets/hill.png"),
            (9, "assets/layer.png"),
            (10, "assets/normal.png"),
            (11, "assets/line.png"),
        ];
        assert_eq!(
            report.errors().map(|f| (f.code, f.file.as_str(), f.line, f.target.as_deref())).collect::<Vec<_>>(),
            expected.map(|(line, path)| (validate::CODE_NOT_SHIPPED, "main.luau", Some(line), Some(path)))
        );
        files.extend(expected.map(|(_, path)| PathBuf::from(path)));
        let (mut report, deps) = validate::validate_for_export(&dir).unwrap();
        deps.check(&files, &mut report);
        assert!(report.ok(), "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nested_luau_asset_calls_use_the_game_root_for_validation_and_rename() {
        let script = "local prefix = require('./helper')\n\
                      local label = '拾取'; local alias = './assets/bell.wav'; sound.play('./assets/bell.wav'); sound.play('assets/bell.wav')\n\
                      Texture.load('./icon.png'); Model.load('./hero.glb'); Shader.load('./lit.wgsl'); scene.load('./level.scene')\n\
                      sound.play(prefix .. 'dynamic.wav')\n";
        let dir = game(&[
            ("main.luau", b"require('./src/hud')"),
            ("src/helper.luau", b"return 'assets/'"),
            ("assets/dynamic.wav", b"dynamic"),
            ("src/hud.luau", script.as_bytes()),
            ("src/assets/bell.wav", b"module"),
            ("assets/bell.wav", b"game"),
            ("icon.png", b"icon"),
            ("hero.glb", b"hero"),
            ("lit.wgsl", b"shader"),
            ("level.scene", b"level"),
            ("src/missing.wav", b"not at the game root"),
        ]);
        assert!(validate::validate(&dir).unwrap().ok());
        let moved = rename(&dir, "assets/bell.wav", "sfx/pickup.wav", false).unwrap();
        assert_eq!(moved.edits.len(), 2);
        let hud = dir.join("src/hud.luau");
        let expected = script
            .replace("sound.play('./assets/bell.wav')", "sound.play('./sfx/pickup.wav')")
            .replace("sound.play('assets/bell.wav')", "sound.play('sfx/pickup.wav')");
        assert_eq!(std::fs::read_to_string(&hud).unwrap(), expected);
        assert!(validate::validate(&dir).unwrap().ok());
        std::fs::write(&hud, format!("{expected}sound.play('missing.wav')\n")).unwrap();
        let report = validate::validate(&dir).unwrap();
        assert_eq!(report.findings.len(), 1, "{report:?}");
        let issue = &report.findings[0];
        assert_eq!((issue.code, issue.line), (validate::CODE_PATH_MISSING, Some(5)));
        assert!(issue.cause.contains("src/missing.wav") && !issue.repair_is_command);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prose_with_a_path_is_ignored_but_paths_with_spaces_can_be_missing() {
        let dir = game(&[
            ("assets/my image.png", b"image"),
            ("main.luau", b"local message = 'saved to saved/arena.scene' .. suffix\ntest.step('loaded from scenes/arena.scene')\nlocal image = 'assets/my image.png'\nlocal missing = 'Missing Assets/my image.png'\nlocal bare = Texture.load('Missing Image.png')\n"),
        ]);
        let refs = references(&dir, &scan(&dir).unwrap()).unwrap();
        assert!(!refs.iter().any(|r| r.text == "saved to saved/arena.scene"));
        assert!(refs.iter().any(|r| r.resolved.as_deref() == Some("assets/my image.png")));
        assert!(!refs.iter().any(|r| r.text == "loaded from scenes/arena.scene"));
        for path in ["Missing Assets/my image.png", "Missing Image.png"] {
            assert!(refs.iter().any(|r| r.text == path && r.resolved.is_none()), "{path}: {refs:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A path split by `..` is one asset, and a path that also concatenates a variable is not a path at all.
    #[test]
    fn a_concatenated_asset_path_is_folded_and_a_dynamic_one_is_skipped() {
        let dir = game(&[
            ("assets/textures/tex.png", b"tex"),
            (
                "main.luau",
                b"function start()\n    local folded = Material.texture('assets/textures/' .. 'tex.png')\n    local dynamic = 'assets/textures/' .. name .. '.png'\n    local nested = Material.texture('assets/' .. ('textures/' .. 'tex.png'))\nend\n",
            ),
        ]);
        let refs = references(&dir, &scan(&dir).unwrap()).unwrap();
        assert!(
            refs.iter().any(|r| r.text == "assets/textures/tex.png" && r.resolved.as_deref() == Some("assets/textures/tex.png")),
            "the folded path resolves: {refs:?}"
        );
        assert!(!refs.iter().any(|r| r.line == 4), "a parenthesized piece of a chain is not a path on its own: {refs:?}");
        for piece in ["assets/textures/", "tex.png", ".png", "assets/", "textures/", "textures/tex.png"] {
            assert!(!refs.iter().any(|r| r.text == piece), "a piece of a dynamic path is not a reference ({piece}): {refs:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

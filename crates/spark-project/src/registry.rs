//! The package registry index (E-PACKAGES): a git repository (or a local folder for tests) with [`INDEX_FILE`].
//!
//! ```toml
//! [[package]]
//! name = "ui-kit"
//! description = "Buttons and panels"
//! author = "Somebody"                  # these are for people: see [`About`]
//! license = "MIT"
//! tags = ["ui", "2d"]
//! preview = "previews/ui-kit.png"
//! [[package.versions]]
//! version = "1.2.0"
//! git = "https://host/ui-kit.git"
//! rev = "v1.2.0"
//! sha256 = "..."          # tree_hash() of the package folder
//! spark = ">=1.0, <2.0"   # engine version range (same syntax as a dependency `version`)
//! ```
//!
//! A package declares `registry = "url"` in `game.toml`; without it [`DEFAULT_REGISTRY`] is used. The index is cached
//! in `game/.spark-registry/`, so `spark search` / `spark add` / `spark update` still work after the index source became
//! unreachable (an offline checkout keeps the cached index until a fresh one can be fetched).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use spark_core::sha256::Sha256;

use crate::about::{About, PREVIEW_BYTES};

/// Where an index comes from when `game.toml` has no `registry =`.
///
/// Deliberately not a real host (`.invalid` is reserved): a game sets `registry = "..."` to its own index.
pub const DEFAULT_REGISTRY: &str = "https://packages.spark.invalid/index.git";
/// The index file at the root of a registry.
pub const INDEX_FILE: &str = "index.toml";
/// Folder of the cached index, inside the game folder. Dot folders are not shipped by `spark build`.
pub const CACHE_DIR: &str = ".spark-registry";
const CACHE_KEY_LEN: usize = 16;
const INDEX_FORMAT: i64 = 1;

/// A package version as the registry compares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    /// `"1"`, `"1.2"`, `"v1.2.3"` -> `1.2.3` (missing parts are zero).
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim().trim_start_matches('v');
        let mut parts = text.split('.');
        let number = |part: Option<&str>, what: &str| -> Result<u32, String> {
            match part {
                None => Ok(0),
                Some(part) => part.parse().map_err(|_| format!("{what} in version '{text}' is not a number")),
            }
        };
        let major = number(parts.next(), "the major part")?;
        let minor = number(parts.next(), "the minor part")?;
        let patch = number(parts.next(), "the patch part")?;
        if parts.next().is_some() {
            return Err(format!("version '{text}' has more than three parts"));
        }
        Ok(Self { major, minor, patch })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Exact,
    Greater,
    GreaterEq,
    Less,
    LessEq,
    /// `^1.2.3`: compatible with the same major (or the same minor for `0.x`).
    Caret,
    /// `~1.2.3`: compatible with the same minor.
    Tilde,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Comparator {
    op: Op,
    version: Version,
}

impl Comparator {
    fn matches(&self, version: Version) -> bool {
        match self.op {
            Op::Exact => version == self.version,
            Op::Greater => version > self.version,
            Op::GreaterEq => version >= self.version,
            Op::Less => version < self.version,
            Op::LessEq => version <= self.version,
            Op::Caret => version >= self.version && version < caret_upper(self.version),
            Op::Tilde => version >= self.version && version < tilde_upper(self.version),
        }
    }
}

/// The first version outside `^version`: the next major, or for `0.x` the next minor / patch.
fn caret_upper(version: Version) -> Version {
    if version.major > 0 {
        Version { major: version.major.saturating_add(1), minor: 0, patch: 0 }
    } else if version.minor > 0 {
        Version { major: 0, minor: version.minor.saturating_add(1), patch: 0 }
    } else {
        Version { major: 0, minor: 0, patch: version.patch.saturating_add(1) }
    }
}

fn tilde_upper(version: Version) -> Version {
    Version { major: version.major, minor: version.minor.saturating_add(1), patch: 0 }
}

/// A semver range: `*`, `^1.2`, `~1.2`, `=1.2.3`, `>=1.0, <2.0`.
///
/// A bare version is a caret range (`1.2` = `^1.2`), the convention of `spark add NAME@1.2`; use `=1.2.0` for an
/// exact version. Comparators are separated by commas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionReq {
    text: String,
    comparators: Vec<Comparator>,
}

impl VersionReq {
    pub fn any() -> Self {
        Self { text: "*".into(), comparators: Vec::new() }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() || text == "*" {
            return Ok(Self::any());
        }
        let mut comparators = Vec::new();
        for part in text.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(format!("empty comparator in version range '{text}'"));
            }
            if part == "*" {
                continue;
            }
            let (op, rest) = split_op(part);
            let version = Version::parse(rest).map_err(|e| format!("range '{text}': {e}"))?;
            comparators.push(Comparator { op, version });
        }
        if comparators.is_empty() {
            return Ok(Self::any());
        }
        Ok(Self { text: text.to_string(), comparators })
    }

    pub fn matches(&self, version: Version) -> bool {
        self.comparators.iter().all(|comparator| comparator.matches(version))
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.text)
    }
}

fn split_op(part: &str) -> (Op, &str) {
    for (prefix, op) in [
        (">=", Op::GreaterEq),
        ("<=", Op::LessEq),
        ("^", Op::Caret),
        ("~", Op::Tilde),
        (">", Op::Greater),
        ("<", Op::Less),
        ("=", Op::Exact),
    ] {
        if let Some(rest) = part.strip_prefix(prefix) {
            return (op, rest.trim());
        }
    }
    (Op::Caret, part)
}

/// One published version of a package in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexVersion {
    pub version: String,
    /// Repository of the package at this version.
    pub git: String,
    /// Tag, branch or commit to check out.
    pub rev: String,
    /// [`crate::packages::tree_hash`] of the package folder at `rev`.
    pub sha256: String,
    /// Engine versions this package version supports (`>=1.0, <2.0`); absent = any.
    pub spark: Option<String>,
}

impl IndexVersion {
    pub fn parsed(&self) -> Result<Version, String> {
        Version::parse(&self.version)
    }

    fn supports(&self, engine: Version) -> Result<bool, String> {
        let Some(range) = &self.spark else { return Ok(true) };
        let range = VersionReq::parse(range).map_err(|e| format!("version {}: spark range: {e}", self.version))?;
        Ok(range.matches(engine))
    }
}

/// One package in the index, with every published version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub about: About,
    pub versions: Vec<IndexVersion>,
}

/// A parsed `index.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    pub packages: BTreeMap<String, Package>,
}

impl Index {
    pub fn parse(text: &str) -> Result<Self, String> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
        if let Some(format) = table.get("format")
            && format.as_integer() != Some(INDEX_FORMAT)
        {
            return Err(format!("format = {INDEX_FORMAT} expected"));
        }
        for key in table.keys() {
            if !matches!(key.as_str(), "format" | "package" | "packages") {
                return Err(format!("unknown key '{key}' (allowed: format, [[package]])"));
            }
        }
        let entries = match (table.get("package"), table.get("packages")) {
            (Some(_), Some(_)) => return Err("use [[package]], not both [[package]] and [[packages]]".into()),
            (Some(value), None) | (None, Some(value)) => {
                value.as_array().ok_or("package must be an array of [[package]] tables")?.as_slice()
            }
            (None, None) => &[][..],
        };
        let mut packages: BTreeMap<String, Package> = BTreeMap::new();
        for entry in entries {
            let entry = entry.as_table().ok_or("[[package]] must be a table")?;
            for key in entry.keys() {
                if !matches!(key.as_str(), "name" | "versions") && !crate::about::KEYS.contains(&key.as_str()) {
                    let allowed = crate::about::KEYS.join(", ");
                    return Err(format!("[[package]]: unknown key '{key}' (allowed: name, versions, {allowed})"));
                }
            }
            let name = entry.get("name").and_then(toml::Value::as_str).ok_or("[[package]]: needs name = \"...\"")?.to_string();
            if !crate::packages::valid_name(&name) {
                return Err(format!("package name '{name}': use lowercase letters, digits and '-'"));
            }
            if packages.contains_key(&name) {
                return Err(format!("package '{name}' is listed twice"));
            }
            let about = About::read(entry).map_err(|e| format!("package '{name}': {e}"))?;
            let versions = entry
                .get("versions")
                .and_then(toml::Value::as_array)
                .ok_or_else(|| format!("package '{name}': needs versions = [{{ version = \"1.0.0\", ... }}]"))?;
            let mut parsed = Vec::with_capacity(versions.len());
            for version in versions {
                parsed.push(parse_version_entry(&name, version)?);
            }
            if parsed.is_empty() {
                return Err(format!("package '{name}' has no versions"));
            }
            let mut seen = std::collections::BTreeSet::new();
            for version in &parsed {
                if !seen.insert(version.version.clone()) {
                    return Err(format!("package '{name}': version '{}' is listed twice", version.version));
                }
            }
            packages.insert(name.clone(), Package { name, about, versions: parsed });
        }
        Ok(Self { packages })
    }

    pub fn package(&self, name: &str) -> Option<&Package> {
        self.packages.get(name)
    }

    /// The newest version that accepts `engine`; `None` when the package has no compatible version.
    pub fn newest_compatible(&self, name: &str, engine: &str) -> Option<&IndexVersion> {
        let engine = Version::parse(engine).ok()?;
        let package = self.package(name)?;
        let mut versions: Vec<&IndexVersion> =
            package.versions.iter().filter(|version| version.supports(engine).unwrap_or(false)).collect();
        versions.sort_by_key(|version| std::cmp::Reverse(version.parsed().ok()));
        versions.first().copied()
    }

    /// Picks the newest version in `requirement` that also accepts `engine`.
    pub fn select(&self, name: &str, requirement: &VersionReq, engine: &str) -> Result<Selected, String> {
        let package = self.package(name).ok_or_else(|| format!("no package '{name}' in the registry (try `spark search {name}`)"))?;
        let engine_version = Version::parse(engine).map_err(|e| format!("this Spark version: {e}"))?;
        let mut matching: Vec<&IndexVersion> =
            package.versions.iter().filter(|version| version.parsed().is_ok_and(|v| requirement.matches(v))).collect();
        if matching.is_empty() {
            let available: Vec<&str> = package.versions.iter().map(|version| version.version.as_str()).collect();
            return Err(format!("package '{name}': no version matches '{requirement}' (available: {})", available.join(", ")));
        }
        matching.sort_by_key(|version| std::cmp::Reverse(version.parsed().ok()));
        let mut incompatible = Vec::new();
        for version in matching {
            if version.supports(engine_version)? {
                return Ok(Selected {
                    name: package.name.clone(),
                    description: package.about.description.clone(),
                    version: version.version.clone(),
                    git: version.git.clone(),
                    rev: version.rev.clone(),
                    sha256: version.sha256.clone(),
                    spark: version.spark.clone(),
                });
            }
            incompatible.push(format!("{} (Spark {})", version.version, version.spark.as_deref().unwrap_or("*")));
        }
        Err(format!(
            "package '{name}': no version in '{requirement}' supports this Spark {engine}; it requires {}",
            incompatible.join(", ")
        ))
    }

    /// Packages whose name, description, author or tags contain `word` (case-insensitive), with their newest compatible version.
    pub fn search(&self, word: &str, engine: &str) -> Vec<Hit> {
        let word = word.to_lowercase();
        self.packages
            .values()
            .filter(|package| package.name.contains(&word) || package.about.mentions(&word))
            .map(|package| {
                let newest = self
                    .newest_compatible(&package.name, engine)
                    .or_else(|| package.versions.iter().max_by_key(|version| version.parsed().ok()));
                Hit {
                    name: package.name.clone(),
                    description: package.about.description.clone(),
                    version: newest.map(|version| version.version.clone()),
                    spark: newest.and_then(|version| version.spark.clone()),
                }
            })
            .collect()
    }
}

fn parse_version_entry(package: &str, value: &toml::Value) -> Result<IndexVersion, String> {
    let table = value.as_table().ok_or_else(|| format!("package '{package}': a version must be a table"))?;
    for key in table.keys() {
        if !matches!(key.as_str(), "version" | "git" | "rev" | "sha256" | "spark") {
            return Err(format!("package '{package}': a version has the keys version, git, rev, sha256, spark (not '{key}')"));
        }
    }
    let string = |key: &str| {
        table
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("package '{package}': a version needs {key} = \"...\""))
    };
    let version = string("version")?;
    Version::parse(&version).map_err(|e| format!("package '{package}': {e}"))?;
    let git = string("git")?;
    crate::packages::check_git_url(&git).map_err(|e| format!("package '{package}' version {version}: {e}"))?;
    let rev = string("rev")?;
    if rev.is_empty() || rev.starts_with('-') || rev.chars().any(char::is_control) {
        return Err(format!("package '{package}' version {version}: rev must be a tag, branch or commit"));
    }
    let sha256 = string("sha256")?;
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("package '{package}' version {version}: sha256 must be 64 hex digits (spark publish-index-entry)"));
    }
    let spark = match table.get("spark") {
        None => None,
        Some(value) => {
            let range = value.as_str().ok_or_else(|| format!("package '{package}' version {version}: spark must be a \"range\""))?;
            VersionReq::parse(range).map_err(|e| format!("package '{package}' version {version}: spark: {e}"))?;
            Some(range.to_string())
        }
    };
    Ok(IndexVersion { version, git, rev, sha256, spark })
}

/// A package version chosen from the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    pub name: String,
    pub description: Option<String>,
    pub version: String,
    pub git: String,
    pub rev: String,
    pub sha256: String,
    pub spark: Option<String>,
}

/// One `spark search` result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub spark: Option<String>,
}

/// A loaded index and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub index: Index,
    pub source: String,
    /// The source could not be reached and the copy in [`CACHE_DIR`] was used.
    pub cached: bool,
    /// Folder with the pictures the index names; a picture that is missing was missing in the index too.
    pub pictures: PathBuf,
}

/// `registry = "..."` of `game.toml`, or [`DEFAULT_REGISTRY`].
pub fn configured_source(game: &Path) -> Result<String, String> {
    let path = game.join(crate::manifest::FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(DEFAULT_REGISTRY.to_string()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()))?;
    match table.get("registry") {
        None => Ok(DEFAULT_REGISTRY.to_string()),
        Some(value) => value
            .as_str()
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("{}: registry must be a non-empty URL or folder", path.display())),
    }
}

/// Loads the index of `game` (its `registry =`), falling back to the cached copy when the source is unreachable.
pub fn load(game: &Path) -> Result<Loaded, String> {
    load_with(game, None)
}

/// [`load`] with an explicit source (`--registry URL`); `None` uses `game.toml`.
pub fn load_with(game: &Path, source: Option<&str>) -> Result<Loaded, String> {
    crate::packages::read_access(game)?.load_registry(source)
}

pub(crate) fn load_source(game: &Path, source: &str) -> Result<Loaded, String> {
    let cache = cache_path(game, source);
    let pictures = cache.with_extension("");
    match Fetched::from(game, source).and_then(|fetched| Ok((fetched.text()?, fetched))) {
        Ok((text, fetched)) => {
            let index = Index::parse(&text).map_err(|e| format!("registry '{source}': {e}"))?;
            write_cache(&cache, &text)?;
            copy_pictures(&index, &fetched.dir, &pictures)?;
            Ok(Loaded { index, source: source.to_string(), cached: false, pictures })
        }
        Err(fetch_error) => {
            let text = std::fs::read_to_string(&cache)
                .map_err(|_| format!("registry '{source}': {fetch_error}; no cached index at {} (run once online)", cache.display()))?;
            let index = Index::parse(&text).map_err(|e| format!("cached registry {}: {e}", cache.display()))?;
            Ok(Loaded { index, source: source.to_string(), cached: true, pictures })
        }
    }
}

/// The folder of an index: a local one, or a checkout that is deleted when this is dropped.
struct Fetched {
    dir: PathBuf,
    checkout: bool,
}

impl Drop for Fetched {
    fn drop(&mut self) {
        if self.checkout {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl Fetched {
    fn from(game: &Path, source: &str) -> Result<Self, String> {
        let dir = game.join(source);
        if dir.is_dir() {
            return Ok(Self { dir, checkout: false });
        }
        if !looks_like_git_url(source) {
            return Err(format!("registry folder '{}' has no {INDEX_FILE}", dir.display()));
        }
        let (dir, _commit) = crate::packages::fetch_git(source, None, None)?;
        Ok(Self { dir, checkout: true })
    }

    fn text(&self) -> Result<String, String> {
        let file = self.dir.join(INDEX_FILE);
        std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))
    }
}

/// Copies the pictures of the packages next to the cached index. A picture that cannot be used is left out: it must not
/// keep anybody from installing a package.
fn copy_pictures(index: &Index, from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        std::fs::remove_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    for path in index.packages.values().filter_map(|p| p.about.preview.as_ref()) {
        let (source, target) = (from.join(path), to.join(path));
        // A link could point anywhere on this machine.
        let usable = std::fs::symlink_metadata(&source).is_ok_and(|m| m.is_file() && m.len() <= PREVIEW_BYTES);
        if usable && let Some(folder) = target.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            std::fs::copy(&source, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    Ok(())
}

fn looks_like_git_url(source: &str) -> bool {
    source.starts_with("https://") || source.starts_with("http://") || source.starts_with("ssh://") || source.starts_with("git@")
}

fn cache_path(game: &Path, source: &str) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(source.as_bytes());
    let key = spark_core::sha256::hex(&hash.finalize());
    game.join(CACHE_DIR).join(format!("{}.toml", &key[..CACHE_KEY_LEN]))
}

fn write_cache(path: &Path, text: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("bad registry cache path")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, text).map_err(|e| format!("{}: {e}", temporary.display()))?;
    let result = std::fs::rename(&temporary, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

/// The index entry of the package folder `dir`, ready to paste into `index.toml`.
///
/// `git` and `rev` default to the repository of `dir` (`git remote get-url origin` / `HEAD`); pass them for a folder
/// that is not a checkout. `spark` overrides the engine range (default: `>=<package.toml spark>`, or `*`).
pub fn index_entry(dir: &Path, git: Option<&str>, rev: Option<&str>, spark: Option<&str>) -> Result<(IndexVersion, Package), String> {
    let info = crate::packages::read_package(dir)?;
    let git = match git {
        Some(git) => git.to_string(),
        None => crate::packages::git(&["remote", "get-url", "origin"], Some(dir))
            .map_err(|e| format!("{}: pass --git URL (no git remote): {e}", dir.display()))?,
    };
    let (rev, sha256) = match rev {
        Some(rev) => (rev.to_string(), crate::packages::tree_hash(dir)?),
        None => {
            // The hash is of the committed files: that is what others download. The files in the folder can have
            // edits, or the line ends of this system.
            let whole = std::path::absolute(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let (checkout, commit) = crate::packages::fetch_git(&whole.to_string_lossy(), None, None)
                .map_err(|e| format!("{}: pass --rev REV (not a git checkout): {e}", dir.display()))?;
            let committed = crate::packages::read_package(&checkout).and_then(|i| Ok((i, crate::packages::tree_hash(&checkout)?)));
            let _ = std::fs::remove_dir_all(&checkout);
            let (committed, hash) = committed.map_err(|e| format!("the last commit: {e}"))?;
            if committed != info {
                return Err(format!("{}: commit {} first", dir.display(), crate::packages::PACKAGE_FILE));
            }
            (commit, hash)
        }
    };
    let spark = match spark {
        Some(range) => {
            VersionReq::parse(range)?;
            Some(range.to_string())
        }
        None => info.spark.as_ref().map(|version| format!(">={version}")),
    };
    let version = IndexVersion { version: info.version.clone(), git, rev, sha256, spark };
    let mut about = info.about;
    // The index keeps the pictures together.
    if let Some(path) = &mut about.preview {
        let extension = path.rsplit_once('.').map_or("png", |(_, e)| e);
        *path = format!("previews/{}.{}", info.name, extension.to_ascii_lowercase());
    }
    let package = Package { name: info.name, about, versions: vec![version.clone()] };
    Ok((version, package))
}

/// How [`index_entry`] is printed: a block that can be pasted into `index.toml`.
pub fn index_entry_toml(package: &Package) -> String {
    let mut doc = toml_edit::DocumentMut::new();
    // A fresh document has no entry that could be wrong.
    let _ = insert_package(&mut doc, package);
    doc.to_string()
}

fn insert_package(doc: &mut toml_edit::DocumentMut, package: &Package) -> Result<(), String> {
    use toml_edit::{ArrayOfTables, Item, Table, value};
    let list = doc.entry("package").or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
    let list = list.as_array_of_tables_mut().ok_or("write the packages as [[package]] tables")?;
    let at = list.iter().position(|t| t.get("name").and_then(Item::as_str) == Some(&package.name));
    let at = at.unwrap_or_else(|| {
        let mut table = Table::new();
        table["name"] = value(&package.name);
        list.push(table);
        list.len() - 1
    });
    let table = list.get_mut(at).ok_or("no such package")?;
    package.about.write(table);
    let versions = table.entry("versions").or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
    let versions = versions.as_array_of_tables_mut().ok_or("write the versions as [[package.versions]] tables")?;
    for version in &package.versions {
        if versions.iter().any(|t| t.get("version").and_then(Item::as_str) == Some(&version.version)) {
            return Err(format!("version {} is already in the index; raise the version in package.toml", version.version));
        }
        let mut table = Table::new();
        let keys = [("version", &version.version), ("git", &version.git), ("rev", &version.rev), ("sha256", &version.sha256)];
        for (key, text) in keys {
            table[key] = value(text);
        }
        if let Some(spark) = &version.spark {
            table["spark"] = value(spark);
        }
        versions.push(table);
    }
    Ok(())
}

/// Adds the package to the index in the folder `index` (made when it is not there) with its picture. A published version
/// never changes: other games have its hash in their lock.
pub fn publish(dir: &Path, package: &Package, index: &Path) -> Result<(), String> {
    let file = index.join(INDEX_FILE);
    let text = match std::fs::read_to_string(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", file.display())),
        text => text.unwrap_or_default(),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| format!("{}: {e}", file.display()))?;
    insert_package(&mut doc, package).map_err(|e| format!("{}: package '{}': {e}", file.display(), package.name))?;
    let text = doc.to_string();
    Index::parse(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    let picture = crate::packages::read_package(dir)?.about.preview;
    if let (Some(from), Some(to)) = (picture, &package.about.preview) {
        let (from, to) = (dir.join(from), index.join(to));
        if std::fs::metadata(&from).is_ok_and(|m| m.len() > PREVIEW_BYTES) {
            return Err(format!("{}: a preview is at most {} MB", from.display(), PREVIEW_BYTES >> 20));
        }
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        std::fs::copy(&from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    write_cache(&file, &text)
}

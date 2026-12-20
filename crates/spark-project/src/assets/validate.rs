//! Validation of a game's asset corpus (RND-AUTOFIX): every defect is a stable code, the file it is in, its cause and
//! a repair.
//!
//! `spark assets --validate [--json]` prints these findings and `spark build` refuses to pack a game that has an
//! error-severity one (unless `--allow-broken`). The validator reads the files themselves, not just the registry: a registry
//! that agrees with itself can still name a file that is gone.
//!
//! ## The classes
//!
//! | Code | Defect |
//! |---|---|
//! | `SPK-1601` | a `spark.import_cache` row whose file is gone (and no file has its hash) |
//! | `SPK-1602` | a cache row whose SHA-256 is not the file's, a cache in another format, a malformed row, or a
//!   missing cache while a scene names a `guid:` |
//! | `SPK-1603` | a `guid:<32 hex>` reference with no cache row |
//! | `SPK-1604` | two rows (the cache's or the registry's) claiming one guid |
//! | `SPK-1605` | a registry row whose kind is not the kind of its extension |
//! | `SPK-1606` | a shipped source loads an asset which exists but is omitted from this build |
//! | `SPK-1103` | a path reference to a file that does not exist (the code `spark check` reports) |
//!
//! The codes are registered in `spark-api` (surface `assets`, range `SPK-16xx`), and this file emits every one of them:
//! `crates/spark-api/tests/codes.rs` walks the emitter sources, so a literal here that the registry does not know fails the
//! build. `SPK-1103` is reused rather than minted twice: it is the registered code for a string that names an asset which
//! does not exist, and the packer refuses both.
//!
//! ## What is not a defect
//!
//! A hand rename with one missing GUID and one unclaimed file of that hash is valid. The engine can follow
//! it, and `spark assets --check` reports the out-of-date cache. A game with no
//! `spark.import_cache` at all is valid while nothing names a `guid:`: every reference is a path.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use spark_core::assets::guid::{guid_of_reference, is_guid_reference};

use super::{
    AssetGuid, Entry, GuidStore, IMPORT_CACHE_FILE, REGISTRY_FILE, Reference, Registered, Registry, identity_index, kind_of,
    read_references, scan,
};

/// The kind of a finding. Every class today is an error: `spark build` refuses a pack with one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The game is invalid: the packer refuses it.
    Error,
}

impl Severity {
    /// The stable token JSON and the text output print.
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
        }
    }
}

/// One defect of the corpus: a code an agent branches on, the file, the cause and the repair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The stable code (`SPK-1602`, `SPK-1103`, ...), see the module table.
    pub code: &'static str,
    pub severity: Severity,
    /// The file the defect is in, as a project path (`spark.import_cache`, `spark.assets.toml`, `scenes/level.scene`, or
    /// the asset file itself).
    pub file: String,
    /// The line of `file` the defect is on, when the defect is a row or a reference.
    pub line: Option<u32>,
    /// The referenced path, separate from the source file, when the defect concerns a particular dependency.
    pub target: Option<String>,
    /// What is wrong, in the words an agent acts on.
    pub cause: String,
    /// The command that repairs it, or the manual fix when no command can.
    pub repair: String,
    /// True when `repair` is a command a caller may run (`spark assets . --update`); false when it is a manual fix.
    pub repair_is_command: bool,
}

/// What `spark assets --validate` found in one game folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Every finding, sorted by `(file, line, code)` so two runs print the same order.
    pub findings: Vec<Finding>,
    /// How many import cache rows were read, for the one call with a summary count.
    pub cache_rows: usize,
    /// How many registry rows were read.
    pub registry_rows: usize,
    /// How many references to assets the sources of the game make.
    pub references: usize,
}

impl Report {
    /// The error-severity findings.
    pub fn errors(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|f| f.severity == Severity::Error)
    }

    /// True when the corpus is valid: nothing the packer would refuse.
    pub fn ok(&self) -> bool {
        self.errors().next().is_none()
    }
}

/// Code: a `spark.import_cache` row whose file is missing.
pub const CODE_CACHE_FILE_MISSING: &str = "SPK-1601";
/// Code: a cache row whose SHA-256 is not the file's, or a cache in another format.
pub const CODE_CACHE_STALE: &str = "SPK-1602";
/// Code: a `guid:<32 hex>` reference with no cache row.
pub const CODE_GUID_UNKNOWN: &str = "SPK-1603";
/// Code: two rows claiming one guid.
pub const CODE_GUID_DUPLICATE: &str = "SPK-1604";
/// Code: a registry row whose kind is not the kind of its extension.
pub const CODE_KIND_MISMATCH: &str = "SPK-1605";
/// Code: a shipped source loads a file omitted from the export.
pub const CODE_NOT_SHIPPED: &str = "SPK-1606";
/// Code: a path reference to a file that does not exist (the registered `SPK-1103`).
pub const CODE_PATH_MISSING: &str = "SPK-1103";

/// One parsed row of `spark.import_cache`.
struct Row {
    line: u32,
    guid: AssetGuid,
    path: String,
    sha256: Option<String>,
    /// A second row for this guid or this path: already reported, so it is not cross-checked against the files.
    duplicate: bool,
}

/// Validates the asset corpus of the game in `dir` (the folder that holds `main.luau`).
pub fn validate(dir: &Path) -> Result<Report, String> {
    inspect(dir, None)
}

/// Known loads (not every string in the inventory), captured in the same pass as the asset report.
/// A tool script omitted from the export does not require the assets that only it uses.
#[derive(Default)]
pub struct ExportDependencies(Vec<(String, u32, String)>);

impl ExportDependencies {
    pub(super) fn record(&mut self, from: &str, line: u32, target: &str) {
        self.0.push((from.into(), line, target.into()));
    }

    pub(super) fn module(&mut self, dir: &Path, from: &str, line: u32, spec: &str) {
        use spark_core::vfs::module::{find_file, resolve_spec};
        if let Ok(rel) = resolve_spec(from, spec)
            && let Ok(file) = find_file(dir, &rel)
        {
            self.record(from, line, &file);
        }
    }

    /// Compare against the actual game-relative files selected by the native or web exporter.
    pub fn check(self, files: &[PathBuf], report: &mut Report) {
        let included: BTreeSet<_> = files.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
        for (file, line, target) in self.0 {
            if included.contains(&file) && !included.contains(&target) {
                report.findings.push(Finding {
                    code: CODE_NOT_SHIPPED,
                    severity: Severity::Error,
                    target: Some(target.clone()),
                    file,
                    line: Some(line),
                    cause: format!("'{target}' exists locally but is not shipped in this build"),
                    repair: "remove the matching game.toml exclude; for files in development folders, move them into the game and update references".into(),
                    repair_is_command: false,
                });
            }
        }
        sort_findings(&mut report.findings);
    }
}

/// Incoming references for an editor move or deletion. Include the same static
/// module loads, attached scripts and data paths as the exporter, even when
/// those targets are not entries in the asset registry.
pub fn incoming_references(dir: &Path, relative: &Path) -> Result<Vec<(String, u32, String)>, String> {
    let assets = scan(dir)?;
    let registry = Registry::load(dir)?;
    let index = identity_index(Some(&registry), None);
    let mut dependencies = ExportDependencies::default();
    let refs = read_references(
        dir,
        &assets,
        Some(&registry),
        &index,
        super::ReferenceScan { exports: Some(&mut dependencies), ..Default::default() },
        |_, _, _| {},
    );
    let mut sites = dependencies.0;
    sites.extend(refs.into_iter().filter_map(|r| r.resolved.map(|target| (r.from, r.line, target))));
    sites.retain(|(_, _, target)| Path::new(target).starts_with(relative));
    sites.sort();
    sites.dedup();
    Ok(sites)
}

/// Validate without touching the output directory, retaining definite loads for the later file-selection check.
pub fn validate_for_export(dir: &Path) -> Result<(Report, ExportDependencies), String> {
    let mut dependencies = ExportDependencies::default();
    let report = inspect(dir, Some(&mut dependencies))?;
    Ok((report, dependencies))
}

fn sort_findings(findings: &mut [Finding]) {
    findings.sort_by(|a, b| (&a.file, a.line, a.code, &a.cause).cmp(&(&b.file, b.line, b.code, &b.cause)));
}

fn inspect(dir: &Path, exports: Option<&mut ExportDependencies>) -> Result<Report, String> {
    let assets = scan(dir)?;
    let registry = Registry::load(dir)?;
    let update = format!("spark assets {} --update", dir.display());
    let mut findings = Vec::new();

    // The engine import cache: read as text, not through `GuidStore::load`, so a cache written in another format is a
    // finding with a line instead of a hard error that hides the rest of the corpus.
    let cache_file = dir.join(IMPORT_CACHE_FILE);
    let mut rows: Vec<Row> = Vec::new();
    let present = cache_file.is_file();
    if present {
        let text = std::fs::read_to_string(&cache_file).map_err(|e| format!("cannot read '{}': {e}", cache_file.display()))?;
        rows = parse_cache(&text, &engine_cache_format(), &update, &mut findings);
        check_rows(&rows, &assets, dir, &update, &mut findings);
    }
    let cache_entries: Vec<(AssetGuid, String)> = rows.iter().map(|row| (row.guid, row.path.clone())).collect();
    let cached: BTreeSet<AssetGuid> = rows.iter().map(|row| row.guid).collect();

    check_registry(dir, &registry, &rows, &update, &mut findings);

    // Every string of the sources that names an asset: a `guid:` through the cache, a path through the scan.
    let index = identity_index(Some(&registry), Some(&cache_entries));
    let references =
        read_references(dir, &assets, Some(&registry), &index, super::ReferenceScan { exports, ..Default::default() }, |_, _, _| {});
    check_references(&references, present, &cached, &update, &mut findings);

    sort_findings(&mut findings);
    Ok(Report { findings, cache_rows: rows.len(), registry_rows: registry.assets.len(), references: references.len() })
}

/// The format version this engine writes in `spark.import_cache`, taken from the engine instead of hardcoded: an empty
/// store written out is the cache `spark assets --update` writes, header and version line included.
fn engine_cache_format() -> String {
    GuidStore::new(Path::new("")).to_text().lines().find_map(|line| line.strip_prefix("version\t")).unwrap_or_default().to_owned()
}

/// The rows of a cache text, reporting the rows that do not parse and a format this engine does not read.
fn parse_cache(text: &str, expected: &str, update: &str, findings: &mut Vec<Finding>) -> Vec<Row> {
    fn stale(findings: &mut Vec<Finding>, line: u32, cause: String, update: &str) {
        findings.push(Finding {
            code: CODE_CACHE_STALE,
            severity: Severity::Error,
            target: None,
            file: IMPORT_CACHE_FILE.to_string(),
            line: Some(line),
            cause,
            repair: update.to_string(),
            repair_is_command: true,
        });
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut seen_guid: BTreeMap<AssetGuid, u32> = BTreeMap::new();
    let mut seen_path: BTreeMap<String, u32> = BTreeMap::new();
    for (index, raw) in text.lines().enumerate() {
        let line = (index + 1) as u32;
        let text = raw.trim_end_matches('\r');
        if text.trim().is_empty() || text.starts_with('#') {
            continue;
        }
        if let Some(rest) = text.strip_prefix("version\t") {
            if rest.trim() != expected {
                let cause = format!("the import cache is written in format '{}'; this engine reads '{expected}'", rest.trim());
                stale(findings, line, cause, update);
            }
            continue;
        }
        let fields: Vec<&str> = text.split('\t').collect();
        if fields.len() != 3 {
            let cause = format!("a cache row is three tab separated fields, guid, path and sha256 or '-'; this one has {}", fields.len());
            stale(findings, line, cause, update);
            continue;
        }
        let Ok(guid) = fields[0].trim().parse::<AssetGuid>() else {
            let cause = format!("'{}' is not a guid: 32 lowercase hex digits", fields[0].trim());
            stale(findings, line, cause, update);
            continue;
        };
        let path = match spark_core::vfs::game_relative(fields[1].trim()) {
            Ok(path) => path,
            Err(message) => {
                stale(findings, line, message, update);
                continue;
            }
        };
        let sha256 = match fields[2].trim() {
            "" | "-" => None,
            sha if sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => Some(sha.to_ascii_lowercase()),
            sha => {
                let cause = format!("'{sha}' is not a 64 hex digit sha256 or '-'");
                stale(findings, line, cause, update);
                continue;
            }
        };
        let mut duplicate = false;
        if let Some(first) = seen_guid.get(&guid) {
            findings.push(Finding {
                code: CODE_GUID_DUPLICATE,
                severity: Severity::Error,
                target: None,
                file: IMPORT_CACHE_FILE.to_string(),
                line: Some(line),
                cause: format!("'{guid}' already has a row on line {first}; every reference to it is ambiguous"),
                repair: format!("edit {IMPORT_CACHE_FILE} to drop or re-mint one of the two rows, then run '{update}'"),
                repair_is_command: false,
            });
            duplicate = true;
        }
        if let Some(first) = seen_path.get(&path) {
            let cause = format!("'{path}' already has a row on line {first}; one file cannot be two assets");
            stale(findings, line, cause, update);
            duplicate = true;
        }
        seen_guid.insert(guid, line);
        seen_path.insert(path.clone(), line);
        rows.push(Row { line, guid, path, sha256, duplicate });
    }
    rows
}

/// Cross-checks every cache row against the files: a row whose SHA-256 is not the file's, and a row whose file is gone.
fn check_rows(rows: &[Row], assets: &[Entry], dir: &Path, update: &str, findings: &mut Vec<Finding>) {
    let by_path: BTreeMap<&str, &Entry> = assets.iter().map(|entry| (entry.path.as_str(), entry)).collect();
    // A rename must be unambiguous in both directions. Count the already scanned
    // files once; re-reading the whole project for every missing row is quadratic.
    let path_key = |path: &str| if cfg!(windows) { path.to_lowercase() } else { path.to_owned() };
    let claimed: BTreeSet<_> = rows.iter().map(|r| path_key(&r.path)).collect();
    let mut unclaimed = BTreeMap::<&str, usize>::new();
    for asset in assets.iter().filter(|asset| !claimed.contains(&path_key(&asset.path))) {
        *unclaimed.entry(&asset.sha256).or_default() += 1;
    }
    let mut missing = BTreeMap::<&str, usize>::new();
    for row in rows.iter().filter(|r| !r.duplicate && !by_path.contains_key(r.path.as_str())) {
        if let Some(sha) = row.sha256.as_deref()
            && !dir.join(&row.path).is_file()
        {
            *missing.entry(sha).or_default() += 1;
        }
    }
    for row in rows.iter().filter(|row| !row.duplicate) {
        match by_path.get(row.path.as_str()) {
            Some(entry) => {
                if let Some(sha) = row.sha256.as_deref()
                    && sha != entry.sha256
                {
                    findings.push(Finding {
                        code: CODE_CACHE_STALE,
                        severity: Severity::Error,
                        target: None,
                        file: IMPORT_CACHE_FILE.to_string(),
                        line: Some(row.line),
                        cause: format!("the cache has {sha} for '{}'; the file has {}", row.path, entry.sha256),
                        repair: update.to_string(),
                        repair_is_command: true,
                    });
                }
            }
            None => {
                // A file the scan does not track is only a defect when it is really gone.
                if dir.join(&row.path).is_file() {
                    continue;
                }
                if let Some(sha) = row.sha256.as_deref()
                    && let Some(&copies) = unclaimed.get(sha)
                {
                    let identities = missing.get(sha).copied().unwrap_or_default();
                    if copies == 1 && identities == 1 {
                        continue;
                    }
                    findings.push(Finding {
                        code: CODE_CACHE_STALE,
                        severity: Severity::Error,
                        target: None,
                        file: IMPORT_CACHE_FILE.to_string(),
                        line: Some(row.line),
                        cause: format!(
                            "ambiguous rename of '{}': {identities} missing identities and {copies} unclaimed files share {sha}",
                            row.path
                        ),
                        repair: format!("restore the intended paths, then run '{update}'"),
                        repair_is_command: false,
                    });
                    continue;
                }
                findings.push(Finding {
                    code: CODE_CACHE_FILE_MISSING,
                    severity: Severity::Error,
                    target: None,
                    file: IMPORT_CACHE_FILE.to_string(),
                    line: Some(row.line),
                    cause: format!("the cache names '{}', which is not in the game folder", row.path),
                    repair: update.to_string(),
                    repair_is_command: true,
                });
            }
        }
    }
}

/// Registry rows: wrong kinds, duplicate GUIDs and conflicting identities for the same path.
fn check_registry(dir: &Path, registry: &Registry, rows: &[Row], update: &str, findings: &mut Vec<Finding>) {
    // `Registry::parse` re-derives the kind from the path (`kind_of`), so a registry row that lies about its kind still loads:
    // the text of `spark.assets.toml` is the only place the recorded kind survives.
    let text = std::fs::read_to_string(dir.join(REGISTRY_FILE)).unwrap_or_default();
    let table: toml::Table = text.parse().unwrap_or_default();
    let cache: BTreeMap<_, _> = rows.iter().filter(|row| !row.duplicate).map(|row| (row.path.as_str(), row)).collect();
    for asset in table.get("asset").and_then(toml::Value::as_array).into_iter().flatten() {
        let Some(path) = asset.get("path").and_then(toml::Value::as_str) else { continue };
        // Compare only explicit GUIDs at the same path. A legacy registry's synthesized
        // GUID is not authoritative, and a hand rename may still resolve by hash.
        if let Some(row) = cache.get(path)
            && let Some(guid) = asset.get("guid").and_then(toml::Value::as_str).and_then(|s| s.parse::<AssetGuid>().ok())
            && row.guid != guid
        {
            findings.push(Finding {
                code: CODE_CACHE_STALE,
                severity: Severity::Error,
                target: None,
                file: IMPORT_CACHE_FILE.to_string(),
                line: Some(row.line),
                cause: format!("'{path}' has GUID '{}' here but '{guid}' in {REGISTRY_FILE}", row.guid),
                repair: format!(
                    "restore the intended GUID for '{path}' in both {REGISTRY_FILE} and {IMPORT_CACHE_FILE}, then run '{update}'"
                ),
                repair_is_command: false,
            });
        }
        let Some(kind) = asset.get("kind").and_then(toml::Value::as_str) else { continue };
        let Some(actual) = kind_of(path) else { continue };
        if actual == kind {
            continue;
        }
        let id = asset.get("id").and_then(toml::Value::as_str).unwrap_or("this asset");
        findings.push(Finding {
            code: CODE_KIND_MISMATCH,
            severity: Severity::Error,
            target: None,
            file: REGISTRY_FILE.to_string(),
            line: registry_line(&text, id),
            cause: format!("'{path}' is recorded as '{kind}', but its extension says '{actual}'"),
            repair: format!("set the kind of {id} in {REGISTRY_FILE} to '{actual}' (or drop the row and run '{update}')"),
            repair_is_command: false,
        });
    }
    let mut seen: BTreeMap<AssetGuid, &Registered> = BTreeMap::new();
    for asset in &registry.assets {
        if let Some(other) = seen.insert(asset.guid, asset) {
            findings.push(Finding {
                code: CODE_GUID_DUPLICATE,
                severity: Severity::Error,
                target: None,
                file: REGISTRY_FILE.to_string(),
                line: None,
                cause: format!("{} and {} are both recorded with guid '{}'", other.id, asset.id, asset.guid),
                repair: format!("give one of them its own row in {REGISTRY_FILE}, then run '{update}'"),
                repair_is_command: false,
            });
        }
    }
}

/// The line of an asset's row in the registry text (the \`id = "a0001"\` line), for a finding that names it.
fn registry_line(text: &str, id: &str) -> Option<u32> {
    let needle = format!("id = \"{id}\"");
    text.lines().position(|line| line.trim() == needle).map(|index| index as u32 + 1)
}

/// References: a `guid:` with no cache row, and a path that names no file.
fn check_references(
    references: &[Reference],
    cache_present: bool,
    cached: &BTreeSet<AssetGuid>,
    update: &str,
    findings: &mut Vec<Finding>,
) {
    let guids: Vec<&Reference> = references.iter().filter(|r| is_guid_reference(&r.text)).collect();
    if cache_present {
        for r in &guids {
            let cause = match guid_of_reference(&r.text) {
                None => format!("'{}' is not a stable asset id: expected guid: and 32 hex digits", r.text),
                Some(guid) if !cached.contains(&guid) => {
                    format!("'{guid}' has no row in {IMPORT_CACHE_FILE}, so the engine cannot load the asset it names")
                }
                Some(_) => continue,
            };
            findings.push(Finding {
                code: CODE_GUID_UNKNOWN,
                severity: Severity::Error,
                target: None,
                file: r.from.clone(),
                line: Some(r.line),
                cause,
                repair: update.to_string(),
                repair_is_command: true,
            });
        }
    } else if !guids.is_empty() {
        // One finding for the whole corpus: without the cache every guid is unknown, and repeating that per reference would
        // hide the one repair that matters.
        findings.push(Finding {
            code: CODE_CACHE_STALE,
            severity: Severity::Error,
            target: None,
            file: IMPORT_CACHE_FILE.to_string(),
            line: None,
            cause: format!("there is no {IMPORT_CACHE_FILE}, so {} guid: reference(s) cannot resolve", guids.len()),
            repair: update.to_string(),
            repair_is_command: true,
        });
    }
    // A literal that names an asset by path, and does not resolve: a `guid:` (class above) and a human id (`a0001`, resolved
    // through the registry) are not paths and would be a false report here.
    for r in references.iter().filter(|r| !is_guid_reference(&r.text) && kind_of(&r.text).is_some() && r.resolved.is_none()) {
        let cause = match &r.suggestion {
            Some(found) => format!("'{}' does not exist; '{found}' is probably the file meant", r.text),
            None => format!("'{}' does not exist", r.text),
        };
        findings.push(Finding {
            code: CODE_PATH_MISSING,
            severity: Severity::Error,
            target: Some(r.text.clone()),
            file: r.from.clone(),
            line: Some(r.line),
            cause,
            repair: "restore the missing file or correct the path in the source, including its case".into(),
            repair_is_command: false,
        });
    }
}

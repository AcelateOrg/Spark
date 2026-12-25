//! `spark assets`: the asset registry of a game (GUIDs, ids, content hashes, who uses what, broken references).
//!
//! Two files hold the identity of an asset and `--update` writes both: `spark.assets.toml` (the human `a0001` id, the
//! GUID and the content hash) and the engine import cache `spark.import_cache` (`<guid>\t<path>\t<sha256>`, what the
//! engine actually loads). Because the registry copies the guid the cache holds, the two cannot disagree.
//!
//! An engine reference is `guid:<32 hex>`; a path is its alias and keeps loading forever, so scenes and scripts written
//! before guids existed keep working. A rename keeps the guid, so a scene that names the guid never breaks.
//!
//! `--validate` is a third mode: it reports every defect of the corpus (a cache row whose file is gone or whose sha256 is
//! not the file's, a `guid:` reference nothing knows, a row whose kind is not its extension, a path reference to a file
//! that does not exist) with a stable code, its cause and the command that repairs it. `spark build` refuses the same
//! defects, so an author and the packer never disagree about what a valid corpus is.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use spark_project::assets::{self, AssetGuid, Change, GuidStore, IMPORT_CACHE_FILE, Reference, Registry, validate};

use crate::util::{EXIT_FAILED, EXIT_OK, EXIT_USAGE, print_json, take_flag};

/// The most findings `--json` lists; `shown` and `truncated` say how many were left out, the counts describe all of them.
const MAX_JSON_FINDINGS: usize = 100;

const USAGE: &str = "usage: spark assets [path/to/game] [--update] [--check] [--json]\n       \
     spark assets [path/to/game] --validate [--json]\n       \
     spark assets [path/to/game] --export-plan [--json]\n       \
     spark assets [path/to/game] --rename OLD NEW [--dry-run] [--json]\n  \
     Lists the assets of a game (textures, models, shaders, sounds, fonts, scenes, prefabs) with their GUIDs, stable ids\n  \
     and SHA-256, who refers to each one, unused assets and broken references (with the file that was probably meant).\n  \
     An engine reference is `guid:<32 hex>`; a path is its alias and keeps loading forever.\n  \
     --update  write spark.assets.toml and spark.import_cache: new files get ids and GUIDs, renamed and edited files keep\n  \
     \x20         theirs\n  \
     --check   also fail when spark.assets.toml or spark.import_cache is out of date or missing (for CI)\n  \
     --validate  check the whole corpus (registry rows, spark.import_cache and the references) and report every defect with\n  \
     \x20         a stable code, its cause and the repair; exit 1 while one remains\n  \
     --export-plan  validate and list the default export inputs without running game code or writing a player\n  \
     --rename  move an asset and rewrite every reference to it (the id and the GUID stay); --dry-run only lists the edits";

/// The engine import cache of the game, as one run sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportCache {
    pub exists: bool,
    pub assets: usize,
    /// A missing file, a path or a sha256 that changed, or an entry for a file that is gone.
    pub stale: bool,
    /// `(guid, path)` of every asset the cache knows: what a `guid:<32 hex>` reference may name.
    entries: Vec<(AssetGuid, String)>,
}

impl ImportCache {
    /// Reads `spark.import_cache` and compares it with the scan of the files.
    fn read(dir: &Path, scan: &[assets::Entry]) -> Result<Self, String> {
        let mut store = GuidStore::load(dir)?;
        let exists = dir.join(IMPORT_CACHE_FILE).is_file();
        // A cache is up to date when it is exactly the scan: every asset under its current path and hash, and no entry
        // left behind by a file that is gone (`--update` drops those with `GuidStore::forget`).
        let mut stale = !exists || store.len() != scan.len();
        for e in scan {
            let recorded = store.guid_for_path(&e.path).and_then(|guid| store.entry(guid));
            match recorded {
                Some(entry) if entry.path == e.path && entry.sha256.as_deref() == Some(e.sha256.as_str()) => {}
                _ => stale = true,
            }
        }
        // Where the file of each guid is *now*: like the engine, a guid whose recorded path is gone is followed by its
        // recorded hash, so an identity reference does not break because a file was renamed by hand.
        let known: Vec<AssetGuid> = store.entries().map(|(guid, _)| guid).collect();
        let mut entries = Vec::with_capacity(known.len());
        for guid in known {
            let path = match store.resolve_guid(guid) {
                Ok(resolved) => resolved.path,
                Err(_) => store.entry(guid).map(|entry| entry.path.clone()).unwrap_or_default(),
            };
            entries.push((guid, path));
        }
        Ok(Self { exists, assets: entries.len(), stale, entries })
    }

    fn to_json(&self) -> Value {
        json!({ "path": IMPORT_CACHE_FILE, "exists": self.exists, "assets": self.assets, "stale": self.stale })
    }
}

/// The facts of one run, shared by the text and JSON output.
pub struct Report {
    pub registry: Registry,
    pub scan: Vec<assets::Entry>,
    pub changes: Vec<Change>,
    pub refs: Vec<Reference>,
    pub cache: ImportCache,
}

impl Report {
    pub fn broken(&self) -> impl Iterator<Item = &Reference> {
        self.refs.iter().filter(|r| r.resolved.is_none())
    }

    /// Assets nothing refers to (a scene may be loaded by a name built at run time: informational).
    pub fn unused(&self) -> Vec<&str> {
        // An import setting follows the file during rename but does not put it in a scene.
        let used: std::collections::BTreeSet<&str> =
            self.refs.iter().filter(|r| r.from != spark_project::import_profile::FILE).filter_map(|r| r.resolved.as_deref()).collect();
        self.registry.assets.iter().map(|a| a.entry.path.as_str()).filter(|p| !used.contains(p)).collect()
    }

    pub fn to_json(&self) -> Value {
        let mut used_by: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        for r in self.refs.iter().filter(|r| r.resolved.is_some()) {
            used_by.entry(r.resolved.as_deref().unwrap_or("")).or_default().push(json!({ "file": r.from, "line": r.line }));
        }
        let assets: Vec<Value> = self
            .registry
            .assets
            .iter()
            .map(|a| {
                json!({
                    "id": a.id, "guid": a.guid.to_string(), "path": a.entry.path, "kind": a.entry.kind,
                    "size": a.entry.size, "sha256": a.entry.sha256,
                    "used_by": used_by.get(a.entry.path.as_str()).cloned().unwrap_or_default(),
                })
            })
            .collect();
        let broken: Vec<Value> =
            self.broken().map(|r| json!({ "file": r.from, "line": r.line, "text": r.text, "suggestion": r.suggestion })).collect();
        let changes: Vec<Value> = self
            .changes
            .iter()
            .map(|c| match c {
                Change::Added { path } => json!({ "change": "added", "path": path }),
                Change::Removed { id, path } => json!({ "change": "removed", "id": id, "path": path }),
                Change::Renamed { id, from, to } => json!({ "change": "renamed", "id": id, "from": from, "to": to }),
                Change::Modified { id, path } => json!({ "change": "modified", "id": id, "path": path }),
            })
            .collect();
        json!({
            "command": "assets",
            "ok": broken.is_empty(),
            "asset_count": assets.len(),
            "assets": assets,
            "import_cache": self.cache.to_json(),
            "unused": self.unused(),
            "broken_references": broken,
            "pending_changes": changes,
        })
    }
}

/// Scans `dir`, compares with `spark.assets.toml` and `spark.import_cache` and reads the references.
pub fn analyze(dir: &Path) -> Result<Report, String> {
    let old = Registry::load(dir)?;
    let scan = assets::scan(dir)?;
    let (registry, changes) = assets::reconcile(&old, &scan);
    let cache = ImportCache::read(dir, &scan)?;
    // A `guid:<32 hex>` names an asset the registry or the engine cache knows; a path names the file itself.
    let guids = assets::identity_index(Some(&registry), Some(&cache.entries));
    let mut refs = assets::references_with_identity(dir, &scan, Some(&registry), &guids)?;
    // A reference to the old path of a renamed file: the registry knows where it went.
    for r in refs.iter_mut().filter(|r| r.resolved.is_none()) {
        let moved = changes.iter().find_map(|c| match c {
            Change::Renamed { from, to, .. } if from == &r.text || r.text.trim_start_matches("./") == from => Some(to.clone()),
            _ => None,
        });
        if moved.is_some() {
            r.suggestion = moved;
        }
    }
    Ok(Report { registry, scan, changes, refs, cache })
}

/// Commit the pair together, then report exactly what was published.
fn update_files(dir: &Path, report: &mut Report) -> Result<(), String> {
    report.registry = assets::update_identities(dir, &report.scan)?;
    let entries: Vec<_> = report.registry.assets.iter().map(|asset| (asset.guid, asset.entry.path.clone())).collect();
    report.cache = ImportCache { exists: true, stale: false, assets: entries.len(), entries };
    Ok(())
}

/// The command parsed correctly but the asset operation itself failed.
fn operation_error(message: &str) -> Value {
    let mut report = crate::util::json_error("assets", message);
    report["exit_code"] = json!(EXIT_FAILED);
    report
}

/// `--rename OLD NEW`: moves the asset, rewrites the references, keeps the id and the GUID in both files.
fn rename(dir: PathBuf, from: &str, to: &str, dry_run: bool, json: bool) -> i32 {
    let fail = |e: String| {
        if json {
            print_json(&operation_error(&e));
        }
        eprintln!("spark assets: {e}");
        EXIT_FAILED
    };
    let result = if dry_run { assets::rename(&dir, from, to, true) } else { assets::rename_with_cache(&dir, from, to) };
    let done = match result {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    if json {
        let edits: Vec<Value> =
            done.edits.iter().map(|(file, line, old, new)| json!({ "file": file, "line": line, "old": old, "new": new })).collect();
        print_json(&json!({
            "command": "assets", "ok": true, "dry_run": dry_run, "id": done.id,
            "guid": done.guid.map(|guid| guid.to_string()), "from": from, "to": to, "edits": edits,
        }));
    } else {
        let verb = if dry_run { "would rewrite" } else { "rewrote" };
        let kept = match (done.id, done.guid) {
            (Some(id), Some(guid)) => format!(" ({id}, {guid})"),
            (Some(id), None) => format!(" ({id})"),
            (None, Some(guid)) => format!(" ({guid})"),
            (None, None) => String::new(),
        };
        println!("spark assets: {from} -> {to}{kept}");
        for (file, line, old, new) in &done.edits {
            println!("  {verb} {file}:{line}: '{old}' -> '{new}'");
        }
    }
    EXIT_OK
}

/// One finding as the JSON both `spark assets --validate --json` and `spark build --json` print, so a caller parses
/// one item shape wherever it reads a defect.
pub fn finding_json(f: &validate::Finding) -> Value {
    json!({
        "code": f.code,
        "severity": f.severity.as_str(),
        "file": f.file,
        "line": f.line,
        "cause": f.cause,
        "repair": f.repair,
        "repair_is_command": f.repair_is_command,
        "target": f.target,
    })
}

/// The one document `--validate --json` prints: the counts describe every finding, `items` is bounded.
fn validate_result_json(report: &validate::Report) -> Value {
    let items: Vec<Value> = report.findings.iter().take(MAX_JSON_FINDINGS).map(finding_json).collect();
    let ok = report.ok();
    json!({
        "command": "assets",
        "validate": true,
        "ok": ok,
        "findings": report.findings.len(),
        "errors": report.errors().count(),
        "checked": {
            "cache_rows": report.cache_rows,
            "registry_rows": report.registry_rows,
            "references": report.references,
        },
        "shown": items.len(),
        "truncated": report.findings.len() > items.len(),
        "items": items,
        "exit_code": if ok { EXIT_OK } else { EXIT_FAILED },
    })
}

struct ExportPlan {
    files: Vec<String>,
    links: Vec<String>,
}

impl ExportPlan {
    /// Use the real selection, including the package read lease and pinned import checks. Don't
    /// run the game, stage a player, create dist/ or touch the project's registry during inspection.
    fn read(dir: &Path) -> Result<(validate::Report, Self), String> {
        let dir = dir.canonicalize().map_err(|e| format!("cannot inspect '{}': {e}", dir.display()))?;
        let packages = crate::dist::ExportPackages::read(&dir)?;
        let manifest = spark_project::manifest::Manifest::load(&dir)?;
        let profile = spark_project::import_profile::ImportProfile::load(&dir)?;
        let (files, links) = packages.files(&dir, &manifest, &dir.join("dist"), std::env::consts::OS)?;
        let (mut report, dependencies) = validate::validate_for_export(&dir)?;
        dependencies.check(&files, &mut report);
        if report.ok() {
            crate::dist::verify_pinned_assets(&profile, &dir, &files)?;
        }
        packages.verify()?;
        let paths = |values: Vec<PathBuf>| values.into_iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
        Ok((report, Self { files: paths(files), links: paths(links) }))
    }

    fn json(&self) -> Value {
        // The editor filters the read-only selection locally. Ordinary CLI and MCP
        // responses keep their documented 100-entry cap.
        let limit = if std::env::var("SPARK_EDITOR_EXPORT_PATHS").as_deref() == Ok("1") { 100_000 } else { MAX_JSON_FINDINGS };
        let list = |paths: &[String]| {
            json!({
                "count": paths.len(),
                "paths": &paths[..paths.len().min(limit)],
                "truncated": paths.len() > limit,
            })
        };
        json!({ "files": list(&self.files), "skipped_links": list(&self.links) })
    }
}

/// `--validate`: one call with the verdict, every defect and its repair. A corpus the validator cannot read fails too:
/// an unreadable folder is not a valid one.
fn validate_corpus(dir: &Path, json: bool, export: bool) -> i32 {
    let read = if export {
        ExportPlan::read(dir).map(|(report, plan)| (report, Some(plan)))
    } else {
        validate::validate(dir).map(|report| (report, None))
    };
    let (report, plan) = match read {
        Ok(report) => report,
        Err(e) => {
            eprintln!("spark assets: {e}");
            if json {
                // An unreadable folder is not a valid one: the same document, with the reason a caller can branch on.
                let mut v = validate_result_json(&validate::Report::default());
                if export {
                    v["export_plan"] = Value::Null;
                }
                v["ok"] = json!(false);
                v["exit_code"] = json!(EXIT_FAILED);
                v["error"] = json!(e);
                print_json(&v);
            }
            return EXIT_FAILED;
        }
    };
    let code = if report.ok() { EXIT_OK } else { EXIT_FAILED };
    if json {
        let mut v = validate_result_json(&report);
        if let Some(plan) = plan {
            v["export_plan"] = plan.json();
        }
        print_json(&v);
        return code;
    }
    if let Some(plan) = plan {
        println!("spark assets: default export would include {} game files (no scripts run)", plan.files.len());
        for path in plan.files {
            println!("  {path}");
        }
        for link in plan.links {
            println!("  skipped link: {link}");
        }
    }
    let errors = report.errors().count();
    if report.ok() {
        println!(
            "spark assets: valid ({} assets, {} cache rows, {} references, {} findings)",
            report.registry_rows,
            report.cache_rows,
            report.references,
            report.findings.len()
        );
        return code;
    }
    for f in &report.findings {
        match f.line {
            Some(line) => println!("  {}:{}: {}: {}", f.file, line, f.code, f.cause),
            None => println!("  {}: {}: {}", f.file, f.code, f.cause),
        }
        println!("    repair: {}{}", f.repair, if f.repair_is_command { "" } else { " (manual)" });
    }
    println!("spark assets: {} findings ({errors} errors)", report.findings.len());
    code
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let update = take_flag(&mut args, "--update");
    let check = take_flag(&mut args, "--check");
    let dry_run = take_flag(&mut args, "--dry-run");
    let export = take_flag(&mut args, "--export-plan");
    let validate_only = take_flag(&mut args, "--validate") || export;
    let usage = |msg: String| {
        if json {
            print_json(&crate::util::json_error("assets", &msg));
        }
        eprintln!("spark assets: {msg}\n{USAGE}");
        EXIT_USAGE
    };
    // `--validate` reads and reports; every mode that writes (or that adds its own notion of "out of date") says so
    // instead of quietly winning or losing the combination.
    if validate_only {
        let conflicts =
            [(update, "--update"), (check, "--check"), (dry_run, "--dry-run"), (args.iter().any(|a| a == "--rename"), "--rename")];
        if let Some((_, flag)) = conflicts.iter().find(|(asked, _)| *asked) {
            let mode = if export { "--export-plan" } else { "--validate" };
            return usage(format!("{mode} cannot be combined with {flag}: it only checks the corpus"));
        }
    }
    let rename_paths = if let Some(at) = args.iter().position(|a| a == "--rename") {
        let Some([from, to]) = args.get(at + 1..at + 3) else {
            return usage("--rename needs two paths: --rename OLD NEW".into());
        };
        if [from, to].iter().any(|path| path.is_empty() || path.starts_with('-')) {
            return usage("--rename needs two nonempty paths without a leading '-'".into());
        }
        let pair = (from.clone(), to.clone());
        args.drain(at..at + 3);
        Some(pair)
    } else {
        None
    };
    if dry_run && rename_paths.is_none() {
        return usage("--dry-run belongs to --rename".into());
    }
    if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
        return usage(format!("unknown option '{a}'"));
    }
    if args.len() > 1 {
        return usage(format!("unexpected argument '{}'", args[1]));
    }
    if let Some(dir) = args.first()
        && !Path::new(dir).is_dir()
    {
        return usage(format!("SPK-1403: game folder not found: '{dir}'"));
    }
    if validate_only {
        return validate_corpus(Path::new(args.first().map(String::as_str).unwrap_or(".")), json, export);
    }
    let dir = PathBuf::from(args.first().map(String::as_str).unwrap_or("."));
    if let Some((from, to)) = rename_paths {
        return rename(dir, &from, &to, dry_run, json);
    }
    let mut report = match analyze(&dir) {
        Ok(r) => r,
        Err(e) => {
            if json {
                print_json(&operation_error(&e));
            }
            eprintln!("spark assets: {e}");
            return EXIT_FAILED;
        }
    };
    let stale = !report.changes.is_empty();
    let cache_stale = report.cache.stale;
    let cache_existed = report.cache.exists;
    if update && let Err(msg) = update_files(&dir, &mut report) {
        if json {
            let mut error = json!({
                "command": "assets", "ok": false, "exit_code": EXIT_FAILED,
                "error": { "code": "cannot_write", "message": msg }
            });
            if let Some(code) = crate::util::extract_registered_code(&msg) {
                error["code"] = json!(code);
                error["error"]["code"] = json!(code);
            }
            print_json(&error);
        }
        eprintln!("spark assets: {msg}");
        return EXIT_FAILED;
    }
    let failed = report.broken().next().is_some() || (check && !update && (stale || cache_stale));
    if json {
        print_json(&result_json(&report, update, stale, failed));
    } else {
        println!(
            "spark assets: {} assets, {} unused, {} broken reference(s)",
            report.registry.assets.len(),
            report.unused().len(),
            report.broken().count()
        );
        for a in &report.registry.assets {
            println!("  {} {} {}", a.id, a.guid, a.entry.path);
        }
        for r in report.broken() {
            match &r.suggestion {
                Some(s) => eprintln!("{}:{}: '{}' does not exist (did you mean '{s}'?)", r.from, r.line, r.text),
                None => eprintln!("{}:{}: '{}' does not exist", r.from, r.line, r.text),
            }
        }
        for c in &report.changes {
            match c {
                Change::Added { path } => println!("  + {path}"),
                Change::Removed { id, path } => println!("  - {path} ({id})"),
                Change::Renamed { id, from, to } => println!("  > {from} -> {to} ({id})"),
                Change::Modified { id, path } => println!("  ~ {path} ({id})"),
            }
        }
        if update {
            println!("spark assets: wrote {} and {IMPORT_CACHE_FILE}", assets::REGISTRY_FILE);
        } else if stale {
            println!("spark assets: {} differs from the files; run `spark assets --update`", assets::REGISTRY_FILE);
        }
        if !update && cache_stale {
            if cache_existed {
                println!("spark assets: {IMPORT_CACHE_FILE} is out of date; run `spark assets --update`");
            } else {
                println!("spark assets: {IMPORT_CACHE_FILE} is missing; run `spark assets --update`");
            }
        }
    }
    if failed { EXIT_FAILED } else { EXIT_OK }
}

/// One JSON object whose `ok` and `exit_code` always agree with the process result.
fn result_json(report: &Report, update: bool, stale: bool, failed: bool) -> Value {
    let mut v = report.to_json();
    v["registry_written"] = json!(update);
    v["ok"] = json!(!failed);
    v["exit_code"] = json!(if failed { EXIT_FAILED } else { EXIT_OK });
    v["stale"] = json!(stale);
    v
}

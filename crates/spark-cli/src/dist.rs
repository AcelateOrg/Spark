//! `spark build path/to/game [--out DIR] [--loose] [--no-zip]`: a build that players double-click.
//!
//! A build validates the game first, with the same `spark check` pass an author would run: a game with a syntax
//! error or a broken prefab is refused before anything is written, because a successful build is what a player (and an
//! AI agent) reads as "this works". The asset corpus is validated too (`spark_project::assets::validate`): a cache row
//! whose file is gone, a `guid:` reference nothing knows or a path reference to a file that does not exist refuses the
//! pack with the same code `spark assets --validate` prints. `--skip-check` packages without looking; `--allow-broken`
//! packages despite errors and says so in the report; `--check-frames N` also exercises N frames of the game.
//!
//! Default: ONE executable (`<Name>.exe` on Windows, `<Name>` with the executable bit on Linux / macOS).
//! It is a copy of the running `spark` binary (on Windows with the subsystem
//! switched to GUI: no console window) and every game file (scripts, textures, sounds, models,
//! shaders, fonts, game.toml) packed at its end (see `engine::vfs`). Nothing else is needed next to it.
//! `--loose`: the old layout - the exe plus the game files in a folder (easy to mod).
//! `--app` (macOS): also wraps the executable in `<Name>.app` (Info.plist) so Finder starts it with a double-click.
//!
//! Archive: `.zip` on Windows / macOS, `.tar.gz` on Linux. Entries use fixed timestamps and stable ordering.

use std::path::{Path, PathBuf};

use engine::sha256::{Sha256, hex};
use engine::vfs::{PackWriter, strip_pack};

use crate::platform::Platform;
use spark_project::assets::validate;

use crate::manifest::Manifest;

/// Third-party license notices written next to the executable (the licenses require shipping them with the binary).
const NOTICE_FILE: &str = "THIRD_PARTY_LICENSES.txt";

/// Never a game resource: collect skips dotfiles. Each kind of output has a distinct, versioned tag.
pub(crate) const OWNER_FILE: &str = ".spark-build-owner";
const STAGE_OWNER: &str = "spark.staging/1\n";
const LOOSE_OWNER: &str = "spark.loose/1\n";
const APP_OWNER: &str = "spark.app-bundle/1\n";
const ARCHIVE_OWNER: &str = "spark.archive/1\n";

/// Inspect the entry itself. On Windows this also excludes junctions and other reparse points.
fn plain_metadata(path: &Path) -> Result<Option<std::fs::Metadata>, String> {
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect '{}': {e}", path.display())),
        Ok(meta) => meta,
    };
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    };
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    if link {
        return Err(format!("'{}' is a link; choose a real directory with --out", path.display()));
    }
    Ok(Some(meta))
}

/// The game and output root are canonical. Never replace the game or a directory containing it,
/// even if an author opened the game/ subtree of a previous web export as a project.
pub(crate) fn existing_target(game: &Path, target: &Path) -> Result<Option<std::fs::Metadata>, String> {
    if let Some(parent) = target.parent()
        && !plain_metadata(parent)?.is_some_and(|m| m.is_dir())
    {
        return Err(format!("'{}' is not an output directory", parent.display()));
    }
    let Some(meta) = plain_metadata(target)? else { return Ok(None) };
    let real = target.canonicalize().map_err(|e| format!("cannot resolve '{}': {e}", target.display()))?;
    if game.starts_with(&real) {
        return Err(format!("'{}' is the game itself or contains it. Choose another folder with --out", target.display()));
    }
    Ok(Some(meta))
}

pub(crate) fn mark_output(dir: &Path, tag: &str) -> Result<(), String> {
    write_marker(&dir.join(OWNER_FILE), tag)
}

fn write_marker(path: &Path, tag: &str) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.attributes(0x2); // FILE_ATTRIBUTE_HIDDEN
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(tag.as_bytes()))
        .map_err(|e| format!("cannot write build marker '{}': {e}", path.display()))
}

pub(crate) fn marked_output(dir: &Path, tag: &str) -> bool {
    let marker = dir.join(OWNER_FILE);
    plain_metadata(dir).is_ok_and(|m| m.is_some_and(|m| m.is_dir()))
        && plain_metadata(&marker).is_ok_and(|m| m.is_some_and(|m| m.is_file() && m.len() == tag.len() as u64))
        && std::fs::read(&marker).is_ok_and(|bytes| bytes == tag.as_bytes())
}

/// On macOS an ancestor of the system temp directory is often an alias. Resolve just
/// that prefix, never an explicit output directory, its children, or a link at TMPDIR.
#[cfg(target_os = "macos")]
fn physical_temp_child(requested: &Path) -> Option<PathBuf> {
    let temp: PathBuf = std::env::temp_dir().components().collect();
    let tail = requested.strip_prefix(&temp).ok()?;
    if !temp.is_absolute()
        || tail.as_os_str().is_empty()
        || tail.components().any(|part| !matches!(part, std::path::Component::Normal(_)))
        || !plain_metadata(&temp).is_ok_and(|m| m.is_some_and(|m| m.is_dir()))
    {
        return None;
    }
    Some(temp.canonicalize().ok()?.join(tail))
}

/// Create only missing output directories. A link at an existing output component is not a
/// directory we can safely publish into. Relative paths start at the caller's working directory.
pub(crate) fn prepare_output_root(requested: &Path) -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    let physical = physical_temp_child(requested);
    #[cfg(target_os = "macos")]
    let requested = physical.as_deref().unwrap_or(requested);
    let mut at = PathBuf::new();
    for part in requested.components() {
        at.push(part);
        if matches!(part, std::path::Component::Normal(_)) {
            match plain_metadata(&at)? {
                Some(m) if m.is_dir() => {}
                Some(_) => return Err(format!("'{}' is not a directory", at.display())),
                None => std::fs::create_dir(&at).map_err(|e| format!("cannot create '{}': {e}", at.display()))?,
            }
        }
    }
    requested.canonicalize().map_err(|e| format!("cannot open '{}': {e}", requested.display()))
}

/// How many invalid assets the refusal, the warning and `--json` name before summarizing the rest.
const ASSET_DETAIL_MAX: usize = 10;

/// Never copied into a build.
const SKIP_DIRS: &[&str] = &["tests", "tools", "dist", "screenshots", "target", ".git", ".vscode", ".idea"];
const SKIP_EXT: &[&str] = &["log", "tmp", "bak", "blend1", "spblend", "psd", "kra", "xcf"];

/// A finished file or folder of a build.
#[derive(Debug, PartialEq)]
struct Artifact {
    /// `executable`, `folder`, `app`, `licenses` or `archive`.
    kind: &'static str,
    path: PathBuf,
}

/// The human lines of a build: printed as they come, or kept for the `--json` report.
#[derive(Default)]
struct Log {
    keep: bool,
    out: Vec<String>,
    warnings: Vec<String>,
    /// What the pre-build `spark check` found. `None` when `--skip-check` asked for a packaging-only build.
    validation: Option<crate::check::Report>,
    /// What the asset validation found. `None` with `--skip-check`, like `validation`.
    assets: Option<validate::Report>,
}

impl Log {
    fn say(&mut self, line: String) {
        let line = crate::util::plain_text(&line);
        if self.keep {
            self.out.push(line);
        } else {
            println!("spark build: {line}");
        }
    }

    fn warn(&mut self, line: String) {
        let line = crate::util::plain_text(&line);
        if !self.keep {
            eprintln!("spark build: warning: {line}");
        }
        self.warnings.push(line);
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", crate::USAGE);
        return 0;
    }
    match build(args, &mut Log::default()) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("spark build: {}", crate::util::plain_text(&e));
            1
        }
    }
}

/// `spark build --json`: one JSON object with the artifacts that really exist now.
pub fn run_json(args: &[String]) -> i32 {
    let mut log = Log { keep: true, ..Default::default() };
    let result = build(args, &mut log);
    let code = if result.is_ok() { 0 } else { 1 };
    let (artifacts, error) = match &result {
        Ok(a) => (a.as_slice(), None),
        Err(e) => (&[][..], Some(e.as_str())),
    };
    let artifacts: Vec<_> = artifacts
        .iter()
        .map(|a| {
            let bytes = std::fs::metadata(&a.path).ok().filter(|m| m.is_file()).map(|m| m.len());
            serde_json::json!({ "kind": a.kind, "path": crate::util::plain_path(&a.path), "bytes": bytes })
        })
        .collect();
    // The validation report is the `spark check` report, embedded as-is so a caller parses one shape.
    let validation = match &log.validation {
        Some(report) => serde_json::from_str(&report.to_json()).unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    };
    // Additive: the keys above are unchanged, this one says what the asset corpus looked like.
    let asset_validation = asset_validation_json(log.assets.as_ref());
    crate::util::print_json(&serde_json::json!({
        "command": "build",
        "ok": code == 0,
        "exit_code": code,
        "path": args.iter().find(|a| !a.starts_with("--")),
        "validated": log.validation.is_some(),
        "validation": validation,
        "asset_validation": asset_validation,
        "artifacts": artifacts,
        "warnings": log.warnings,
        "stdout": log.out.join("\n"),
        "stderr": crate::util::plain_text(error.unwrap_or_default()),
    }));
    code
}

/// Parts of a build under construction, next to where they go (so publishing is a rename). Removed on drop.
pub(crate) struct Stage {
    pub(crate) dir: PathBuf,
}

/// Build folders left by earlier builds: on Windows the old exe of a running game can be moved into the stage but not
/// deleted, so the stage stays. Removed once they are older than `age` (a build running now is younger); a folder whose
/// exe is still running is skipped and tried again next time.
fn remove_stale_stages(out_root: &Path, age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(out_root) else { return };
    for e in entries.flatten() {
        let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|d| d >= age);
        if old && e.file_name().to_string_lossy().starts_with(".spark-build-") {
            remove_owned_stage(&e.path());
        }
    }
}

fn remove_owned_stage(dir: &Path) {
    if !marked_output(dir, STAGE_OWNER) {
        return;
    }
    // On Windows a running old player can still be locked. Keep the marker until
    // .old is gone so a later build can retry without guessing who owns the folder.
    let old = dir.join(".old");
    match plain_metadata(&old) {
        Ok(None) => {}
        Ok(Some(m)) if m.is_dir() && std::fs::remove_dir_all(&old).is_ok() => {}
        _ => return,
    }
    let _ = std::fs::remove_dir_all(dir);
}

impl Stage {
    pub(crate) fn new(out_root: &Path) -> Result<Self, String> {
        remove_stale_stages(out_root, std::time::Duration::from_secs(3600));
        for n in 0..1000u32 {
            let dir = out_root.join(format!(".spark-build-{}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    mark_output(&dir, STAGE_OWNER)?;
                    return Ok(Self { dir });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create '{}': {e}", dir.display())),
            }
        }
        Err(format!("cannot create a build folder in '{}'", out_root.display()))
    }

    /// Moves the finished parts into place: all of them, or (when one cannot be replaced) none, with what was there
    /// before put back.
    pub(crate) fn publish(&self, out_root: &Path, names: &[String]) -> Result<(), String> {
        if !marked_output(&self.dir, STAGE_OWNER) {
            return Err(format!("the staging folder '{}' changed during the build", self.dir.display()));
        }
        let old = self.dir.join(".old");
        std::fs::create_dir(&old).map_err(|e| format!("cannot create '{}': {e}", old.display()))?;
        // While .old may hold the only copy, neither Drop nor a later build may sweep this stage.
        std::fs::remove_file(self.dir.join(OWNER_FILE)).map_err(|e| format!("cannot prepare publication: {e}"))?;
        let mut done = Vec::new();
        for name in names {
            let target = out_root.join(name);
            let (had, mut r) = match plain_metadata(&target) {
                Ok(None) => (false, Ok(())),
                Ok(Some(_)) => (true, std::fs::rename(&target, old.join(name))),
                Err(e) => (false, Err(std::io::Error::other(e))),
            };
            if r.is_ok() {
                r = std::fs::rename(self.dir.join(name), &target);
                done.push((name, had, r.is_ok()));
            }
            if let Err(e) = r {
                let mut recovered = true;
                for (name, had, installed) in done.into_iter().rev() {
                    let target = out_root.join(name);
                    if installed {
                        let _ = std::fs::rename(&target, self.dir.join(name));
                    }
                    if had && (!matches!(plain_metadata(&target), Ok(None)) || std::fs::rename(old.join(name), &target).is_err()) {
                        recovered = false;
                        eprintln!(
                            "spark build: cannot put '{}' back; the previous copy is '{}'",
                            target.display(),
                            old.join(name).display()
                        );
                    }
                }
                if recovered {
                    let _ = mark_output(&self.dir, STAGE_OWNER);
                }
                return Err(format!("cannot replace '{}': {e} (is the game still running?)", target.display()));
            }
        }
        let _ = mark_output(&self.dir, STAGE_OWNER);
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        remove_owned_stage(&self.dir);
    }
}

/// Read only the pack index when deciding whether we may replace a previous player.
fn is_built_exe(path: &Path) -> bool {
    engine::vfs::Pack::open(path).is_ok_and(|pack| pack.is_some_and(|p| p.contains("main.luau")))
}

/// What an earlier `spark build` left under this name: a packed executable, a `--loose` folder, an `.app`. Anything
/// else belongs to the user and is never replaced.
fn is_earlier_build(path: &Path) -> bool {
    let Ok(Some(meta)) = plain_metadata(path) else { return false };
    if meta.is_dir() {
        let contents = path.join("Contents");
        return marked_output(path, LOOSE_OWNER)
            || (path.extension().is_some_and(|e| e == "app")
                && plain_metadata(&contents).is_ok_and(|m| m.is_some_and(|m| m.is_dir()))
                && marked_output(&contents.join("Resources"), APP_OWNER));
    }
    meta.is_file() && is_built_exe(path)
}

/// Fixed length even for a game name near the filesystem limit. A receipt is private
/// build metadata, never a game resource, a member of the archive or a JSON artifact.
fn archive_marker_name(archive: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(archive.as_bytes());
    format!(".spark-archive-{}", hex(&hash.finalize()))
}

fn archive_receipt(dir: &Path, archive: &str) -> Result<String, String> {
    use std::io::Read;
    let path = dir.join(archive);
    let error = |e| format!("cannot hash '{}': {e}", path.display());
    let mut file = std::fs::File::open(&path).map_err(error)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(error)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{ARCHIVE_OWNER}{archive}\n{}\n", hex(&hash.finalize())))
}

/// A neighbouring player is not proof of ownership. Refuse an orphan on either side:
/// even a hidden receipt path can already belong to an unrelated file.
fn check_archive(game: &Path, dir: &Path, archive: &str) -> Result<(), String> {
    let path = dir.join(archive);
    let marker = dir.join(archive_marker_name(archive));
    let file = existing_target(game, &path)?;
    let receipt = existing_target(game, &marker)?;
    if file.is_none() && receipt.is_none() {
        return Ok(());
    }
    let receipt_len = (ARCHIVE_OWNER.len() + archive.len() + 1 + 64 + 1) as u64;
    if file.is_some_and(|m| m.is_file())
        && receipt.is_some_and(|m| m.is_file() && m.len() == receipt_len)
        && let Ok(actual) = std::fs::read_to_string(&marker)
        && actual.starts_with(ARCHIVE_OWNER)
        && actual == archive_receipt(dir, archive)?
    {
        return Ok(());
    }
    Err(format!(
        "cannot verify the archive '{}' and its build marker '{}'. Both were left alone; choose a new empty folder with --out or use --no-zip",
        path.display(),
        marker.display()
    ))
}

/// Refuses targets that would destroy something: the game itself (or a folder it lies in), and things that no earlier
/// build made.
fn check_targets(game: &Path, out_root: &Path, names: &[String], archive: Option<&str>) -> Result<(), String> {
    for n in names {
        if Some(n.as_str()) == archive {
            check_archive(game, out_root, n)?;
            continue;
        }
        let target = out_root.join(n);
        if existing_target(game, &target)?.is_none() {
            continue;
        }
        let ours = if n == NOTICE_FILE {
            std::fs::read(&target).is_ok_and(|bytes| bytes == crate::THIRD_PARTY_LICENSES.as_bytes())
        } else {
            is_earlier_build(&target)
        };
        if !ours {
            return Err(format!(
                "'{}' exists and was not made by spark build or has no ownership marker. It was left alone; choose a new empty folder with --out",
                target.display()
            ));
        }
    }
    Ok(())
}

/// What the pre-build check means for packaging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// No errors: build normally.
    Clear,
    /// Errors exist, but `--allow-broken` asked to package anyway.
    Overridden,
    /// Errors exist and the build must stop.
    Refused,
}

/// The one decision `spark build` makes from a `spark check` report. `--skip-check` short-circuits this entirely.
fn verdict(report: &crate::check::Report, allow_broken: bool) -> Verdict {
    if report.ok() {
        Verdict::Clear
    } else if allow_broken {
        Verdict::Overridden
    } else {
        Verdict::Refused
    }
}

/// The first `max` problems as `file:line: message` lines for the build error and the human log.
fn summarize(errors: &[crate::check::Problem], max: usize) -> String {
    let mut lines: Vec<String> = errors
        .iter()
        .take(max)
        .map(|e| match e.line {
            Some(line) => format!("  {}:{}: {}", e.file, line, e.message),
            None => format!("  {}: {}", e.file, e.message),
        })
        .collect();
    if errors.len() > max {
        lines.push(format!("  ... and {} more", errors.len() - max));
    }
    lines.join("\n")
}

/// The first `max` invalid assets as `  <file>:<line>: <code>: <cause>` lines, the code a caller branches on.
pub(crate) fn summarize_assets(errors: &[&validate::Finding], max: usize) -> String {
    let mut lines: Vec<String> = errors
        .iter()
        .take(max)
        .map(|f| match f.line {
            Some(line) => format!("  {}:{}: {}: {}", f.file, line, f.code, f.cause),
            None => format!("  {}: {}: {}", f.file, f.code, f.cause),
        })
        .collect();
    if errors.len() > max {
        lines.push(format!("  ... and {} more", errors.len() - max));
    }
    lines.join("\n")
}

/// The `asset_validation` member of `spark build --json`: the counts of the whole corpus and the first
/// ASSET_DETAIL_MAX error findings in the same item shape `spark assets --validate --json` prints. `null` with
/// `--skip-check`, like `validation`.
fn asset_validation_json(report: Option<&validate::Report>) -> serde_json::Value {
    let Some(report) = report else { return serde_json::Value::Null };
    let errors: Vec<&validate::Finding> = report.errors().collect();
    let items: Vec<serde_json::Value> = errors.iter().take(ASSET_DETAIL_MAX).map(|f| crate::assets_cmd::finding_json(f)).collect();
    serde_json::json!({
        "ok": report.ok(),
        "findings": report.findings.len(),
        "errors": errors.len(),
        "shown": items.len(),
        "truncated": errors.len() > items.len(),
        "items": items,
    })
}

fn report_assets(log: &mut Log, assets: validate::Report, allow_broken: bool) -> Result<(), String> {
    let invalid: Vec<&validate::Finding> = assets.errors().collect();
    let count = invalid.len();
    let detail = summarize_assets(&invalid, ASSET_DETAIL_MAX);
    let (rows, cache_rows, refs) = (assets.registry_rows, assets.cache_rows, assets.references);
    log.assets = Some(assets);
    if count > 0 {
        let plural = if count == 1 { "" } else { "s" };
        if allow_broken {
            log.warn(format!("packaging a game with {count} invalid asset{plural} (--allow-broken):\n{detail}"));
        } else {
            return Err(format!(
                "the game's assets are invalid ({count} error{plural}):\n{detail}\n\
                     fix the references and exclusions (spark assets . --validate checks the local corpus), or pass --allow-broken to package it anyway"
            ));
        }
    } else {
        log.say(format!("assets: selected files are valid ({rows} assets, {cache_rows} cache rows, {refs} references)"));
    }
    Ok(())
}

/// Native and web must select the same game files and hold the same package read lease
/// through publication. A successful export never drops a file of a locked dependency.
pub(crate) struct ExportPackages<'a> {
    access: spark_project::packages::ReadAccess<'a>,
    required: Vec<PathBuf>,
}

impl<'a> ExportPackages<'a> {
    pub(crate) fn read(dir: &'a Path) -> Result<Self, String> {
        let package_access = spark_project::packages::read_access(dir)?;
        let installed = package_access.installed()?;
        for (name, state) in installed.states {
            if let Some(problem) = crate::packages::installed_problem(&name, &state) {
                return Err(problem);
            }
        }
        Ok(Self { access: package_access, required: installed.required_files })
    }

    /// `system` is what [`engine::native::left_out`] takes.
    pub(crate) fn files(&self, dir: &Path, m: &Manifest, out_real: &Path, system: &str) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
        if !self.required.is_empty() && out_real.starts_with(dir.join(spark_project::packages::DIR)) {
            return Err("build output cannot go inside locked packages/; choose another folder with --out".into());
        }
        let mut files = Vec::new();
        let mut links = Vec::new();
        // The output folder may lie inside the game (`--out builds`): an earlier build is never packed into the next one.
        collect(dir, dir, (m, system), out_real, &mut files, &mut links)?;
        crate::blends::keep_used(dir, &mut files);
        prepare_game_files(&mut files)?;
        if !self.required.is_empty() {
            let selected: std::collections::BTreeSet<_> = files.iter().collect();
            if let Some(required) = self.required.iter().find(|path| !selected.contains(path)) {
                return Err(format!(
                    "cannot export locked packages: '{}' would not be shipped; adjust `exclude`, the output location or the package source",
                    required.display()
                ));
            }
        }
        Ok((files, links))
    }

    pub(crate) fn verify(&self) -> Result<(), String> {
        self.access.verify()
    }
}

fn build(args: &[String], log: &mut Log) -> Result<Vec<Artifact>, String> {
    let mut game: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut zip = true;
    let mut loose = false;
    let mut app = false;
    let mut platform = Platform::current();
    let mut skip_check = false;
    let mut allow_broken = false;
    let mut check_frames = 0u32;
    let (mut sign, mut notarize) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a folder")?)),
            "--no-zip" => zip = false,
            "--loose" => loose = true,
            "--app" => app = true,
            "--for" => platform = Platform::named(it.next().ok_or("--for needs windows, linux or macos")?)?,
            "--sign" => sign = Some(it.next().ok_or("--sign needs a certificate")?.clone()),
            "--notarize" => notarize = Some(it.next().ok_or("--notarize needs a keychain profile")?.clone()),
            "--skip-check" => skip_check = true,
            "--allow-broken" => allow_broken = true,
            "--check-frames" => {
                let value = it.next().ok_or("--check-frames needs a frame count")?;
                check_frames = value.parse().map_err(|_| format!("--check-frames needs a frame count, got '{value}'"))?;
            }
            _ if game.is_none() && !a.starts_with("--") => game = Some(PathBuf::from(a)),
            _ => return Err(format!("unexpected argument '{a}'\n{}", crate::USAGE)),
        }
    }
    if app && platform != Platform::MacOs {
        log.warn(format!("--app makes a macOS .app bundle; ignored for {}", platform.label()));
        app = false;
    }
    // A Mac runs only programs whose signature fits. The one of `spark` does as long as nothing is packed behind it.
    app |= platform == Platform::MacOs && platform != Platform::current();
    let signing = crate::sign::Signing::new(sign, notarize, platform)?;
    if signing.is_some() && platform == Platform::MacOs && !app {
        return Err("--sign needs --app on macOS: a program with the game packed at its end cannot be signed".into());
    }
    let game = game.unwrap_or_else(|| PathBuf::from("."));
    let dir = if game.is_file() { game.parent().map(Path::to_path_buf).unwrap_or_default() } else { game.clone() };
    let dir = if dir.as_os_str().is_empty() { PathBuf::from(".") } else { dir };
    let dir = dir.canonicalize().map_err(|e| format!("cannot open '{}': {e}", game.display()))?;
    if !dir.join("main.luau").is_file() {
        return Err(format!("'{}' has no main.luau", dir.display()));
    }
    let mut pending_assets = None;
    let mut checked_scripts = None;
    // A build that ships a game which cannot even start is a lie to its author and to an agent reading exit code 0.
    if !skip_check {
        let (report, scripts) = crate::check::check_export(&dir, check_frames);
        checked_scripts = Some(scripts);
        let verdict = verdict(&report, allow_broken);
        let count = report.errors.len();
        let plural = if count == 1 { "" } else { "s" };
        let detail = summarize(&report.errors, 10);
        log.validation = Some(report);
        match verdict {
            Verdict::Clear => log.say("check: the game passed validation".into()),
            Verdict::Overridden => {
                log.warn(format!("packaging a game with {count} `spark check` error{plural} (--allow-broken):\n{detail}"))
            }
            Verdict::Refused => {
                return Err(format!(
                    "the game fails `spark check` ({count} error{plural}):\n{detail}\n\
                     fix them, or pass --skip-check to package it anyway"
                ));
            }
        }
        let (assets, dependencies) =
            validate::validate_for_export(&dir).map_err(|e| format!("cannot validate the assets of '{}': {e}", dir.display()))?;
        if !assets.ok() && !allow_broken {
            // Fail on a broken local corpus before even creating the output root.
            report_assets(log, assets, false)?;
        } else {
            pending_assets = Some((assets, dependencies));
        }
    }
    let packages = ExportPackages::read(&dir)?;
    let m = Manifest::load(&dir)?;
    let profile = spark_project::import_profile::ImportProfile::load(&dir)?;
    let title = m.title.clone().unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("game".into()));
    let name = file_name(m.build_name.as_deref().unwrap_or(&title));
    let out_root = out.unwrap_or_else(|| dir.join("dist"));
    let out_real = prepare_output_root(&out_root)?;
    if dir == out_real {
        return Err("the game folder cannot be its own export directory; choose --out dist".into());
    }
    let exe_name = platform.exe_name(&name);
    // Early: the check of the game takes longer than finding out that a program is missing.
    let raw = platform.player()?;

    // Everything this build will put into the output folder.
    let main = if app {
        format!("{name}.app")
    } else if loose {
        name.clone()
    } else {
        exe_name.clone()
    };
    let archive = platform.archive_name(&name);
    let mut names = vec![main.clone()];
    if !loose {
        names.push(NOTICE_FILE.to_string());
    }
    if zip {
        names.push(archive.clone());
    }
    let requested_archive = zip.then_some(archive.as_str());
    check_targets(&dir, &out_real, &names, requested_archive)?;

    let (files, links) = packages.files(&dir, &m, &out_real, platform.system())?;
    if let Some(problem) = middleware_problem(&m, &files, platform.system()) {
        log.warn(problem);
    }
    if let Some(problem) = uses_tests(&dir, &files) {
        log.warn(problem);
    }
    if let Some((mut assets, dependencies)) = pending_assets {
        dependencies.check(&files, &mut assets);
        report_assets(log, assets, allow_broken)?;
    }

    // The player executable: the program without any old pack, console hidden.
    let mut raw = raw;
    engine::vfs::strip_signature(&mut raw);
    let mut exe = strip_pack(&raw).to_vec();
    if platform == Platform::Windows && !set_gui_subsystem(&mut exe) {
        log.warn("could not hide the console window (unknown exe format)".into());
    }
    // game.toml `icon`: also the icon of the exe file (Windows) / the .app (macOS).
    let icon = m.icon.as_ref().and_then(|p| match crate::icon::load(&dir.join(p)) {
        Ok(img) => Some(img),
        Err(e) => {
            log.warn(format!("icon: {e}"));
            None
        }
    });
    if platform == Platform::Windows
        && let Some(img) = &icon
    {
        match crate::icon::set_exe_icon(&exe, img) {
            Ok(with_icon) => exe = with_icon,
            Err(e) => log.warn(format!("could not set the exe icon: {e}")),
        }
    }

    for l in &links {
        log.warn(format!("'{}' is a symbolic link; links are not followed and it is NOT in the build", l.display()));
    }

    let stage = Stage::new(&out_real)?;
    // What is made first (the executable or the --loose folder), relative to the stage.
    let first = if loose {
        let target = stage.dir.join(&name);
        std::fs::create_dir_all(&target).map_err(|e| format!("cannot create '{}': {e}", target.display()))?;
        write_exe(&target.join(&exe_name), &exe)?;
        write_file(&target.join(NOTICE_FILE), crate::THIRD_PARTY_LICENSES.as_bytes())?;
        let mut bytes = 0u64;
        for rel in &files {
            let dest = target.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("cannot create '{}': {e}", parent.display()))?;
            }
            bytes += crate::blends::copy(&dir.join(rel), &dest).map_err(|e| format!("cannot copy '{}': {e}", rel.display()))?;
            if let Some(scripts) = &checked_scripts {
                scripts.verify_copy(rel, &dest)?;
            }
        }
        log.say(format!("{} ({} files, {:.1} MB + exe)", dir.display(), files.len(), bytes as f64 / 1e6));
        name.clone()
    } else {
        let mut pack = PackWriter::new();
        for rel in &files {
            let full = dir.join(rel);
            // A file the game could never read is refused before it is read into memory.
            let len = std::fs::metadata(&full).map_err(|e| format!("cannot read '{}': {e}", rel.display()))?.len();
            if len > engine::vfs::MAX_FILE_BYTES {
                return Err(format!(
                    "'{}' is {} MiB; a game reads at most {} MiB per file",
                    rel.display(),
                    len >> 20,
                    engine::vfs::MAX_FILE_BYTES >> 20
                ));
            }
            let bytes = if crate::blends::is_blend(rel) {
                engine::blend::read(&full)?
            } else {
                std::fs::read(&full).map_err(|e| format!("cannot read '{}': {e}", rel.display()))?
            };
            if let Some(scripts) = &checked_scripts {
                scripts.verify_bytes(rel, &bytes)?;
            }
            pack.add(&rel.to_string_lossy().replace('\\', "/"), &bytes)?;
        }
        let (count, raw_bytes) = (pack.count(), pack.raw_bytes);
        let base = exe.len();
        let full = pack.finish(&exe);
        write_exe(&stage.dir.join(&exe_name), &full)?;
        write_file(&stage.dir.join(NOTICE_FILE), crate::THIRD_PARTY_LICENSES.as_bytes())?;
        log.say(format!(
            "{} ({count} files, {:.1} MB packed into {:.1} MB, engine {:.1} MB)",
            dir.display(),
            raw_bytes as f64 / 1e6,
            (full.len() - base) as f64 / 1e6,
            base as f64 / 1e6
        ));
        exe_name.clone()
    };
    verify_pinned_assets(&profile, &stage.dir.join(&first), &files)?;
    if app {
        make_app_bundle(&stage.dir, &name, Path::new(&first), &title, loose, icon.as_ref())?;
        // Part of the bundle, so it has to be there before the signature.
        mark_output(&stage.dir.join(&main).join("Contents/Resources"), APP_OWNER)?;
    }
    if let Some(signing) = &signing {
        let target = if app || !loose { stage.dir.join(&main) } else { stage.dir.join(&main).join(&exe_name) };
        signing.sign(&target)?;
        log.say("signed".into());
        if app && signing.notarize(&target)? {
            log.say("checked by Apple".into());
        }
    }

    let mut published = names.clone();
    if zip {
        let mut entries = vec![main.as_str()];
        if !loose {
            entries.push(NOTICE_FILE);
        }
        let program = match (app, loose) {
            (true, _) => Path::new(&main).join("Contents/MacOS").join(&exe_name),
            (false, true) => Path::new(&main).join(&exe_name),
            (false, false) => PathBuf::from(&exe_name),
        };
        crate::archive::write(&stage.dir, &archive, &entries, &program)
            .map_err(|why| format!("could not create {archive}: {why}. Nothing was replaced; build without an archive with --no-zip"))?;
        let marker = archive_marker_name(&archive);
        write_marker(&stage.dir.join(&marker), &archive_receipt(&stage.dir, &archive)?)?;
        published.push(marker);
    }

    // Keep ownership metadata out of the game resources and the distributable archive.
    if loose && !app {
        mark_output(&stage.dir.join(&main), LOOSE_OWNER)?;
    }
    packages.verify()?;
    if let Some(scripts) = &checked_scripts {
        scripts.verify_project(&dir)?;
    }
    check_targets(&dir, &out_real, &names, requested_archive)?;
    stage.publish(&out_real, &published)?;
    drop(stage);
    let artifacts: Vec<Artifact> = names
        .iter()
        .map(|n| Artifact {
            kind: match n.as_str() {
                n if n == main && app => "app",
                n if n == main && loose => "folder",
                n if n == main => "executable",
                NOTICE_FILE => "licenses",
                _ => "archive",
            },
            path: out_root.join(n),
        })
        .collect();
    for a in &artifacts {
        let size = std::fs::metadata(&a.path).ok().filter(|m| m.is_file()).map(|m| format!(" ({:.1} MB)", m.len() as f64 / 1e6));
        log.say(format!("{}{}", a.path.display(), size.unwrap_or_default()));
    }
    log.say(format!("done. Players run {}", if app { &main } else { &exe_name }));
    Ok(artifacts)
}

fn write_exe(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("cannot write '{}': {e} (is the game still running?)", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot make '{}' executable: {e}", path.display()))?;
        check_player_mode(path)?;
    }
    Ok(())
}

/// Some shared volumes acknowledge chmod without persisting the execute bit.
/// Abort before publishing a broken player or deriving archive modes from it.
#[cfg(unix)]
fn check_player_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let mode = std::fs::metadata(path).map_err(|e| format!("cannot inspect '{}': {e}", path.display()))?.permissions().mode();
    if mode & 0o100 == 0 {
        return Err(format!("'{}' did not retain its executable bit; use a different --out directory", path.display()));
    }
    Ok(())
}

/// `<name>.app/Contents/{Info.plist, MacOS/<name>}` around the built executable (or loose folder).
fn make_app_bundle(
    out_root: &Path,
    name: &str,
    shipped: &Path,
    title: &str,
    loose: bool,
    icon: Option<&image::RgbaImage>,
) -> Result<PathBuf, String> {
    let bundle = out_root.join(format!("{name}.app"));
    std::fs::create_dir(&bundle).map_err(|e| format!("cannot create '{}': {e}", bundle.display()))?;
    let macos = bundle.join("Contents/MacOS");
    for dir in [&macos, &bundle.join("Contents/Resources")] {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create '{}': {e}", dir.display()))?;
    }
    let src = out_root.join(shipped);
    if loose {
        // The whole folder (exe + game files) lives in Contents/MacOS.
        for entry in std::fs::read_dir(&src).map_err(|e| format!("cannot read '{}': {e}", src.display()))?.flatten() {
            let to = macos.join(entry.file_name());
            std::fs::rename(entry.path(), &to).map_err(|e| format!("cannot move into the bundle: {e}"))?;
        }
        let _ = std::fs::remove_dir(&src);
    } else {
        let full = std::fs::read(&src).map_err(|e| format!("cannot read '{}': {e}", src.display()))?;
        let exe = strip_pack(&full);
        write_exe(&macos.join(name), exe)?;
        write_file(&bundle.join("Contents").join(engine::vfs::BUNDLED), &engine::vfs::detach_pack(&full))?;
        std::fs::remove_file(&src).map_err(|e| format!("cannot remove '{}': {e}", src.display()))?;
    }
    let has_icon = match icon.map(crate::icon::icns) {
        Some(Ok(data)) => {
            let res = bundle.join("Contents/Resources");
            write_file(&res.join("icon.icns"), &data)?;
            true
        }
        Some(Err(e)) => {
            eprintln!("spark build: warning: icon: {e}");
            false
        }
        None => false,
    };
    write_file(&bundle.join("Contents/Info.plist"), info_plist(name, title, has_icon).as_bytes())?;
    Ok(bundle)
}

fn info_plist(name: &str, title: &str, icon: bool) -> String {
    let esc = |s: &str| s.replace(char::is_control, " ").replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut id: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    if !name.is_ascii() {
        // Only ASCII is allowed here: without a mark of the whole name "Мир" and "Дом" would be one app for macOS.
        let mark = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
        id = format!("{}-{mark:016x}", id.trim_matches('-')).trim_start_matches('-').to_owned();
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>{title}</string>
  <key>CFBundleDisplayName</key><string>{title}</string>
  <key>CFBundleExecutable</key><string>{exe}</string>
  <key>CFBundleIdentifier</key><string>com.sparkgames.{id}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>{title} uses the microphone when you talk to other players.</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>{icon}
</dict>
</plist>
"#,
        title = esc(title),
        exe = esc(name),
        icon = if icon { "\n  <key>CFBundleIconFile</key><string>icon</string>" } else { "" },
    )
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("cannot write '{}': {e}", path.display()))
}

/// Longest file name made from a title: room for `.app`, `-linux.tar.gz` and the folders before it.
const MAX_NAME: usize = 80;

/// A safe file name from a title (keeps Unicode letters). Windows drops a dot or space at the end and cannot open a
/// file named like a device.
pub(crate) fn file_name(title: &str) -> String {
    let s: String =
        title.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '(' | ')') { c } else { '_' }).collect();
    let edge = |c: char| c.is_whitespace() || c == '.';
    let s: String = s.trim_matches(edge).chars().take(MAX_NAME).collect();
    let s = s.trim_end_matches(edge);
    let stem = s.split('.').next().unwrap_or(s).trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']));
    if s.is_empty() {
        "game".into()
    } else if device {
        format!("_{s}")
    } else {
        s.to_owned()
    }
}

pub(crate) fn prepare_game_files(files: &mut Vec<PathBuf>) -> Result<(), String> {
    if !files.iter().any(|path| path == Path::new("main.luau")) {
        return Err("main.luau would not be shipped. Use a regular entry file and remove it from exclude in game.toml".into());
    }
    let shipped: std::collections::BTreeSet<_> = files.iter().filter(|path| !path.starts_with("spark-import")).cloned().collect();
    files.retain(|path| {
        let Ok(cache) = path.strip_prefix("spark-import") else { return true };
        match cache.extension().and_then(|ext| ext.to_str()) {
            Some("sptex" | "spmdl" | "spvgm") => shipped.contains(&cache.with_extension("")),
            _ => true,
        }
    });
    Ok(())
}

/// Verify the files that will actually ship, not the originals on disk. A stale
/// cache or excluded source must not replace the previous player, even with
/// --skip-check. Only authors opting into export enforcement pay for this pass.
pub(crate) fn verify_pinned_assets(
    profile: &spark_project::import_profile::ImportProfile,
    output: &Path,
    files: &[PathBuf],
) -> Result<(), String> {
    use engine::model_import;
    use engine::texture_import::{cache_path, decode};
    use spark_project::import_profile::FILE;

    if !profile.require_on_export() || (profile.models().next().is_none() && !profile.textures().any(|(_, rule)| rule.codec.is_some())) {
        return Ok(());
    }
    let shipped: std::collections::BTreeSet<_> = files.iter().map(|path| path.to_string_lossy().replace('\\', "/")).collect();
    let pack = if output.is_dir() { None } else { Some(engine::vfs::Pack::open(output)?.ok_or("cannot open the staged player pack")?) };
    let read = |name: &str| -> Result<Vec<u8>, String> {
        if !shipped.contains(name) {
            return Err(format!("'{name}' would not ship; check paths, case and 'exclude' in game.toml"));
        }
        match &pack {
            Some(pack) => pack.read(name).ok_or_else(|| format!("missing '{name}' in the staged player"))?,
            None => engine::vfs::read(&output.join(name)),
        }
    };
    for (name, rule) in profile.textures() {
        let Some(codec) = rule.codec else { continue };
        let cache = cache_path(Path::new(""), Path::new(name)).ok_or_else(|| format!("{FILE}: invalid asset path '{name}'"))?;
        let problem = |why: String| format!("{FILE}: {why}. Run 'spark import .'");
        let source = read(name).map_err(problem)?;
        let bytes = read(&cache.to_string_lossy().replace('\\', "/")).map_err(problem)?;
        if !decode(&bytes, &source).is_some_and(|(image, mips)| rule.accepts(mips.format, image.width, image.height)) {
            return Err(format!("{FILE}: stale or invalid {} cache for '{name}'. Run 'spark import .' before building", codec.label()));
        }
    }
    for (name, rule) in profile.models() {
        let path = Path::new(name);
        let cache = model_import::cache_path(Path::new(""), path).ok_or_else(|| format!("{FILE}: invalid asset path '{name}'"))?;
        let problem = |why: String| {
            format!(
                "{FILE}: '{name}' requires a current .spmdl (lod={}, virtual={}). {why}. Run 'spark import . --asset {name:?}'",
                rule.lod, rule.clusters
            )
        };
        let source = read(name).map_err(problem)?;
        let bytes = read(&cache.to_string_lossy().replace('\\', "/")).map_err(problem)?;
        // Resolve external glTF buffers and images in the same stage, never against the source tree or the host's cwd.
        let mut missing = None;
        let options = model_import::ImportOptions { lod: rule.lod, clusters: rule.clusters };
        if !model_import::is_current_with(path, &source, &bytes, options, |dependency| {
            read(&dependency.to_string_lossy().replace('\\', "/")).map_err(|why| missing = Some(why)).ok()
        }) {
            return Err(problem(missing.unwrap_or_else(|| "Stale or invalid model cache, dependency or LOD setting".to_owned())));
        }
        if rule.clusters {
            let pages = model_import::clusters::file_of(&cache).to_string_lossy().replace('\\', "/");
            if !model_import::clusters::belongs(&read(&pages).map_err(problem)?, &bytes) {
                return Err(problem("The clusters belong to another import".to_owned()));
            }
        }
    }
    Ok(())
}

/// What of FMOD or Wwise would be missing in a build.
fn middleware_problem(m: &Manifest, files: &[PathBuf], system: &str) -> Option<String> {
    let settings = m.middleware.as_ref()?;
    let there = |name: &str| {
        files
            .iter()
            .any(|f| f.starts_with("native/bin") && f.file_stem().is_some_and(|s| s.to_string_lossy().trim_start_matches("lib") == name))
    };
    let engine = settings.engine.code();
    if let Some(name) = spark_middleware::libraries(settings.engine).iter().find(|n| !there(n)) {
        return Some(format!("[middleware]: no {engine} library '{name}' in native/bin/{system}-*/: the built game cannot start {engine}"));
    }
    let banks = files.iter().any(|f| f.starts_with(&settings.banks));
    (!banks).then(|| format!("[middleware]: no banks of {engine} in '{}/'", settings.banks))
}

/// The first script of a build that names a file in `tests/`, which is never shipped.
pub(crate) fn uses_tests(dir: &Path, files: &[PathBuf]) -> Option<String> {
    let named = |text: &str| ["\"tests/", "'tests/", "`tests/", "./tests/", "@game/tests/"].iter().any(|start| text.contains(start));
    let mut scripts = files.iter().filter(|f| f.extension().is_some_and(|e| e == "luau"));
    let script = scripts.find(|f| std::fs::read_to_string(dir.join(f)).is_ok_and(|text| named(&text)))?;
    Some(format!("'{}' uses a file in tests/, which is NOT in the build; move that file elsewhere", crate::util::plain_path(script)))
}

fn skipped(rel: &Path, is_dir: bool, m: &Manifest, system: &str) -> bool {
    if rel == Path::new(spark_project::import_profile::FILE) {
        return true;
    }
    let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.starts_with('.') {
        return true;
    }
    if is_dir && m.mods && rel == Path::new("mods") {
        return true;
    }
    if engine::native::left_out(&rel.to_string_lossy().replace('\\', "/"), is_dir, system) {
        return true;
    }
    if is_dir && rel.components().count() == 1 && SKIP_DIRS.contains(&name.as_str()) {
        return true;
    }
    if !is_dir {
        let ext = rel.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if SKIP_EXT.contains(&ext.as_str()) || name == "error.log" || name.to_ascii_lowercase().ends_with(spark_project::EDITOR_SCRIPT) {
            return true;
        }
    }
    let rel_s = rel.to_string_lossy().replace('\\', "/");
    m.exclude.iter().any(|e| {
        let e = e.trim_matches('/');
        rel_s == e || rel_s.starts_with(&format!("{e}/"))
    })
}

/// Game files to ship (relative paths), minus development leftovers.
///
/// Symbolic links (and Windows junctions) are never followed: a link could point outside the game folder (and pack
/// files like `~/.ssh/id_rsa` into a build that is then shared) or loop back into it. They are left out and listed in
/// `links` so the caller can warn. Only regular files and real folders are shipped.
pub(crate) fn collect(
    root: &Path,
    dir: &Path,
    (m, system): (&Manifest, &str),
    out_dir: &Path,
    out: &mut Vec<PathBuf>,
    links: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read '{}': {e}", dir.display()))?;
    let mut entries = entries.collect::<Result<Vec<_>, _>>().map_err(|e| format!("cannot list '{}': {e}", dir.display()))?;
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        // `DirEntry::file_type` does not follow links
        let kind = entry.file_type().map_err(|e| format!("cannot inspect '{}': {e}", path.display()))?;
        if kind.is_symlink() {
            if !skipped(&rel, kind.is_dir(), m, system) {
                links.push(rel);
            }
            continue;
        }
        let is_dir = kind.is_dir();
        if skipped(&rel, is_dir, m, system) {
            continue;
        }
        if is_dir && path == out_dir && path != root {
            continue;
        }
        if is_dir {
            collect(root, &path, (m, system), out_dir, out, links)?;
        } else if kind.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

/// Switches a PE executable from the console subsystem (3) to the GUI subsystem (2).
fn set_gui_subsystem(exe: &mut [u8]) -> bool {
    if exe.len() < 0x40 || &exe[0..2] != b"MZ" {
        return false;
    }
    let pe = u32::from_le_bytes([exe[0x3c], exe[0x3d], exe[0x3e], exe[0x3f]]) as usize;
    // "PE\0\0" + COFF header (20 bytes) + optional header; Subsystem is at offset 68 in both PE32 and PE32+.
    let field = pe + 4 + 20 + 68;
    if exe.len() < field + 2 || &exe[pe..pe + 4] != b"PE\0\0" {
        return false;
    }
    let magic = u16::from_le_bytes([exe[pe + 24], exe[pe + 25]]);
    if magic != 0x10b && magic != 0x20b {
        return false;
    }
    exe[field..field + 2].copy_from_slice(&2u16.to_le_bytes());
    true
}

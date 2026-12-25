//! `spark check path/to/game [--frames N] [--json]`: finds script errors without a window or GPU.
//!
//! 1. Compiles every `.luau` file of the game (syntax errors in modules that are not required yet).
//! 2. Runs `main.luau` headless (physics on, no audio, no renderer) for N frames (default 60):
//!    `start()`, `update`, `fixed_update`, `render`, timers, tasks and every `require`d module.
//!
//! Prints `file:line: message` per error (or a JSON report with `--json`); exit code 1 on any error.

use std::path::{Path, PathBuf};

use engine::script::ScriptGame;
use engine::{Game, World, run_frame};

use crate::manifest::Manifest;

const USAGE: &str =
    "usage: spark check path/to/game [--frames N] [--seed N] [--json] [--types] [--replay FILE]   (--seed: math.random seed, default 0)";
/// Folders whose `.luau` files are not part of the game.
const SKIP_DIRS: &[&str] = &["dist", "target", "node_modules", "screenshots"];

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub file: String,
    pub line: Option<u32>,
    /// Stable error code (`SPK-1xxx`, see "Error codes" in docs/SPARK_API.md).
    pub code: &'static str,
    pub message: String,
    /// Node id of the object whose attached script failed (object script failures only).
    pub node: Option<String>,
}

/// How far `spark check` got. A static result did not start the game; a startup result ran no frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// Static checks failed; the game never started.
    #[default]
    Static,
    /// `start()` ran, but no frame ran (0 requested, or startup failed).
    Startup,
    /// At least one frame ran (the last one may have failed).
    Frames,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Static => "static",
            Phase::Startup => "startup",
            Phase::Frames => "frames",
        }
    }
}

/// What `--types` did. `ran` is false when the analyzer or the definitions were missing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Types {
    pub requested: bool,
    pub ran: bool,
    pub version: Option<String>,
    /// `.luau` files the analyzer read.
    pub files: usize,
}

/// Why the run stopped. Only `Limit` means the whole check ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Ended {
    /// Static validation failed, so the game never started.
    #[default]
    Static,
    /// The game started but no frame ran (0 requested, or startup failed).
    Startup,
    /// The game called `quit()` before the requested frames.
    Quit,
    /// A frame failed.
    Error,
    /// Every requested frame ran.
    Limit,
}

impl Ended {
    pub fn as_str(self) -> &'static str {
        match self {
            Ended::Static => "static",
            Ended::Startup => "startup",
            Ended::Quit => "quit",
            Ended::Error => "error",
            Ended::Limit => "limit",
        }
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub errors: Vec<Problem>,
    /// How far validation got.
    pub phase: Phase,
    /// Why the run stopped: static validation, startup, `quit()`, a failing frame, or the requested limit.
    pub ended: Ended,
    /// Frames the caller asked for.
    pub requested_frames: u32,
    /// Frames that ran.
    pub frames: u32,
    /// `math.random` seed of the run (0 by default), so a report can be replayed.
    pub seed: u64,
    pub objects: usize,
    /// `.luau` files compiled.
    pub files: usize,
    /// Set when `--types` was asked for; says which analyzer ran (or why none did).
    pub types: Option<Types>,
    /// Things that did not fail the check but the reader should know.
    pub notes: Vec<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn to_json(&self) -> String {
        let errors: Vec<String> = self
            .errors
            .iter()
            .map(|e| {
                let line = e.line.map(|l| l.to_string()).unwrap_or_else(|| "null".into());
                let hint = engine::script::hint(&e.message).map(|h| format!(",\"hint\":{}", json_str(&h))).unwrap_or_default();
                let node = e.node.as_ref().map(|n| format!(",\"node\":{}", json_str(n))).unwrap_or_default();
                // The parts of the message an agent would otherwise have to parse: what was given, what was
                // expected and the names the engine suggests.
                let parts = message_parts(&e.message);
                let value = parts.actual.map(|v| format!(",\"actual\":{}", json_str(&v))).unwrap_or_default();
                let expected = parts.expected.map(|v| format!(",\"expected\":{}", json_str(&v))).unwrap_or_default();
                let suggestions = if parts.suggestions.is_empty() {
                    String::new()
                } else {
                    format!(",\"suggestions\":[{}]", parts.suggestions.iter().map(|s| json_str(s)).collect::<Vec<_>>().join(","))
                };
                format!(
                    "{{\"file\":{},\"line\":{line},\"message\":{},\"code\":\"{}\"{hint}{node}{value}{expected}{suggestions}}}",
                    json_str(&e.file),
                    json_str(&e.message),
                    e.code
                )
            })
            .collect();
        let notes: Vec<String> = self.notes.iter().map(|n| json_str(n)).collect();
        let types = match &self.types {
            None => "null".to_string(),
            Some(t) => format!(
                "{{\"requested\":{},\"ran\":{},\"tool\":\"luau-lsp\",\"version\":{},\"files\":{}}}",
                t.requested,
                t.ran,
                t.version.as_ref().map(|v| json_str(v)).unwrap_or_else(|| "null".into()),
                t.files
            ),
        };
        format!(
            "{{\"ok\":{},\"errors\":[{}],\"profile\":\"{}\",\"ended\":\"{}\",\"requested_frames\":{},\"frames\":{},\"objects\":{},\"files\":{},\"types\":{},\"notes\":[{}],\"seed\":{}}}",
            self.ok(),
            errors.join(","),
            self.phase.as_str(),
            self.ended.as_str(),
            self.requested_frames,
            self.frames,
            self.objects,
            self.files,
            types,
            notes.join(","),
            self.seed
        )
    }
}

/// What the text of an error says in a form a program can use.
#[derive(Debug, Default, PartialEq)]
pub struct MessageParts {
    /// The offending value: what follows `got ` (`expected a number, got string` gives `string`).
    pub actual: Option<String>,
    /// What was wanted: the text between `expected ` and `, got`.
    pub expected: Option<String>,
    /// Every `did you mean 'x'?` name, in order.
    pub suggestions: Vec<String>,
}

/// Splits the conventional phrases of Spark's error messages (`expected X, got Y`, `did you mean 'z'?`) into fields.
pub fn message_parts(message: &str) -> MessageParts {
    let mut parts = MessageParts::default();
    let mut rest = message;
    while let Some(at) = rest.find("did you mean '") {
        let tail = &rest[at + "did you mean '".len()..];
        match tail.find('\'') {
            Some(end) => {
                parts.suggestions.push(tail[..end].to_string());
                rest = &tail[end..];
            }
            None => break,
        }
    }
    // luau-lsp wraps long types, then lists nested causes which may have their own "but got".
    // Expose the outer mismatch in JSON and retain the whole explanation in the message.
    let outer = message.split_once("\ncaused by:").map_or(message, |(head, _)| head);
    if let Some(detail) = outer.strip_prefix("Expected this to be")
        && let Some((wanted, got)) = detail.split_once("\nbut got\n").or_else(|| detail.split_once(", but got "))
    {
        let wanted = wanted.trim().trim_start_matches("exactly").trim();
        let got = got.trim_start().lines().next().unwrap_or("").trim();
        if !wanted.is_empty() && !got.is_empty() {
            parts.expected = Some(wanted.to_string());
            parts.actual = Some(got.to_string());
            return parts;
        }
    }
    if let Some(at) = message.rfind(", got ").map(|i| i + ", got ".len()).or_else(|| message.rfind(" got ").map(|i| i + " got ".len())) {
        let value: String = message[at..].lines().next().unwrap_or("").trim_end_matches(['.', ')']).trim().to_string();
        if !value.is_empty() {
            parts.actual = Some(value);
        }
        if let Some(e) = message.find("expected ") {
            let wanted = message[e + "expected ".len()..].split(", got ").next().unwrap_or("").trim();
            if !wanted.is_empty() && e < at {
                parts.expected = Some(wanted.to_string());
            }
        }
    }
    parts
}

pub fn run(args: &[String]) -> i32 {
    let mut game: Option<PathBuf> = None;
    let mut frames = 60u32;
    let mut seed = 0u64;
    let json = args.iter().any(|a| a == "--json");
    let usage = |msg: String| -> i32 {
        if json {
            crate::util::print_json(&crate::util::json_error("check", &msg));
        }
        eprintln!("spark check: {msg}\n{USAGE}");
        crate::util::EXIT_USAGE
    };
    let mut types = false;
    let mut replay_file: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => {}
            "--types" => types = true,
            "--frames" => match it.next().and_then(|n| n.parse().ok()) {
                Some(n) => frames = n,
                None => return usage("--frames needs a number, e.g. --frames 120".into()),
            },
            "--seed" => match it.next().and_then(|n| n.parse().ok()) {
                Some(n) => seed = n,
                None => return usage("--seed needs a whole number, e.g. --seed 42".into()),
            },
            "--replay" => match it.next() {
                Some(p) => replay_file = Some(PathBuf::from(p)),
                None => return usage("--replay needs a file, e.g. --replay replay.json".into()),
            },
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            _ if game.is_none() && !a.starts_with("--") => game = Some(PathBuf::from(a)),
            _ => return usage(format!("unexpected argument '{a}'")),
        }
    }
    if let Some(path) = &replay_file {
        if let Some(flag) = ["--frames", "--seed"].into_iter().find(|f| args.iter().any(|a| a == f)) {
            return usage(format!("--replay owns {flag}: the replay file records it"));
        }
        let replay = match crate::replay::read(path) {
            Ok(r) => r,
            Err(e) => return usage(format!("--replay {}: {} ({})", path.display(), e.message, e.code)),
        };
        match crate::replay::check_plan(&replay) {
            Ok((recorded_frames, recorded_seed)) => {
                frames = recorded_frames;
                seed = recorded_seed;
            }
            Err(e) => return usage(e.message),
        }
    }
    let game = game.unwrap_or_else(|| PathBuf::from("."));
    let mut report = check_seeded(&game, frames, seed);
    if replay_file.is_some() {
        report.notes.push(
            "replay: ran the frames and seed of the replay file; spark check runs the script in-process, so use spark replay verify for the byte-exact state and image comparison"
                .into(),
        );
    }
    if types {
        check_types(&game, &mut report);
    }
    if json {
        println!("{}", report.to_json());
    } else {
        for e in &report.errors {
            match e.line {
                Some(l) => eprintln!("{}:{l}: {}", e.file, e.message),
                None => eprintln!("{}: {}", e.file, e.message),
            }
        }
        for n in &report.notes {
            eprintln!("spark check: note: {n}");
        }
        if let Some(t) = &report.types {
            if t.ran {
                let version = t.version.as_deref().unwrap_or("unknown version");
                eprintln!("spark check: types checked by luau-lsp {version} ({} files)", t.files);
            } else {
                eprintln!("spark check: types were not checked (luau-lsp did not run)");
            }
        }
        let profile = report.phase.as_str();
        let ended = report.ended.as_str();
        if report.ok() {
            println!(
                "spark check: ok ({} files, {}/{} frames, {} objects, profile {profile}, ended {ended})",
                report.files, report.frames, report.requested_frames, report.objects
            );
        } else {
            eprintln!(
                "spark check: {} error(s) after {}/{} frames (profile {profile}, ended {ended})",
                report.errors.len(),
                report.frames,
                report.requested_frames
            );
        }
    }
    if report.ok() { 0 } else { 1 }
}

/// [`check`] with an explicit `math.random` seed.
pub fn check_seeded(path: &Path, frames: u32, seed: u64) -> Report {
    check_recording(path, frames, seed, None, None)
}

/// Keep digests of the source actually passed to Luau, not a second read after the check.
/// Only exporters need this guard; a normal check pays no hashing or retention cost.
#[derive(Default)]
pub(crate) struct CheckedScripts(std::collections::BTreeMap<PathBuf, Option<[u8; 32]>>);

fn script_digest(source: &[u8]) -> [u8; 32] {
    let mut hash = engine::sha256::Sha256::new();
    hash.update(source);
    hash.finalize()
}

impl CheckedScripts {
    fn changed(rel: &Path) -> String {
        format!("SPK-1607: '{}' changed during build. Save the project and run `spark build` again. Nothing was published.", rel.display())
    }

    /// Catch edits, renames, additions and removals, including on the web compile's longer path.
    /// An unreadable script can only get this far under an explicit `--allow-broken` override.
    pub(crate) fn verify_project(&self, dir: &Path) -> Result<(), String> {
        let mut current = Vec::new();
        luau_files(dir, dir, &mut current);
        for rel in &current {
            let Some(pin) = self.0.get(rel) else { return Err(Self::changed(rel)) };
            if engine::vfs::read_string(&dir.join(rel)).ok().map(|s| script_digest(s.as_bytes())) != *pin {
                return Err(Self::changed(rel));
            }
        }
        if current.len() < self.0.len() {
            current.sort_unstable();
            if let Some(rel) = self.0.keys().find(|p| current.binary_search(p).is_err()) {
                return Err(Self::changed(rel));
            }
        }
        Ok(())
    }

    fn expected(&self, rel: &Path) -> Result<Option<[u8; 32]>, String> {
        if let Some(pin) = self.0.get(rel) {
            return Ok(*pin);
        }
        // A newly added module might disappear again by the time we re-check the live project.
        // A declaration file, hidden path or excluded dependency tree was never executable input.
        let mut path = rel.iter();
        if path.next_back().is_some_and(|name| script_name(&name.to_string_lossy())) && path.all(|name| script_dir(&name.to_string_lossy()))
        {
            return Err(Self::changed(rel));
        }
        Ok(None)
    }

    /// The file on disk could have changed back since packaging. Compare what actually goes
    /// into the archive as well. `read_string` strips a single UTF-8 BOM, but the pack keeps it.
    pub(crate) fn verify_bytes(&self, rel: &Path, bytes: &[u8]) -> Result<(), String> {
        if let Some(pin) = self.expected(rel)?
            && script_digest(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)) != pin
        {
            return Err(Self::changed(rel));
        }
        Ok(())
    }

    pub(crate) fn verify_copy(&self, rel: &Path, destination: &Path) -> Result<(), String> {
        if self.expected(rel)?.is_some() {
            self.verify_bytes(rel, &engine::vfs::read(destination).map_err(|_| Self::changed(rel))?)?;
        }
        Ok(())
    }
}

pub(crate) fn check_export(dir: &Path, frames: u32) -> (Report, CheckedScripts) {
    let mut scripts = CheckedScripts::default();
    let report = check_recording(dir, frames, 0, Some(&mut scripts), None);
    (report, scripts)
}

/// Run the same GPU-free validation and startup as an export, retaining the exact simulated world
/// rather than executing the game a second time after validation.
pub(crate) fn checked_world(dir: &Path, frames: u32) -> Result<(World, CheckedScripts), String> {
    let mut scripts = CheckedScripts::default();
    let mut world = None;
    let report = check_recording(dir, frames, 0, Some(&mut scripts), Some(&mut world));
    if let Some(error) = report.errors.first() {
        return Err(format!("{}: {}: {}", error.code, error.file, error.message));
    }
    if report.frames != frames {
        return Err(format!("the game stopped after {} of {frames} requested frames", report.frames));
    }
    world.map(|world| (world, scripts)).ok_or_else(|| "game startup did not complete".into())
}

// A bare entry point has an empty parent. Neither canonicalize nor the analyzer's
// working directory can use it: `check main.luau` must mean `check ./main.luau`.
fn entry_parent(main: &Path) -> &Path {
    main.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

fn check_recording(
    path: &Path,
    frames: u32,
    seed: u64,
    mut scripts: Option<&mut CheckedScripts>,
    retain: Option<&mut Option<World>>,
) -> Report {
    let mut report = Report { requested_frames: frames, seed, ..Report::default() };
    let main = if path.is_dir() { path.join("main.luau") } else { path.to_path_buf() };
    let Ok(dir) = entry_parent(&main).canonicalize() else {
        report.errors.push(problem(&main.display().to_string(), None, "game folder not found"));
        return report;
    };
    if !main.is_file() {
        let msg = format!(
            "no main.luau in '{}' (create a game with: spark new {})",
            crate::util::plain_path(&dir),
            crate::util::shell_path(path)
        );
        report.errors.push(problem("main.luau", None, &msg));
        return report;
    }
    let package_access = match spark_project::packages::read_access(&dir) {
        Ok(access) => access,
        Err(e) => {
            package_error(&mut report, "game.toml".into(), e);
            return report;
        }
    };
    let main = dir.join(main.file_name().unwrap_or_default());
    let mut asset_memory_limit = None;
    let mut http_hosts = Vec::new();
    let manifest = Manifest::load(&dir);
    let manifest_loaded = manifest.is_ok();
    match manifest {
        Err(e) => report.errors.push(manifest_problem(&e)),
        Ok(m) => {
            asset_memory_limit = m.asset_memory_limit_bytes();
            http_hosts.clone_from(&m.http_hosts);
            // Agents read the report, not the runner's stderr: surface API-compatibility hints here.
            if let Some(w) = m.version_warning(engine::VERSION) {
                report.notes.push(format!("game.toml: {w}"));
            } else if m.spark.is_none() && dir.join("game.toml").is_file() {
                report.notes.push(format!(
                    "SPK-1107: game.toml has no `spark = \"{}\"`: add it so a different engine version can warn about API changes",
                    spark_project::template::engine_minor()
                ));
            }
        }
    }

    // 1. Syntax of every module, required or not.
    let mut files = Vec::new();
    luau_files(&dir, &dir, &mut files);
    report.files = files.len();
    let lua = mlua::Lua::new();
    let mut sources: Vec<(String, String)> = Vec::new();
    for rel in &files {
        let name = rel.to_string_lossy().replace('\\', "/");
        let source = engine::vfs::read_string(&dir.join(rel));
        if let Some(inputs) = scripts.as_deref_mut() {
            inputs.0.insert(rel.clone(), source.as_ref().ok().map(|s| script_digest(s.as_bytes())));
        }
        let source = match source {
            Ok(s) => s,
            Err(e) => {
                report.errors.push(problem(&name, None, &format!("cannot read: {e}")));
                continue;
            }
        };
        sources.push((name.clone(), source.clone()));
        if let Err(e) = lua.load(source.as_str()).set_name(format!("@{name}")).into_function() {
            let mut p = parse_error(&e.to_string(), &name);
            p.code = "SPK-1100";
            report.errors.push(p);
        }
    }
    // Extensions of the editor are not code of the game, but a mistake in one is found here too.
    let mut extensions = Vec::new();
    crate::util::walk_files(&dir, &script_dir, &|_, name| name.ends_with(spark_project::EDITOR_SCRIPT), &mut extensions);
    for path in extensions {
        let name = path.strip_prefix(&dir).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let compiled = engine::vfs::read_string(&path)
            .map_err(|e| format!("cannot read: {e}"))
            .and_then(|source| lua.load(source).set_name(format!("@{name}")).into_function().map_err(|e| e.to_string()));
        if let Err(e) = compiled {
            let mut p = parse_error(&e, &name);
            p.code = "SPK-1100";
            report.errors.push(p);
        }
    }
    // 1a. Names of the API in every script, whether the run reaches them or not.
    report.errors.extend(crate::names_check::check(&spark_api::api(), &sources));
    report.notes.extend(crate::names_check::notes(&sources));
    // 1b. Assets, whether a script loads them in the first N frames or not: WGSL shaders compile and validate,
    // images and glTF models decode. (The GPU itself is not used, so pipeline-level failures still need a render.)
    check_assets(&dir, &mut report);
    check_references(&dir, &mut report);
    check_scenes(&dir, &mut report);
    lint_notes(&dir, &mut report);
    // A game.toml that does not load has already been reported: the packages it declares cannot be read either.
    if manifest_loaded {
        check_packages(&package_access, &mut report);
    }
    if !report.ok() {
        // Running would only repeat the static errors.
        return report;
    }

    // 2. Run headless.
    let error_log = dir.join("error.log");
    let had_error_log = error_log.exists();
    let mut game = ScriptGame::new(main.clone())
        .hot_reload(false)
        .asset_memory_limit(asset_memory_limit)
        .offline_services(http_hosts)
        .seed(Some(seed));
    let mut world = World::new();
    engine::physics::install(&mut world);
    engine::audio::install(&mut world);
    game.start(&mut world);
    report.phase = Phase::Startup;
    if frames == 0 {
        report.notes.push("requested 0 frames: only start() ran; update, fixed_update and render were not exercised".into());
    }
    while report.frames < frames && game.error().is_none() && !world.quit_requested() {
        run_frame(&mut game, &mut world, 1.0 / 60.0);
        report.frames += 1;
        report.phase = Phase::Frames;
    }
    report.objects = world.scene.len();
    for key in world.locale.missing() {
        report.notes.push(format!("missing translation: {key}"));
    }
    if let Some(e) = game.error() {
        let main_name = main.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        report.errors.push(parse_error(e, &main_name));
    }
    for f in world.script_failures() {
        report.errors.push(object_failure(f));
    }
    if !had_error_log {
        let _ = std::fs::remove_file(&error_log);
    }
    if report.ok()
        && let Err(e) = package_access.verify()
    {
        package_error(&mut report, "game.toml".into(), e);
    }
    // Why the run stopped. `Limit` is the only answer that means every requested frame was exercised.
    report.ended = if game.error().is_some() || !report.errors.is_empty() {
        Ended::Error
    } else if world.quit_requested() {
        Ended::Quit
    } else if frames > 0 && report.frames >= frames {
        Ended::Limit
    } else {
        Ended::Startup
    };
    if report.ended == Ended::Quit {
        report.notes.push(format!(
            "the game called quit() after {}/{} frames: update and render were not exercised past that point",
            report.frames, frames
        ));
    }
    if let Some(slot) = retain {
        *slot = Some(world);
    }
    report
}

/// An object script failure as a report error: the script path, the code, the object's node id and the message.
pub fn object_failure(f: &engine::ScriptFailure) -> Problem {
    let text = f.message.strip_prefix(&format!("[{}] ", f.code)).unwrap_or(&f.message);
    let file = text.strip_prefix("script ").and_then(|r| r.split_once(": error in ")).map(|(p, _)| p).unwrap_or("main.luau");
    let file = file.replace('\\', "/");
    let at = parse_error(text, &file);
    Problem {
        line: if at.file == file { at.line } else { None },
        file,
        code: engine::script::classify(text),
        message: text.to_string(),
        node: f.node_id.as_ref().map(|n| n.to_string()),
    }
}

/// Files below `dir` with one of `exts` (lowercase, no dot), relative to `root`, sorted, without hidden / build folders.
fn files_with_ext(root: &Path, dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let mut found = Vec::new();
    crate::util::walk_files(
        dir,
        &|name| !name.starts_with('.') && !SKIP_DIRS.contains(&name),
        &|path, name| {
            !name.starts_with('.') && path.extension().is_some_and(|e| exts.contains(&e.to_string_lossy().to_lowercase().as_str()))
        },
        &mut found,
    );
    out.extend(found.into_iter().map(|p| p.strip_prefix(root).map(Path::to_path_buf).unwrap_or(p)));
}

/// A string in a script, scene, prefab or manifest that names an asset which does not exist (`SPK-1103`), with the file
/// the registry or the file names say was meant. Files the game writes itself (`scene.save(...)`) are not references.
fn check_references(dir: &Path, report: &mut Report) {
    let Ok(analysis) = crate::assets_cmd::analyze(dir) else { return };
    // Scenes and prefabs have their own checks (`check_scenes`), which already name the missing file.
    for r in analysis.broken().filter(|r| !r.from.ends_with(".scene") && !r.from.ends_with(".prefab")) {
        let hint = r.suggestion.as_ref().map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default();
        report.errors.push(Problem {
            file: r.from.clone(),
            line: Some(r.line),
            code: "SPK-1103",
            message: format!("asset '{}' does not exist{hint}", r.text),
            node: None,
        });
    }
}

/// Static checks of the game's assets: every `.wgsl` and `.graph.toml` compiles and validates (the same check `Shader.load` runs),
/// every game texture decodes, every `.gltf` / `.glb` parses, and so does what Blender exports from every `.blend` the
/// game uses.
fn check_assets(dir: &Path, report: &mut Report) {
    let mut files = Vec::new();
    let mut extensions = engine::ImageData::SOURCE_EXTENSIONS.to_vec();
    extensions.extend(["wgsl", "gltf", "glb", "fbx"]);
    files_with_ext(dir, dir, &extensions, &mut files);
    let mut graphs = Vec::new();
    files_with_ext(dir, dir, &["toml"], &mut graphs);
    files.extend(graphs.into_iter().filter(|f| engine::shader_graph::is_graph_file(f)));
    files.extend(crate::blends::used_in(dir));
    for rel in files {
        let name = rel.to_string_lossy().replace('\\', "/");
        let full = dir.join(&rel);
        let ext = rel.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let result = match ext.as_str() {
            "wgsl" | "toml" => {
                let mut assets = engine::Assets::new();
                assets.root = dir.to_path_buf();
                assets.read_shader(&full).and_then(|(code, _)| {
                    // A file without an entry function is a piece for `#include`: the shaders that use it are checked with it.
                    if !engine::Assets::is_shader_entry(&code) {
                        return Ok(());
                    }
                    engine::shader::ShaderData::compile(&name, &code).map(|_| ())
                })
            }
            ext if engine::ImageData::SOURCE_EXTENSIONS.contains(&ext) => engine::ImageData::load(&full).map(|_| ()),
            _ => engine::model::ModelData::load(&full, &mut engine::Assets::new()).map(|_| ()),
        };
        if let Err(e) = result {
            report.errors.push(problem(&name, None, e.strip_prefix(&format!("{name}: ")).unwrap_or(&e)));
        }
    }
}

/// Packages (ADR 0007): every declared one is vendored and its files match `spark.lock` (`SPK-1300`).
fn check_packages(access: &spark_project::packages::ReadAccess<'_>, report: &mut Report) {
    use spark_project::packages::Health;
    let installed = match access.installed() {
        Ok(installed) => installed,
        Err(e) => {
            package_error(report, "game.toml".into(), e);
            return;
        }
    };
    for (name, state) in installed.states {
        if let Some(message) = crate::packages::installed_problem(&name, &state) {
            package_error(report, format!("packages/{name}"), message);
        } else if state == Health::Unused {
            report.notes.push(format!("packages/{name} is not declared in game.toml (`spark install` removes it)"));
        }
    }
}

fn package_error(report: &mut Report, file: String, message: String) {
    report.errors.push(Problem { file, line: None, code: "SPK-1300", message, node: None });
}

/// Every `.scene` / `.prefab` of the game, loaded or not: it parses, its prefabs, models and scripts exist and it can be
/// instantiated. Paths are relative to the game folder, like in the game.
fn check_scenes(dir: &Path, report: &mut Report) {
    let mut files = Vec::new();
    files_with_ext(dir, dir, &["scene", "prefab"], &mut files);
    for rel in files {
        let name = rel.to_string_lossy().replace('\\', "/");
        if let Err(e) = check_scene(dir, &rel, &name, report) {
            let file = e.file.unwrap_or_else(|| name.clone());
            let p = Problem { file, line: e.line, code: "SPK-1200", message: e.message, node: e.node };
            // The same broken prefab is found from every file that uses it: say it once per chain.
            if !report.errors.iter().any(|o| o.file == p.file && o.line == p.line && o.message == p.message) {
                report.errors.push(p);
            }
        }
    }
}

/// Warnings of `spark lint`, as notes. The missing `spark =` line is already a note above, so it is skipped here.
fn lint_notes(dir: &Path, report: &mut Report) {
    for finding in crate::lint::check(dir).findings {
        if finding.code == crate::lint::MANIFEST_SPARK {
            continue;
        }
        let at = match finding.line {
            Some(line) => format!("{}:{line}", finding.file),
            None => finding.file,
        };
        report.notes.push(format!("lint: {at}: {} {} (fix: {})", finding.code, finding.message, finding.fix));
    }
}

/// What is wrong with a scene or prefab file: the file to open (`None` = the one that was checked), the line in it,
/// the message (with the chain of prefab instances that leads to the problem) and the instance node.
struct SceneProblem {
    file: Option<String>,
    line: Option<u32>,
    message: String,
    node: Option<String>,
}

impl SceneProblem {
    fn new(line: Option<u32>, message: String) -> Self {
        Self { file: None, line, message, node: None }
    }
}

/// A broken (nested) prefab as a problem: the file that holds the instance node or the override, with the line of it.
fn prefab_problem(dir: &Path, name: &str, e: &spark_scene::PrefabError) -> SceneProblem {
    let file = e.file.clone().unwrap_or_else(|| name.to_string());
    let line = e.line.or_else(|| {
        let text = engine::vfs::read_string(&dir.join(&file)).ok()?;
        spark_scene::locate_node(&text, e.node.as_ref()?.as_str(), e.key.as_deref())
    });
    SceneProblem { file: Some(file), line: line.map(|l| l as u32), message: e.to_string(), node: e.node.as_ref().map(|n| n.to_string()) }
}

fn check_scene(dir: &Path, rel: &Path, name: &str, report: &mut Report) -> Result<(), SceneProblem> {
    use spark_scene::{FileKind, FsLoader, expand_named, load_scene, parse};
    let text = engine::vfs::read_string(&dir.join(rel)).map_err(|e| SceneProblem::new(None, format!("cannot read: {e}")))?;
    let loaded = parse(&text).map_err(|e| SceneProblem::new(e.line.map(|l| l as u32), e.to_string()))?;
    if loaded.version != spark_scene::FORMAT_VERSION {
        report.notes.push(format!("{name} is in format version {} (spark migrate updates it)", loaded.version));
    }
    let mut world = World::new();
    world.assets.root = dir.to_path_buf();
    world.assets.confine = true;
    let mut loader = FsLoader::new(dir, true);
    // Nested prefabs: cycles, missing files, overrides of nodes that are not there, with the chain of instances.
    let expanded = expand_named(&loaded.file, name, &mut loader, &|_| false).map_err(|e| prefab_problem(dir, name, &e))?;
    let warnings = match loaded.file.kind {
        FileKind::Scene => {
            load_scene(&mut world, &loaded.file, &mut loader, true).map_err(|e| SceneProblem::new(None, e.to_string()))?.warnings
        }
        FileKind::Prefab => engine::doc::instantiate(&expanded, &mut world).map_err(|e| SceneProblem::new(None, e.to_string()))?.warnings,
    };
    report.notes.extend(warnings.into_iter().map(|w| format!("{name}: {w}")));
    let scripts: Vec<(String, String)> =
        world.scene.iter().filter_map(|(_, o)| o.script().map(|s| (o.name.clone(), s.path.clone()))).collect();
    for (object, script) in scripts {
        let found = engine::vfs::jail(dir, &script).is_ok_and(|p| p.is_file());
        if !found {
            return Err(SceneProblem::new(None, format!("object '{object}': its script '{script}' does not exist in the game folder")));
        }
    }
    Ok(())
}
/// `--types`: type-checks the game with luau-lsp against `docs/spark.d.luau` (wrong API names, arguments and
/// field types that only fail at runtime otherwise). Asked for explicitly, so a check that could not run is an error.
pub(crate) fn check_types(path: &Path, report: &mut Report) {
    report.types = Some(Types { requested: true, version: analyzer_version(), ..Types::default() });
    let dir = if path.is_dir() { path } else { entry_parent(path) };
    match crate::api_cmd::game_declarations(dir) {
        Ok(None) => {}
        Ok(Some(note)) => report.notes.push(format!("--types uses the game's local definitions. {note}")),
        Err(e) => {
            report.errors.push(problem("docs/spark.d.luau", None, &format!("--types: {e}")));
            return;
        }
    }
    let mut files = Vec::new();
    luau_files(dir, dir, &mut files);
    let files: Vec<String> = files.iter().map(|f| f.to_string_lossy().replace('\\', "/")).collect();
    // `standard` is Spark's platform: no Roblox DataModel globals and no missing-definitions warning.
    let output = std::process::Command::new("luau-lsp")
        .current_dir(dir)
        .args(["analyze", "--platform=standard", "--definitions=@spark=docs/spark.d.luau", "--formatter=gnu"])
        .args(&files)
        .output();
    let output = match output {
        Ok(o) => o,
        Err(e) => {
            let get = "https://github.com/JohnnyMorganz/luau-lsp/releases";
            report.errors.push(problem(
                "luau-lsp",
                None,
                &format!("--types needs luau-lsp ({get}) on PATH; nothing was type-checked: {e}"),
            ));
            return;
        }
    };
    if let Some(t) = report.types.as_mut() {
        t.ran = true;
        t.files = files.len();
    }
    let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let mut found = parse_lsp_output(&text);
    found.append(&mut extension_types(dir));
    if found.is_empty() && !output.status.success() {
        let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(3).collect();
        let message = format!("luau-lsp failed ({}) without a diagnostic: {}", output.status, tail.join(" | "));
        report.errors.push(problem("luau-lsp", None, &message));
    }
    report.errors.append(&mut found);
}

/// The same for the extensions of the editor, which have other names than the game.
fn extension_types(dir: &Path) -> Vec<Problem> {
    let mut files = Vec::new();
    crate::util::walk_files(dir, &script_dir, &|_, name| name.ends_with(spark_project::EDITOR_SCRIPT), &mut files);
    if files.is_empty() || !dir.join("docs/editor.d.luau").is_file() {
        return Vec::new();
    }
    let files = files.iter().map(|f| f.strip_prefix(dir).unwrap_or(f).to_string_lossy().replace('\\', "/"));
    let output = std::process::Command::new("luau-lsp")
        .current_dir(dir)
        .args(["analyze", "--platform=standard", "--definitions=@spark=docs/spark.d.luau"])
        .args(["--definitions=@editor=docs/editor.d.luau", "--formatter=gnu"])
        .args(files)
        .output();
    let Ok(o) = output else { return Vec::new() };
    parse_lsp_output(&format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// The analyzer's own version, so a report says which tool produced it.
fn analyzer_version() -> Option<String> {
    let out = std::process::Command::new("luau-lsp").arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.strip_prefix("luau-lsp ").unwrap_or(line).to_string())
}

/// A folder or file stem may contain `.luau`. Only the suffix followed by an analyzer
/// location ends the path; a later mention of another file belongs to the message.
fn lsp_location(line: &str) -> Option<(&str, u32, &str)> {
    line.match_indices(".luau").find_map(|(at, ext)| {
        let (file, tail) = line.split_at(at + ext.len());
        let tail = tail.strip_prefix([':', '('])?;
        let end = tail.find(|c| !matches!(c, '0'..='9' | '.' | ',' | ':' | ')' | '-'))?;
        let (range, diagnostic) = tail.split_at(end);
        let number = range.strip_suffix(':')?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        Some((file, number, diagnostic.trim_start()))
    })
}

/// Errors from `luau-lsp analyze` output: `file.luau:12.5-12.9: TypeError: message` (gnu), `file.luau:12:5: error: message`
/// or `file.luau(12,5): TypeError: message`.
/// Warnings and hints are ignored.
pub fn parse_lsp_output(text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        let Some((file, number, diagnostic)) = lsp_location(raw.trim()) else { continue };
        let Some((kind, message)) = diagnostic.split_once(':') else { continue };
        if !kind.trim().to_ascii_lowercase().ends_with("error") {
            continue;
        }
        let file = file.replace('\\', "/");
        let mut message = message.trim().to_string();
        // A table mismatch often starts with just "Expected this to be". Its types and the missing
        // field names are on continuation lines; a following diagnostic (including warnings) is not.
        while let Some(detail) = lines.next_if(|next| {
            let s = next.trim();
            !s.is_empty()
                && lsp_location(s).is_none()
                && (next.starts_with([' ', '\t'])
                    || matches!(s, "but got" | "caused by:")
                    || s.starts_with("Expected this to be")
                    || s.starts_with("Table type "))
        }) {
            message.push('\n');
            message.push_str(detail.trim_end());
        }
        out.push(Problem { file, line: Some(number), code: "SPK-1101", message, node: None });
    }
    out
}

/// A `game.toml` that does not load: SPK-1104 at the line the parser names, without the absolute path in front.
pub(crate) fn manifest_problem(message: &str) -> Problem {
    let message = message.trim();
    let message = message.split_once("game.toml: ").map_or(message, |(_, rest)| rest);
    let line = message.strip_prefix("line ").and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
    Problem { file: "game.toml".into(), line, code: "SPK-1104", message: message.into(), node: None }
}

fn problem(file: &str, line: Option<u32>, message: &str) -> Problem {
    Problem { file: file.into(), line, code: engine::script::classify(message), message: message.trim().into(), node: None }
}

/// Splits `src/a.luau:12: message` (anywhere in a Luau error / traceback) into file, line, message.
/// The first `<file>.luau:<line>:` location wins; without one the error is attributed to `fallback`.
pub fn parse_error(text: &str, fallback: &str) -> Problem {
    let text = text.trim();
    let mut search = 0;
    while let Some(pos) = text[search..].find(".luau") {
        let at = search + pos;
        // `file.luau:12:` or `[string "file.luau"]:12:`
        let after = text[at + 5..].trim_start_matches(['"', '\'', ']']);
        let Some(after) = after.strip_prefix(':') else {
            search = at + 5;
            continue;
        };
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let start = text[..at]
                .char_indices()
                .rev()
                .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | '[' | '@' | '<'))
                .map(|(i, c)| i + c.len_utf8())
                .unwrap_or(0);
            let file = text[start..at + 5].replace('\\', "/");
            let line = digits.parse().ok();
            let rest = after[digits.len()..].trim_start_matches(':').trim();
            // Keep any context in front of the location ("in start(): ...") and the rest (stack trace, hint).
            let prefix = text[..start].trim().trim_end_matches(['[', '"', '\'', '(', '@', '<']).trim();
            let message = if prefix.is_empty() || prefix.ends_with("error:") { rest.to_string() } else { format!("{prefix} {rest}") };
            let message = message.trim().to_string();
            return Problem { file, line, code: engine::script::classify(&message), message, node: None };
        }
        search = at + 5;
    }
    problem(fallback, None, text)
}

fn script_dir(name: &str) -> bool {
    !name.starts_with('.') && !SKIP_DIRS.contains(&name)
}

fn script_name(name: &str) -> bool {
    !name.starts_with('.') && spark_project::is_game_script(name)
}

/// `.luau` files below `dir` (relative to `root`), sorted, without hidden / build folders.
fn luau_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let mut found = Vec::new();
    crate::util::walk_files(dir, &script_dir, &|_, name| script_name(name), &mut found);
    out.extend(found.into_iter().map(|p| p.strip_prefix(root).map(Path::to_path_buf).unwrap_or(p)));
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

//! `spark build --web path/to/game [--out DIR] [--json]`: a game for the browser (WebGPU).
//!
//! The output is a folder that any static file server or game site can serve: `index.html`, `bootstrap.js`, the engine
//! (`spark_web.js` + `spark_web_bg.wasm.gz`), `files.json` and `game/` with the game's files. A browser has no
//! filesystem, so the page fetches every game file into [`spark_core::vfs`]'s web overlay before it starts the engine;
//! `files.json` is the list the page walks.
//!
//! The engine is the one that came with this program, or is compiled from the Spark sources: see [`engine`].
//!
//! What works and what does not is documented in `docs/dev/adr/0016-experimental-web-target.md` and the "Web" section
//! of `docs/SPARK_API.md`.

mod engine;
pub mod serve;

use std::path::{Path, PathBuf};

use crate::dist::{ExportPackages, Stage, existing_target, file_name, mark_output, marked_output, prepare_output_root};
use crate::manifest::Manifest;
use crate::util;

const WEB_OWNER: &str = "spark.web-export/1\n";

fn check_web_target(game: &Path, out_root: &Path, name: &str) -> Result<(), String> {
    if game == out_root {
        return Err("the game folder cannot be its own export directory; choose --out dist".into());
    }
    let target = out_root.join(name);
    if existing_target(game, &target)?.is_some() && !marked_output(&target, WEB_OWNER) {
        return Err(format!(
            "'{}' has no valid Spark Web export marker. Older exports and unrelated folders are left alone; choose a new empty directory with --out",
            target.display()
        ));
    }
    Ok(())
}

/// The detail line of a failed `spark check`, one error per line, capped like `spark build` does it.
const DETAIL_MAX: usize = 10;

const INDEX_HTML: &str = include_str!("web/index.html");

/// Fetches the game into the VFS, brings back the player's files and starts the engine. The export is a folder of static
/// files, made without a JS toolchain.
const BOOTSTRAP_JS: &str = include_str!("web/bootstrap.js");

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", help());
        return util::EXIT_OK;
    }
    match build(args) {
        Ok(report) => {
            let out = util::plain_path(&report.out);
            println!("spark build --web: {out}");
            println!("  {} game files, the engine is {:.1} MB to download", report.files, report.engine_bytes as f64 / 1.0e6);
            println!("  try it: spark web \"{out}\"");
            util::EXIT_OK
        }
        Err(e) => {
            eprintln!("spark build --web: {e}");
            util::EXIT_FAILED
        }
    }
}

/// `spark build --web --json`: one object with the folder that really exists now.
pub fn run_json(args: &[String]) -> i32 {
    match build(args) {
        Ok(report) => {
            util::print_json(&serde_json::json!({
                "command": "build",
                "web": true,
                "ok": true,
                "exit_code": 0,
                "path": util::plain_path(&report.out),
                "files": report.files,
                "engine_bytes": report.engine_bytes,
            }));
            util::EXIT_OK
        }
        Err(e) => {
            let mut value = util::json_error("build", &e);
            if let Some(object) = value.as_object_mut() {
                object.insert("web".into(), serde_json::json!(true));
                object.insert("exit_code".into(), serde_json::json!(util::EXIT_FAILED));
            }
            util::print_json(&value);
            util::EXIT_FAILED
        }
    }
}

fn help() -> String {
    "usage: spark build --web path/to/game [--out DIR] [--skip-check] [--json]\n\
     \x20      spark build --web --engine-only --out DIR\n\
     \n\
     Makes a folder to put on a site: the game runs in a browser with WebGPU. The page has to come from a server\n\
     (https, or http on this computer): opening index.html from the disk does not work; `spark web` does it for you.\n\
     \n\
     --out DIR       parent folder of the export (default: dist/); the export itself is <Name>-web\n\
     --skip-check    export without running `spark check` first\n\
     --json          one machine-readable object instead of the human lines\n\
     --engine-only   compile the browser engine from the Spark sources into DIR, for a `web` folder next to `spark`\n\
     \n\
     A release of Spark brings the engine for browsers with it. A build from sources compiles it, and needs\n\
     Emscripten (SPARK_EMSDK or EMSDK) and wasm-bindgen 0.2.129 (SPARK_WASM_BINDGEN or PATH)."
        .into()
}

#[derive(Debug)]
struct Report {
    out: PathBuf,
    files: usize,
    /// What a player downloads before the game's own files.
    engine_bytes: u64,
}

fn build(args: &[String]) -> Result<Report, String> {
    let mut game: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut skip_check = false;
    let mut engine_only = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a folder")?)),
            "--skip-check" => skip_check = true,
            "--engine-only" => engine_only = true,
            "--json" | "--web" => {}
            _ if game.is_none() && !a.starts_with("--") => game = Some(PathBuf::from(a)),
            _ => return Err(format!("unexpected argument '{a}'\n\n{}", help())),
        }
    }
    if engine_only {
        let out = out.ok_or("--engine-only needs --out DIR")?;
        std::fs::create_dir_all(&out).map_err(|e| format!("cannot create '{}': {e}", out.display()))?;
        let engine_bytes = engine::compile(&out)?;
        return Ok(Report { out, files: 0, engine_bytes });
    }
    let game = game.unwrap_or_else(|| PathBuf::from("."));
    let dir = if game.is_file() { game.parent().map(Path::to_path_buf).unwrap_or_default() } else { game.clone() };
    let dir = if dir.as_os_str().is_empty() { PathBuf::from(".") } else { dir };
    let dir = dir.canonicalize().map_err(|e| format!("cannot open '{}': {e}", game.display()))?;
    if !dir.join("main.luau").is_file() {
        return Err(format!("'{}' has no main.luau", dir.display()));
    }
    let mut checked_scripts = None;
    if !skip_check {
        let (report, scripts) = crate::check::check_export(&dir, 0);
        checked_scripts = Some(scripts);
        let count = report.errors.len();
        if count > 0 {
            let plural = if count == 1 { "" } else { "s" };
            let mut detail = String::new();
            for error in report.errors.iter().take(DETAIL_MAX) {
                let line = error.line.map(|l| format!(":{l}")).unwrap_or_default();
                detail.push_str(&format!("\n  {}{line}: {}", error.file, error.message));
            }
            if count > DETAIL_MAX {
                detail.push_str(&format!("\n  ... and {} more", count - DETAIL_MAX));
            }
            return Err(format!(
                "the game fails `spark check` ({count} error{plural}):{detail}\n\
                 fix them, or pass --skip-check to export it anyway"
            ));
        }
        eprintln!("spark build --web: check: the game passed validation");
    }

    let packages = ExportPackages::read(&dir)?;
    let manifest = Manifest::load(&dir)?;
    let profile = spark_project::import_profile::ImportProfile::load(&dir)?;
    let title =
        manifest.title.clone().unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("game".into()));
    let name = format!("{}-web", file_name(&title));
    let out_root = out.unwrap_or_else(|| dir.join("dist"));
    let out_root = prepare_output_root(&out_root)?;
    check_web_target(&dir, &out_root, &name)?;

    let (files, links) = packages.files(&dir, &manifest, &out_root, "web")?;
    if let Some(settings) = &manifest.middleware {
        return Err(format!(
            "[middleware] in game.toml: {} does not run in the browser, so the game would be without its sound. Take the table out \
             for the web build and play its sounds with `sound`",
            settings.engine.code()
        ));
    }
    if !skip_check {
        let (mut assets, dependencies) = spark_project::assets::validate::validate_for_export(&dir)?;
        dependencies.check(&files, &mut assets);
        if !assets.ok() {
            let errors: Vec<_> = assets.errors().collect();
            let detail = crate::dist::summarize_assets(&errors, DETAIL_MAX);
            return Err(format!(
                "the game's assets are invalid ({} errors):\n{detail}\nfix the references and exclusions before exporting",
                errors.len()
            ));
        }
    }

    if let Some(scripts) = &checked_scripts {
        scripts.verify_project(&dir)?;
    }
    // Before the copying: a missing tool must not cost the user a minute.
    let source = engine::Source::find()?;
    let stage = Stage::new(&out_root)?;
    let folder = stage.dir.join(&name);
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot create '{}': {e}", folder.display()))?;

    // Stage the validated game *before* a potentially long compile, so a save during the
    // compile cannot silently replace the inspected script with a different one.
    let mut names = Vec::with_capacity(files.len());
    for rel in &files {
        let name = rel.to_string_lossy().replace('\\', "/");
        let dest = folder.join("game").join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create '{}': {e}", parent.display()))?;
        }
        crate::blends::copy(&dir.join(rel), &dest).map_err(|e| format!("cannot copy '{}': {e}", rel.display()))?;
        if let Some(scripts) = &checked_scripts {
            scripts.verify_copy(rel, &dest)?;
        }
        names.push(name);
    }
    for link in &links {
        eprintln!("spark build --web: warning: '{}' is a symbolic link; links are not followed", link.display());
    }
    let json = serde_json::to_string_pretty(&names).map_err(|e| format!("cannot write files.json: {e}"))?;
    std::fs::write(folder.join("files.json"), json).map_err(|e| format!("cannot write files.json: {e}"))?;

    crate::dist::verify_pinned_assets(&profile, &folder.join("game"), &files)?;
    packages.verify()?;

    let engine_bytes = source.write_to(&folder)?;

    // The page.
    std::fs::write(folder.join("index.html"), page(&title, manifest.icon.as_deref()))
        .map_err(|e| format!("cannot write index.html: {e}"))?;
    std::fs::write(folder.join("bootstrap.js"), BOOTSTRAP_JS).map_err(|e| format!("cannot write bootstrap.js: {e}"))?;
    std::fs::write(folder.join(crate::dist::NOTICE_FILE), crate::THIRD_PARTY_LICENSES)
        .map_err(|e| format!("cannot write {}: {e}", crate::dist::NOTICE_FILE))?;

    mark_output(&folder, WEB_OWNER)?;
    // Compilation may take several minutes. Do not rely on the preflight alone.
    check_web_target(&dir, &out_root, &name)?;
    packages.verify()?;
    if let Some(scripts) = &checked_scripts {
        scripts.verify_project(&dir)?;
    }
    stage.publish(&out_root, std::slice::from_ref(&name))?;
    Ok(Report { out: out_root.join(&name), files: names.len(), engine_bytes })
}

/// The page of a game: its title and the icon of its tab.
fn page(title: &str, icon: Option<&str>) -> String {
    let icon = icon.map(|i| format!("<link rel=\"icon\" href=\"game/{}\" />\n", escape_url(&i.replace('\\', "/")))).unwrap_or_default();
    INDEX_HTML.replace("{{ICON}}\n", &icon).replace("{{TITLE}}", &escape_html(title))
}

/// A path of the game as an address on the page: `#`, `?` and `%` in a file name are not marks of the address.
fn escape_url(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(b)),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Escapes the characters that cannot appear as-is in HTML text (`game.toml` `title` can be anything).
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

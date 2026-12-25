//! `spark path/to/game [flags]` - runs a Luau game (a folder means `folder/main.luau`).
//! Without a path: `main.luau` in the current folder, else next to the executable (shipped games:
//! put the exe, `main.luau` and the assets in one folder and double-click the exe).
//!
//! `spark editor [project-or-file]` - opens Spark Editor (welcome screen, or the game when it is a Spark project).
//! `spark new path/to/game` - a new game with the recommended folder layout (+ AGENTS.md and the API docs).
//! `spark docs path/to/game` - refresh the API docs inside a game after an engine update.
//! `spark update [version]` - report that self-update is disabled in the preview.
//! `spark check path/to/game [--frames N] [--json]` - find script errors headless, without a window or GPU.
//! `spark test path/to/game [NAME...] [--update] [--json]` - scenario tests in `tests/` (see `test.rs`).
//! `spark migrate [--check] [--json] <path>...` - bring `.scene` / `.prefab` files to the current format (see `migrate.rs`).
//! `spark world split <scene> [--cell N] [--out DIR]` - split a scene into streamed cells (see `world_cmd.rs`).
//! `spark map path/to/game [--frames N] [--json]` - the scene for an agent: objects grouped by role (see `map_cmd.rs`).
//! `spark logs path/to/game [--tail N] [--json]` - what the last run wrote (see `logs_cmd.rs`).
//! `spark schema [--json]` - the machine-readable contract an agent plans against (see `schema_cmd.rs`).
//! `spark state-diff a.json b.json [--json]` - what changed between two `spark inspect --json` reports (see `state_diff.rs`).
//! `spark replay record|verify` - record one headless run to a file and replay it byte-for-byte (see `replay.rs`).
//! `spark report path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--json]` - one headless run with
//! every number of it: per-system CPU, frame times, render and physics counters, the scene and the run identity (see `report.rs`).
//!
//! `spark build path/to/game` - a player build: ONE executable (this binary, no console window) with
//! every game file packed inside, plus a .zip. When such an executable starts it runs its packed game.
#![cfg_attr(all(feature = "gui", windows), windows_subsystem = "windows")]
#![deny(unsafe_code, unsafe_op_in_unsafe_fn)]

mod api_cmd;
mod archive;
mod assets_cmd;
mod bake_gi;
mod bake_light;
mod blends;
mod check;
mod debug_cmd;
mod dist;
mod doctor;
mod editor;
#[allow(unsafe_code)] // the only unsafe code of this crate: Win32 resource calls (see icon.rs)
mod icon;
mod import_cmd;
mod lint;
mod logs_cmd;
mod map_cmd;
mod mcp;
mod mcp_lock;
mod mcp_scene;
mod merge_cmd;
mod migrate;
mod names_check;
mod native_cmd;
mod new;
mod pack_cmd;
mod packages;
mod platform;
mod profile;
mod relay_cmd;
mod replay;
mod report;
mod schema_cmd;
mod scores_cmd;
mod sign;
mod state_diff;
mod test;
mod update;
mod util;
mod visual;
mod web;
mod world_cmd;

use spark_project::manifest;

use std::path::{Path, PathBuf};

use engine::script::{ScriptGame, default_save_path};
use engine::{App, HELP, ImageData};

use manifest::Manifest;

/// Third-party license notices (one copy, embedded by the `spark` crate). Printed by `spark licenses` and written next to every `spark build` output.
pub use engine::THIRD_PARTY_LICENSES;

const USAGE: &str = "Usage:
  spark path/to/game [flags]              run a game (folder with main.luau, or the .luau file)
  spark editor [project-or-file]          open a project, a file in it or the welcome screen
  spark editor --version [--json]         query the installed editor without opening a window
  spark new path/to/game [--template NAME] create a new game with the recommended layout
                                          3d (default): editable scene, 2d: square, app: Spark UI, empty: Luau callbacks
  spark new --list-templates              print the available names, one per line
  spark docs path/to/game                 write the API docs + AGENTS.md (for AI agents) into a game
  spark bake-gi path/to/game --out assets/name.sparkgi [--room 1..4] [--frames N] [--json]
  spark bake-light path/to/game --out assets/name.sparklight [--texels N] [--rays N] [--bounces N] [--frames N] [--json]
                           trace fixed GI volumes on the CPU after start() (default 0 frames); output relative to the game
  spark profile path/to/game [--frames N] [--json]   per-system CPU time of a headless run (default 60 frames)
  spark report path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--json]
                           one headless run, one JSON: per-system CPU, render counters, physics, resources, scene, identity
  spark map path/to/game [--frames N] [--summary] [--json]  scene map or summary (objects by role, widget and text counts)
  spark check path/to/game [--frames N]   find script errors without a window or GPU (default 60 frames)
                           [--seed N]     math.random seed of the run (default 0)
                           [--json]       machine-readable report: {ok, errors:[{file,line,message}], frames, seed, objects, files, notes}
                           [--replay FILE] run the frames and seed of a replay file (no scripted input in check)
                           [--types]      also type-check with luau-lsp + docs/spark.d.luau (when luau-lsp is installed)
  spark lint path/to/game [--json]        static warnings for AI traps (an action passed to a key function, a handle used
                           after destroy, SSGI without TAA, a decal without depth, a joint on a bodyless object, ...)
  spark test path/to/game [NAME...]       run scenario tests (tests/*.luau) headless; snapshots in tests/snapshots/
                          [--update]      accept changed snapshots   [--json]   [--max-time SECONDS]
  spark api search <words>|show <name>|list   look the Luau API up [--json]
  spark api compat <approved/spark.d.luau> [--json]   compare embedded declarations; exit 1 for breaking changes or review
  spark schema [--json]                   the machine-readable contract: components (type, unit, default), events, globals
  spark doctor [path/to/game]             check this machine (GPU, editor, luau-lsp) and the game's docs [--json]
  spark screenshot path/to/game           render a PNG headless [--frames N] [--size WxH] [--seed N] [--input FILE] [--out FILE] [--json]
                          [--replay FILE]  use the frames, viewport, seed and input of a recorded replay file
  spark inspect path/to/game              dump the scene (objects, positions, bounds, UI) after N frames
                          [--frames N]   0 = startup snapshot  [--seed N] [--input FILE] [--size WxH]
                          [--screenshot FILE]  also save the picture of the same frame  [--json]
                          [--replay FILE]  use the frames, viewport, seed and input of a recorded replay file
  spark diagnose path/to/game             explain why objects are invisible, still or broken (stable SPK- codes)
                          [--frames N] [--seed N] [--input FILE] [--size WxH] [--object NAME] [--json]
  spark scores file.json --board NAME[:low] ...   a small server for leaderboard.online [--listen ADDRESS] [--port N]
  spark relay                             a meeting server: brings players behind routers together, for net.host { server = } and
                          for editing together  [--port N] [--listen ADDRESS] [--password TEXT] [--rooms N] [--rate KB] [--no-relay]
  spark logs path/to/game                 what the last run wrote: error.log and other *.log files, newest first
                          [--tail N]      the last N lines (default 100)   [--json]
  spark bench path/to/game                frame times over many frames, p50 / p95 / p99 / max [--frames N] [--size WxH] [--json]
  spark golden path/to/game               compare a render with tests/golden.png
                          [--update] [--frames N] [--size WxH] [--tolerance T] [--max-bad F] [--golden FILE] [--json]
  spark diff a.png b.png                  compare two images [--tolerance T] [--out diff.png] [--json]
  spark diff a.scene b.scene              what changed between two scenes or prefabs, node by node [--json]
  spark merge BASE OURS THEIRS            merge two versions of a .scene or .prefab file [--out FILE] [--side ours|theirs] [--json]
                          --install [DIR]  let Git do that for a repository
  spark state-diff a.json b.json          what changed between two `spark inspect --json` reports
                          [--json]        added / removed / changed fields; exit 1 when they differ
  spark replay record path/to/game --out FILE   record a headless run: seed, input, viewport, frames + the hashes it made
                          [--frames N] [--seed N] [--size WxH] [--input FILE] [--screenshot FILE] [--fixed-dt S] [--json]
  spark replay verify FILE   replay it and compare the state and image hashes [--game DIR] [--json]
                          exit 0 = reproduced, 1 = different, 2 = not a replay file (a stable `code` says why)
  spark assets [path/to/game]             asset ids, SHA-256, who uses what, broken references [--update] [--check] [--json]
                          [--validate]    every defect with a stable code, its cause and the repair (exit 1 while one remains)
                          --export-plan   check and list inputs to a default build without running or writing anything
                          --rename OLD NEW [--dry-run] [--json]  move an asset and update references
  spark import [path/to/game]             offline texture and glTF preparation [--asset PATH] [--bc3 | --bc7] [--bc5 | --no-bc5] [--lod] [--force | --check] [--json]
  spark migrate <path>...                 bring .scene / .prefab files (or a folder of them) to the current format
                [--check]                 write nothing; exit 1 when a file needs migration   [--json]
  spark native new|build|trust|list       modules of the game in C, C++ or Rust (`spark native` for more)
  spark pack <folder> [--out FILE] [--json]  pack a mod (a folder with mod.toml) into one .sparkmod file
  spark world split <scene>               split a scene into streamed cells + world.toml around a streamed world
                [--cell METERS]           side of one cell (default 64)   [--out DIR] (default: <scene dir>/world)   [--json]
  spark serve <path> [--port N] [--public] [--input FILE] run the game as a dedicated server (no window or GPU)
  spark debug [path/to/game] [--port N]   script debugger for VS Code and others (Debug Adapter Protocol, docs/DEBUGGING.md)
                          stdin and stdout, or 127.0.0.1:N; more flags go to the game (--headless --frames 600)
  spark add <name>[@version]              add a package from the registry (game.toml registry = \"url\")
  spark add <name> --path DIR | --git URL add a package from a folder or git URL to packages/; require(\"@pkg/<name>\")
  spark remove <name>                     remove a package
  spark install [--locked | --recover]    vendor the packages of game.toml, or recover without refreshing any source
  spark packages [--json]                 list the packages and whether they match spark.lock
  spark search WORD [--json]              find packages in the registry (name or description)
  spark update [NAME]                     update every registry package, or one, to the newest compatible version
  spark publish-index-entry DIR           print the index.toml entry (name, version, sha256) of a package folder
  spark mcp                               Model Context Protocol server on stdio (for AI agents)
  spark licenses                          print the third-party license notices (also shipped as THIRD_PARTY_LICENSES.txt with every build)
  spark update --self [version]           self-update is disabled in this preview; install releases manually
  spark --version [--json]                engine version and release build revision
  spark build path/to/game [--out DIR]    make a player build: one executable with everything inside (+ .zip / .tar.gz)
                           [--loose]      exe + game files in a folder instead
                           [--no-zip]     [--json] (the artifacts that were made, and the validation report)
                           [--app]        macOS: also wrap it in a <Name>.app bundle
                           [--for OS]     windows, linux or macos (default: this one). Another system needs its Spark archive
                           [--sign ID]    sign it: certificate name, thumbprint or .pfx file (Windows), identity (macOS)
                           [--notarize PROFILE] macOS: have Apple check the signed .app
                           [--skip-check] package without validating
                           [--allow-broken] package even if validation fails (reported as a warning)
                           [--check-frames N] validate by running N frames of the game (default 0: start only)
  spark build --web path/to/game [--out DIR]   a game for the browser (WebGPU): a folder to put on a site
                           [--json]       one machine-readable object: the folder, file count, size of the engine
                           [--skip-check] export without running `spark check` first
  spark web path/to/game [--port N] [--no-open]  export the game for the browser and run it there, on this computer";

fn is_self_update(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--self" || manifest::parse_version(arg).is_some() && (arg.starts_with('v') || arg.contains('.')))
}

fn main() {
    engine::show_crash_report();
    // A player build: the game is packed inside this executable.
    if let Some(pack) = engine::vfs::Pack::embedded() {
        run_packed(pack);
        return;
    }
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let rest: Vec<String> = raw.iter().skip(1).cloned().collect();
    match raw.first().map(String::as_str) {
        Some("--help" | "-h" | "help") => {
            println!("{USAGE}\n\n{HELP}");
            return;
        }
        Some(cmd @ ("new" | "docs" | "api" | "migrate" | "update" | "bake-gi" | "bake-light"))
            if rest.iter().any(|a| a == "--help" || a == "-h") =>
        {
            // Their usage is a block of the overview: the line of the command and the indented lines after it.
            println!("{}", command_help(cmd));
            return;
        }
        Some("build") if rest.iter().any(|a| a == "--web") => {
            let mut args = rest.clone();
            util::take_flag(&mut args, "--web");
            if util::take_flag(&mut args, "--json") {
                std::process::exit(web::run_json(&args));
            }
            std::process::exit(web::run(&args));
        }
        Some("build") if rest.iter().any(|a| a == "--json") => {
            let mut args = rest.clone();
            util::take_flag(&mut args, "--json");
            std::process::exit(dist::run_json(&args));
        }
        Some(cmd @ ("new" | "docs" | "update")) if (cmd != "update" || is_self_update(&rest)) && rest.iter().any(|a| a == "--json") => {
            // These print human text; with --json the text is wrapped in one JSON object.
            let mut args = rest.clone();
            util::take_flag(&mut args, "--json");
            let path = args.iter().find(|a| !a.starts_with("--")).cloned();
            std::process::exit(util::envelope(cmd, &args, serde_json::json!({ "path": path })));
        }
        Some("build") => std::process::exit(dist::run(&raw[1..])),
        Some("web") => std::process::exit(web::serve::run(&rest)),
        Some("editor") => std::process::exit(editor::run(&raw[1..])),
        Some("new") => std::process::exit(new::run(&raw[1..])),
        Some("docs") => std::process::exit(new::run_docs(&raw[1..])),
        Some("check") => std::process::exit(check::run(&raw[1..])),
        Some("bake-gi") => std::process::exit(bake_gi::run(rest)),
        Some("bake-light") => std::process::exit(bake_light::run(rest)),
        Some("lint") => std::process::exit(lint::run(&rest)),
        Some("profile") => std::process::exit(profile::run(&raw[1..])),
        Some("report") => std::process::exit(report::run(&raw[1..])),
        Some("map") => std::process::exit(map_cmd::run(&rest)),
        Some("test") => std::process::exit(test::run(&raw[1..])),
        Some("update") if is_self_update(&rest) => std::process::exit(update::run(&raw[1..])),
        Some("update") => std::process::exit(packages::update(rest)),
        Some("api") => std::process::exit(api_cmd::run(rest)),
        Some("schema") => std::process::exit(schema_cmd::run(rest)),
        Some("doctor") => std::process::exit(doctor::run(rest)),
        Some("licenses") => {
            print!("{THIRD_PARTY_LICENSES}");
            return;
        }
        Some("migrate") => std::process::exit(migrate::run(rest)),
        Some("native") => std::process::exit(native_cmd::run(&rest)),
        Some("pack") => std::process::exit(pack_cmd::run(&rest)),
        Some("world") => std::process::exit(world_cmd::run(rest)),
        Some("assets") => std::process::exit(assets_cmd::run(rest)),
        Some("import") => std::process::exit(import_cmd::run(rest)),
        Some("serve") => std::process::exit(serve(&rest)),
        Some("debug") => std::process::exit(debug_cmd::run(rest)),
        Some("add") => std::process::exit(packages::add(rest)),
        Some("remove") => std::process::exit(packages::remove(rest)),
        Some("install") => std::process::exit(packages::install(rest)),
        Some("packages") => std::process::exit(packages::list(rest)),
        Some("search") => std::process::exit(packages::search(rest)),
        Some("publish-index-entry") => std::process::exit(packages::publish_index_entry(rest)),
        Some("mcp") => std::process::exit(mcp::run(rest)),
        Some("screenshot") => std::process::exit(visual::screenshot(rest)),
        Some("inspect") => std::process::exit(visual::inspect(rest)),
        Some("diagnose") => std::process::exit(visual::diagnose(rest)),
        Some("relay") => std::process::exit(relay_cmd::run(rest)),
        Some("scores") => std::process::exit(scores_cmd::run(rest)),
        Some("logs") => std::process::exit(logs_cmd::run(rest)),
        Some("diff") => std::process::exit(visual::diff(rest)),
        Some("merge") => std::process::exit(merge_cmd::run(rest)),
        Some("state-diff") => std::process::exit(state_diff::run(rest)),
        Some("replay") => std::process::exit(replay::run(&rest)),
        Some("bench") => std::process::exit(visual::bench(rest)),
        Some("golden") => std::process::exit(visual::golden(rest)),
        Some("--version" | "-V") => {
            if rest.iter().any(|arg| arg == "--json") {
                println!("{}", serde_json::json!({"version": engine::VERSION, "revision": engine::BUILD_REVISION}));
            } else if let Some(revision) = engine::BUILD_REVISION {
                println!("spark {} ({revision})", engine::VERSION);
            } else {
                println!("spark {}", engine::VERSION);
            }
            return;
        }
        _ => {}
    }
    let app = App::new("Spark");
    let arg = app.args().rest.first().cloned();
    let mut path = match arg {
        Some(a) => PathBuf::from(a),
        None => {
            let here = PathBuf::from("main.luau");
            let beside_exe = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("main.luau")));
            match beside_exe {
                Some(p) if !here.is_file() && p.is_file() => p,
                _ => here,
            }
        }
    };
    if path.is_dir() {
        path = path.join("main.luau");
    }
    if !path.is_file() {
        eprintln!("spark: script not found: {}\n{USAGE}\n\n{HELP}", path.display());
        std::process::exit(2);
    }
    let dir = path.canonicalize().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let path = dir.join(path.file_name().unwrap_or_default());
    run(app, path, dir, false);
}

/// The part of the overview that describes one command: its line and the indented continuation lines.
fn command_help(cmd: &str) -> String {
    let overview = format!("{USAGE}\n\n{HELP}");
    let head = format!("  spark {cmd}");
    let mut out: Vec<&str> = Vec::new();
    let mut inside = false;
    for line in overview.lines() {
        if line.starts_with(&head) && line[head.len()..].chars().next().is_none_or(|c| c == ' ') {
            inside = true;
            out.push(line.trim_start());
        } else if inside && line.starts_with("                ") {
            out.push(line);
        } else {
            inside = false;
        }
    }
    if out.is_empty() { format!("usage: spark {cmd} ... (see `spark --help`)") } else { out.join("\n") }
}

/// `spark serve path/to/game [--port N] [--public] [flags]`: the game as a dedicated server (no window, GPU or sound;
/// see `--serve` of the runner). Runs this executable again with `--serve`, its output passed through.
fn serve(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "usage: spark serve path/to/game [--port N] [--public] [--input FILE] [--fixed-dt S] [--timeout S]\n\
                  Runs the game without a window until it calls quit(); net.host listens on --port (and on every address with --public)."
        );
        return util::EXIT_OK;
    }
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("spark serve: cannot find the spark executable");
        return util::EXIT_USAGE;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).arg("--serve");
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(util::EXIT_FAILED),
        Err(e) => {
            eprintln!("spark serve: {e}");
            util::EXIT_USAGE
        }
    }
}

/// Runs the game packed in this executable (no hot reload: the files can't change).
fn run_packed(pack: engine::vfs::Pack) {
    let exe = std::env::current_exe().ok();
    let dir = exe.as_ref().and_then(|e| e.parent()).map(Path::to_path_buf).unwrap_or_default();
    let dir = dir.canonicalize().unwrap_or(dir);
    if !pack.contains("main.luau") {
        eprintln!("spark: the game pack in this executable has no main.luau (rebuild it with spark build)");
        std::process::exit(2);
    }
    engine::vfs::mount(&dir, pack);
    let app = App::new("Spark");
    run(app, dir.join("main.luau"), dir, true);
}

fn run(app: App, path: PathBuf, dir: PathBuf, packed: bool) {
    let package_access = match (!packed).then(|| spark_project::packages::read_access(&dir)).transpose() {
        Ok(access) => access,
        Err(e) => {
            eprintln!("spark: {e}");
            std::process::exit(util::EXIT_FAILED);
        }
    };
    let manifest = match command_manifest(&dir) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("spark: {e}");
            std::process::exit(2);
        }
    };
    if let Some(access) = package_access
        && let Err(e) = access.verify()
    {
        eprintln!("spark: {e}");
        std::process::exit(util::EXIT_FAILED);
    }
    if !packed && let Some(w) = manifest.version_warning(engine::VERSION) {
        eprintln!("spark: warning: {w}");
    }
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Spark".into());
    let title = manifest.title.clone().unwrap_or(folder);
    let headless = app.args().headless;
    let mut app = app.title(title.clone()).size(manifest.width, manifest.height).vsync(manifest.vsync);
    app = app.fullscreen(manifest.fullscreen).splash(manifest.splash).fps_in_title(manifest.show_fps.unwrap_or(manifest.title.is_none()));
    if let Some(icon) = &manifest.icon {
        match ImageData::load(&dir.join(icon)) {
            Ok(img) => app = app.icon(img),
            Err(e) => eprintln!("spark: game.toml icon: {e}"),
        }
    }
    let game_name = manifest.save_name.as_deref().unwrap_or(&title).to_string();
    if manifest.mods {
        let own = engine::mods::folder(&game_name).filter(|_| !headless);
        let choice = own.as_ref().map(|d| d.with_file_name("mods-off.txt"));
        let folders: Vec<PathBuf> = [Some(dir.join("mods")), own].into_iter().flatten().collect();
        engine::mods::mount(&dir, &folders, choice);
    }
    let game = ScriptGame::new(path);
    let game = if let Some(file) = &app.args().save_file {
        game.isolated_save_path(file.clone())
    } else if headless {
        game
    } else {
        game.save_path(default_save_path(&game_name))
    };
    // Crash reports (`spark-crash.log`) and packed games' `error.log` go to <user data>/SparkGames/<game>/logs.
    engine::paths::set_game_name(&game_name);
    let seed = app.args().effective_seed();
    // Headless runs exit on the main script's first error. A diagnostic run (scene dump, screenshot, bench) keeps going
    // past a broken object script, so it still reports the scene and lists the failure.
    let debugged = app.args().debug;
    let diagnostic = headless && app.args().diagnostic_output();
    app.run(
        game.strict(headless)
            .strict_objects(!diagnostic)
            .hot_reload((!headless || debugged) && !packed)
            .asset_memory_limit(manifest.asset_memory_limit_bytes())
            .application_services(!headless, manifest.http_hosts)
            .seed(seed)
            .log_dir(engine::paths::log_dir(&game_name)),
    );
}

/// Runners that report command errors as text (or `json_error`) keep the same code as check/test's structured problem.
fn command_manifest(dir: &Path) -> Result<Manifest, String> {
    Manifest::load(dir).map_err(|e| format!("SPK-1104: {e}"))
}

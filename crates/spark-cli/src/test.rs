//! `spark test path/to/game [NAME...] [--update] [--json] [--max-time S]`: scenario tests.
//!
//! Every `tests/**/*.luau` file is one test. For each, the game starts fresh (headless, physics on,
//! no audio / GPU / save file, fixed 1/60 s steps) and the test file runs as a task next to it with
//! the `test` global: it presses keys, waits, checks state and takes snapshots of the world.
//!
//! A test fails on a failed check, on ANY script error of the game, on timeout, or when a
//! snapshot differs from `tests/snapshots/<test>.<name>.snap` (shown as a diff). New snapshots are
//! written on the first run; `--update` rewrites changed ones (after an intended change). Under CI (`--ci`, or the `CI`
//! variable that CI services set) a missing snapshot fails instead: one that was forgotten or renamed must not pass.
//!
//! A multiplayer test (`-- players: N` at the top of the test file) also sets the link of its in-process
//! network there: `-- latency: 100` (one-way delay in milliseconds, 0..=5000) and `-- loss: 0.05` (share of
//! unreliable packets lost, 0..=1). That network runs on a virtual clock stepped once per frame, so the delay is
//! whole frames (100 ms = 6 frames at 60 Hz) and the same test run delivers on the same frame every time.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine::script::testing::{self, FAIL_PREFIX};
use engine::script::{ScriptGame, TaskStatus};
use engine::{Game, World, run_frame};

use crate::check::{Problem, manifest_problem, object_failure, parse_error};
use crate::manifest::Manifest;

const USAGE: &str = "usage: spark test path/to/game [NAME...] [--update] [--ci] [--json] [--max-time SECONDS] [--seed N]   (--seed: math.random seed, default 0; --ci: a missing snapshot fails, also when the CI variable is set)";
const DT: f32 = 1.0 / 60.0;
const SNAP_DIR: &str = "snapshots";

#[derive(Debug)]
pub struct TestResult {
    /// `tests/bridge.luau`
    pub name: String,
    pub ok: bool,
    pub error: Option<Problem>,
    /// Last `test.step(...)` when it failed.
    pub step: Option<String>,
    /// Snapshot diffs: `(snapshot name, lines)`.
    pub diffs: Vec<(String, Vec<String>)>,
    /// Snapshots written for the first time / updated.
    pub written: Vec<String>,
    /// Snapshots that have no file (under CI, where they are not written).
    pub missing: Vec<String>,
    pub game_seconds: f32,
    pub real_seconds: f32,
}

pub struct Options {
    pub filters: Vec<String>,
    pub update: bool,
    pub max_time: f32,
    /// `math.random` seed (default 0: tests are reproducible).
    pub seed: Option<u64>,
    /// A missing snapshot fails instead of being written (`--ci` or the `CI` variable).
    pub ci: bool,
}

/// CI services (GitHub Actions, GitLab, ...) set `CI`; `CI=false` or `0` turns it off.
fn ci_from_env() -> bool {
    std::env::var("CI").is_ok_and(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false"))
}

/// Before the game is selected, an existing folder is a path. After it, a filter like `duel`
/// must not depend on whether the caller happens to have a directory named `duel`.
fn looks_like_game_path(a: &str, looking_for_game: bool) -> bool {
    let p = Path::new(a);
    p.is_absolute()
        || a == "."
        || a == ".."
        || a.starts_with("./")
        || a.starts_with("../")
        || a.starts_with(".\\")
        || a.starts_with("..\\")
        || a.ends_with('/')
        || a.ends_with('\\')
        || (looking_for_game && p.is_dir())
}

pub fn run(args: &[String]) -> i32 {
    let mut game: Option<PathBuf> = None;
    let mut opts = Options { filters: Vec::new(), update: false, max_time: 300.0, seed: None, ci: ci_from_env() };
    let json = args.iter().any(|a| a == "--json");
    // Usage errors: one JSON object on stdout with --json (the contract of util.rs), the text on stderr always.
    let usage = |msg: String| -> i32 {
        if json {
            crate::util::print_json(&crate::util::json_error("test", &msg));
        }
        eprintln!("spark test: {msg}\n{USAGE}");
        crate::util::EXIT_USAGE
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => {}
            "--update" | "-u" => opts.update = true,
            "--ci" => opts.ci = true,
            "--max-time" => match it.next().and_then(|n| n.parse().ok()) {
                Some(n) => opts.max_time = n,
                None => return usage("--max-time needs unscaled seconds, e.g. --max-time 600".into()),
            },
            "--seed" => match it.next().and_then(|n| n.parse().ok()) {
                Some(n) => opts.seed = Some(n),
                None => return usage("--seed needs a whole number, e.g. --seed 42".into()),
            },
            "--help" | "-h" => {
                println!("{USAGE}\n\n{HELP}");
                return 0;
            }
            _ if a.starts_with("--") => return usage(format!("unexpected argument '{a}'")),
            _ if game.is_none() && Path::new(a).join("main.luau").is_file() => game = Some(PathBuf::from(a)),
            // A filter is part of a path relative to the game; this is a game folder that does not exist (a typo), not a
            // filter that silently selects tests of the game in the current folder.
            _ if looks_like_game_path(a, game.is_none()) => return usage(format!("'{a}' is not a game folder (no main.luau there)")),
            _ => opts.filters.push(a.clone()),
        }
    }
    let game = game.unwrap_or_else(|| PathBuf::from("."));
    let Some(dir) = game.canonicalize().ok().filter(|d| d.join("main.luau").is_file()) else {
        return usage(format!("no main.luau in '{}'", game.display()));
    };
    let files = test_files(&dir);
    if files.is_empty() {
        return usage(format!("no tests in {} (create tests/<name>.luau)\n\n{HELP}", dir.join("tests").display()));
    }
    if let Err(e) = unique_test_stems(&dir, &files) {
        return usage(e);
    }
    let selected: Vec<PathBuf> =
        files.into_iter().filter(|f| opts.filters.is_empty() || opts.filters.iter().any(|q| rel(&dir, f).contains(q.as_str()))).collect();
    if selected.is_empty() {
        return usage(format!("no test matches {:?}", opts.filters));
    }
    let results: Vec<TestResult> = selected.iter().map(|f| run_test(&dir, f, &opts)).collect();
    let failed = results.iter().filter(|r| !r.ok).count();
    if json {
        println!("{}", to_json(&results));
    } else {
        for r in &results {
            print_result(r);
        }
        println!("spark test: {} passed, {failed} failed", results.len() - failed);
    }
    if failed == 0 { 0 } else { 1 }
}

const HELP: &str = "\
A test is a .luau file in tests/. It runs next to the game like a player would:
  test.step(\"talk to anna\")          name of the current step (shown on failure)
  test.tap(\"e\") test.hold(\"w\", 1.5)  press keys (also test.press / test.release)
  test.tap_pad(\"a\") test.pad_axis(\"left_y\", 1)   gamepad (also test.pad_button; reset axes to 0)
  test.sees_exact(\"Score: 1\")          match a whole drawn string, not a substring
  test.played_sounds()                  last frame's file play requests, even when muted
  test.click(x, y) test.type(\"hi\")   mouse and text
  test.wait(2) test.frames(10)        let the game run
  test.wait_until(fn, 5, \"door open\") wait for a condition (fails after 5 s)
  test.find(\"door\")                   wait for an object and return it
  Test waits, input holds and --max-time use unscaled simulation seconds.
  test.expect(cond, msg) test.eq(a, b, msg) test.near(a, b, eps, msg) test.fail(msg)
  test.expect_script_error(\"boom\")   an object script is meant to fail with this text (otherwise a failure fails the test)
  test.snapshot(\"after_door\", { flags = my_flags })   compare the world with tests/snapshots/
  Game globals are visible: call your own checkpoint helpers (e.g. goto_chapter(3)).
Multiplayer: `-- players: 3` at the top runs the test on 3 instances of the game on one in-process network
  (net.host / net.join by port, no sockets). test.player is 1..3, test.players is 3,
  test.sync(\"joined\") waits until every player got there; snapshots are per player (p2.name).
  The link of that network is set in the same header: `-- latency: 100` (one-way delay in
  milliseconds, 0 to 5000) and `-- loss: 0.05` (share of unreliable packets lost, 0 to 1;
  none by default). Its clock is virtual and steps one frame at a time, so 100 ms of lag is
  exactly 6 frames at 60 Hz: the same run delivers on the same frame.
  Any script error of the game, or of a script on an object, fails the test.";

fn rel(dir: &Path, f: &Path) -> String {
    f.strip_prefix(dir).unwrap_or(f).to_string_lossy().replace('\\', "/")
}

/// `tests/**/*.luau`, sorted, without `tests/snapshots` and files starting with `_` (helpers).
fn test_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    crate::util::walk_files(
        &dir.join("tests"),
        &|name| !name.starts_with('.') && !name.starts_with('_') && name != SNAP_DIR,
        &|_, name| !name.starts_with('.') && !name.starts_with('_') && name.ends_with(".luau") && !name.ends_with(".d.luau"),
        &mut out,
    );
    out
}

/// `tests/ch3/bridge.luau` -> `ch3.bridge`.
fn test_stem(test: &str) -> String {
    test.trim_start_matches("tests/").trim_end_matches(".luau").replace('/', ".")
}

/// Snapshot filenames must be unique even on a case-insensitive filesystem.
fn unique_test_stems(dir: &Path, files: &[PathBuf]) -> Result<(), String> {
    let mut seen = std::collections::BTreeMap::new();
    let mut multiplayer = Vec::new();
    for file in files {
        let name = rel(dir, file);
        let stem = test_stem(&name).to_lowercase();
        if let Ok(n) = players(file)
            && n > 1
        {
            multiplayer.push((stem.clone(), name.clone(), n));
        }
        if let Some(other) = seen.insert(stem, name.clone()) {
            return Err(format!("tests '{other}' and '{name}' share a snapshot filename prefix; rename one"));
        }
    }
    for (stem, name, count) in multiplayer {
        for p in 1..=count {
            if let Some(other) = seen.get(&format!("{stem}.p{p}")) {
                return Err(format!("tests '{name}' and '{other}' share a multiplayer snapshot filename prefix; rename one"));
            }
        }
    }
    Ok(())
}

/// `tests/ch3/bridge.luau` + `after` -> `tests/snapshots/ch3.bridge.after.snap`.
fn snapshot_path(dir: &Path, test: &str, snap: &str) -> PathBuf {
    let stem = test_stem(test);
    let safe = testing::snapshot_file_name(snap);
    dir.join("tests").join(SNAP_DIR).join(format!("{stem}.{safe}.snap"))
}

/// `-- players: N` among the comment lines at the top of a test: the test runs on N instances of the game at once.
fn players(file: &Path) -> Result<u32, String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        let Some(c) = line.strip_prefix("--") else { break };
        if let Some(n) = c.trim().strip_prefix("players:") {
            return match n.trim().parse::<u32>() {
                Ok(n) if (1..=MAX_TEST_PLAYERS).contains(&n) => Ok(n),
                _ => Err(format!("'-- players: {}': a number of players from 1 to {MAX_TEST_PLAYERS}", n.trim())),
            };
        }
    }
    Ok(1)
}

const MAX_TEST_PLAYERS: u32 = 16;

/// Longest one-way lag a test header may ask for.
const MAX_TEST_LATENCY_MS: u64 = 5000;

/// `-- latency: MS` and `-- loss: 0..1` among the comment lines at the top of a test (with `-- players: N`): the link
/// of the in-process network a multiplayer test runs on. Both are optional (no lag, no loss); other header comment
/// lines are ignored as before.
fn network_options(file: &Path) -> Result<(u64, f64), String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let (mut latency_ms, mut loss) = (0u64, 0.0f64);
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        let Some(c) = line.strip_prefix("--") else { break };
        if let Some(v) = c.trim().strip_prefix("latency:") {
            latency_ms = match v.trim().parse::<u64>() {
                Ok(ms) if ms <= MAX_TEST_LATENCY_MS => ms,
                _ => return Err(format!("'-- latency: {}': milliseconds from 0 to {MAX_TEST_LATENCY_MS}", v.trim())),
            };
        } else if let Some(v) = c.trim().strip_prefix("loss:") {
            loss = match v.trim().parse::<f64>() {
                Ok(share) if (0.0..=1.0).contains(&share) => share,
                _ => return Err(format!("'-- loss: {}': a share of lost packets from 0 to 1", v.trim())),
            };
        }
    }
    Ok((latency_ms, loss))
}

/// The link of the in-process network from `-- latency` / `-- loss`. The seed is fixed (1) so the same packets are lost
/// run after run; jitter comes with loss, so a lossy link also delays `unreliable` packets by up to a quarter of the
/// latency (the reliable channel never jitters, as on a real one).
fn network_conditioner(latency_ms: u64, loss: f64) -> engine::script::LinkConditioner {
    let latency = Duration::from_millis(latency_ms);
    engine::script::LinkConditioner {
        latency,
        jitter: if loss > 0.0 { Duration::from_millis(latency_ms / 4) } else { Duration::ZERO },
        loss: loss as f32,
        duplicate: 0.0,
        seed: 1,
    }
}

pub fn run_test(dir: &Path, file: &Path, opts: &Options) -> TestResult {
    let name = rel(dir, file);
    let started = Instant::now();
    let error_log = dir.join("error.log");
    let had_error_log = error_log.exists();
    let failed = |problem| TestResult {
        name: name.clone(),
        ok: false,
        error: Some(problem),
        step: None,
        diffs: Vec::new(),
        written: Vec::new(),
        missing: Vec::new(),
        game_seconds: 0.0,
        real_seconds: 0.0,
    };
    let fail = |code, message: String| failed(Problem { node: None, file: name.clone(), line: None, code, message });
    let package_access = match spark_project::packages::read_access(dir) {
        Ok(access) => access,
        Err(e) => return fail("SPK-1300", e),
    };
    let (asset_memory_limit, http_hosts) = match Manifest::load(dir) {
        Ok(m) => (m.asset_memory_limit_bytes(), m.http_hosts),
        Err(e) => return failed(manifest_problem(&e)),
    };
    let count = match players(file) {
        Ok(n) => n,
        Err(e) => return fail("SPK-1000", e),
    };
    let (latency_ms, loss) = match network_options(file) {
        Ok(options) => options,
        Err(e) => return fail("SPK-1000", format!("'{name}': {e}")),
    };
    // Several players: one game per player, all on one in-process network, stepped together frame by frame. The link
    // comes from the header (`-- latency`, `-- loss`), and its clock is virtual: paused here, before any game starts, so
    // no packet is ever due against wall-clock time. `-- latency: 100` is then exactly 6 frames at 60 Hz.
    let lab = engine::script::NetLab::new(network_conditioner(latency_ms, loss));
    lab.pause_clock();
    let sync = testing::SyncPoints::default();
    let mut runs: Vec<(ScriptGame, World)> = (1..=count)
        .map(|player| {
            let mut game = ScriptGame::new(dir.join("main.luau"))
                .hot_reload(false)
                .asset_memory_limit(asset_memory_limit)
                .offline_services(http_hosts.clone())
                .seed(Some(opts.seed.unwrap_or(0)))
                .net_lab(lab.clone())
                .test(file, name.clone())
                .test_player(player, count, sync.clone());
            let mut world = World::new();
            engine::physics::install(&mut world);
            engine::audio::install(&mut world);
            game.start(&mut world);
            (game, world)
        })
        .collect();
    let max_frames = (opts.max_time / DT).ceil() as u64;
    let mut timeout = false;
    let mut quit_early = false;
    let finished = |g: &ScriptGame| matches!(g.test_status(), Some(TaskStatus::Done | TaskStatus::Failed | TaskStatus::Cancelled));
    loop {
        // The first error stops everything; otherwise all players run until every test task ended.
        if runs.iter().any(|(g, _)| g.error().is_some()) || runs.iter().all(|(g, _)| finished(g)) {
            break;
        }
        if runs.iter().any(|(_, w)| w.quit_requested()) {
            quit_early = true;
            break;
        }
        if runs[0].1.time.frame >= max_frames {
            timeout = true;
            break;
        }
        for (game, world) in &mut runs {
            for i in game.take_test_input() {
                i.apply(world);
            }
            run_frame(game, world, DT);
        }
        // One virtual step per frame, after every player stepped: this is what makes the frame counts of a laggy
        // handshake (or any latency) reproducible, run after run.
        lab.advance(Duration::from_secs_f64(f64::from(DT)));
        if runs.iter().any(|(g, _)| g.waits_outside()) {
            std::thread::sleep(Duration::from_secs_f64(f64::from(DT)));
        }
    }
    if !had_error_log {
        let _ = std::fs::remove_file(&error_log);
    }
    // The player that failed (or the first) is the one reported.
    let at = runs
        .iter()
        .position(|(g, _)| g.error().is_some())
        .or_else(|| runs.iter().position(|(g, _)| g.test_status() != Some(TaskStatus::Done)))
        .unwrap_or(0);
    let who = |i: usize| if count > 1 { format!("player {}: ", i + 1) } else { String::new() };
    let mut r = TestResult {
        name: name.clone(),
        ok: false,
        error: None,
        step: runs[at].0.test_step(),
        diffs: Vec::new(),
        written: Vec::new(),
        missing: Vec::new(),
        game_seconds: runs[0].1.time.frame as f32 * DT,
        real_seconds: started.elapsed().as_secs_f32(),
    };
    let game = &runs[at].0;
    let problem = |message: String| Problem {
        node: None,
        file: name.clone(),
        line: None,
        code: "SPK-1000",
        message: format!("{}{message}", who(at)),
    };
    if let Some(e) = game.error() {
        let mut p = parse_error(e, &name);
        let failed_check = e.contains(FAIL_PREFIX);
        p.message = short_trace(&p.message.replacen(FAIL_PREFIX, "", 1), failed_check);
        if !failed_check {
            p.message = format!("game error: {}", p.message);
        }
        p.message = format!("{}{}", who(at), p.message);
        r.error = Some(p);
        return r;
    }
    if timeout {
        let hint = if runs[at].1.time.scale == 0.0 {
            "time.scale is 0, so game timers such as wait() and after() are paused"
        } else {
            "stuck? raise --max-time"
        };
        r.error = Some(problem(format!("the test did not finish within {} unscaled seconds ({hint})", opts.max_time)));
        return r;
    }
    if quit_early && game.test_status() != Some(TaskStatus::Done) {
        r.error = Some(problem("the game called quit() before the test finished".into()));
        return r;
    }
    if game.test_status() == Some(TaskStatus::Cancelled) {
        r.error = Some(problem("the test task was cancelled".into()));
        return r;
    }
    for (i, (game, world)) in runs.iter().enumerate() {
        // A failed object script does not stop the game (its object is skipped), but it is an error of the game all the same.
        let mut expected = game.test_expected_failures();
        for f in world.script_failures() {
            match expected.iter().position(|e| f.message.contains(e.as_str())) {
                Some(k) => {
                    expected.swap_remove(k);
                }
                None => {
                    let mut p = object_failure(f);
                    p.message = format!("{}object script failed: {}", who(i), short_trace(&p.message, false));
                    r.error = Some(p);
                    return r;
                }
            }
        }
        if let Some(e) = expected.first() {
            r.error = Some(Problem {
                node: None,
                file: name.clone(),
                line: None,
                code: "SPK-1000",
                message: format!("{}test.expect_script_error({}): no object script failed with that text", who(i), js(e)),
            });
            return r;
        }
    }
    if let Err(e) = package_access.verify() {
        return fail("SPK-1300", e);
    }
    // Snapshots; with several players each has its own: `p2.after_join`.
    for (i, (game, _)) in runs.iter().enumerate() {
        for (snap, text) in game.test_snapshots() {
            let path = snapshot_path(dir, &name, &snap);
            let (path, snap) = if count > 1 {
                // `duel.end.snap` -> `duel.p2.end.snap`: the player before the snapshot's own (cleaned) name.
                let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                let stem = test_stem(&name);
                let own = file.strip_prefix(&format!("{stem}.")).unwrap_or(&file).to_string();
                (path.with_file_name(format!("{stem}.p{}.{own}", i + 1)), format!("p{}.{snap}", i + 1))
            } else {
                (path, snap)
            };
            let cannot_write = |e: std::io::Error| Problem {
                node: None,
                file: rel(dir, &path),
                line: None,
                code: "SPK-1000",
                message: format!("cannot write: {e}"),
            };
            match std::fs::read_to_string(&path) {
                Ok(old) => {
                    let changes = testing::diff(&old, &text);
                    if changes.is_empty() {
                        continue;
                    }
                    if opts.update {
                        if let Err(e) = std::fs::write(&path, &text) {
                            r.error = Some(cannot_write(e));
                            return r;
                        }
                        r.written.push(snap);
                    } else {
                        r.diffs.push((snap, changes.iter().map(|c| c.to_string()).collect()));
                    }
                }
                Err(_) if opts.ci && !opts.update => r.missing.push(snap),
                Err(_) => {
                    let written = path.parent().map(std::fs::create_dir_all).transpose().and_then(|_| std::fs::write(&path, &text));
                    if let Err(e) = written {
                        r.error = Some(cannot_write(e));
                        return r;
                    }
                    r.written.push(snap);
                }
            }
        }
    }
    r.ok = r.diffs.is_empty() && r.missing.is_empty();
    r
}
/// Failed checks: no traceback (the location says it all). Game errors: only the game's own frames. The engine's
/// traceback is the last one in the message: a test that puts an earlier error (with its traceback) into its own
/// message keeps all of that text.
fn short_trace(msg: &str, failed_check: bool) -> String {
    let Some((head, trace)) = msg.rsplit_once("stack traceback:") else { return msg.trim().to_string() };
    let head = head.trim();
    if failed_check {
        return head.to_string();
    }
    let frames: Vec<&str> = trace
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("[C]") && !l.starts_with("test:") && !l.starts_with("[string"))
        .take(6)
        .collect();
    if frames.is_empty() { head.to_string() } else { format!("{head}\nstack: {}", frames.join(" <- ")) }
}

fn print_result(r: &TestResult) {
    let time = format!("{:.1} s game, {:.1} s real", r.game_seconds, r.real_seconds);
    if r.ok {
        println!("PASS {} ({time})", r.name);
    } else {
        println!("FAIL {} ({time})", r.name);
    }
    if let Some(e) = &r.error {
        match e.line {
            Some(l) => println!("  {}:{l}: {}", e.file, indent(&e.message)),
            None => println!("  {}: {}", e.file, indent(&e.message)),
        }
    }
    if !r.ok
        && let Some(s) = &r.step
    {
        println!("  at step: {s}");
    }
    for (snap, lines) in &r.diffs {
        println!("  snapshot '{snap}' changed ({} lines; if intended: spark test --update):", lines.len());
        for l in lines.iter().take(40) {
            println!("    {l}");
        }
        if lines.len() > 40 {
            println!("    ... {} more", lines.len() - 40);
        }
    }
    for s in &r.written {
        println!("  snapshot '{s}' written");
    }
    for s in &r.missing {
        println!("  snapshot '{s}' is missing (CI writes none: run `spark test` locally and commit tests/snapshots)");
    }
}

fn indent(s: &str) -> String {
    // Keep the first lines of a traceback, indented under the test.
    let lines: Vec<&str> = s.lines().take(8).collect();
    lines.join("\n    ")
}

fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn to_json(results: &[TestResult]) -> String {
    let items: Vec<String> = results
        .iter()
        .map(|r| {
            let error = r.error.as_ref().map_or("null".into(), |e| {
                format!(
                    "{{\"file\":{},\"line\":{},\"code\":{},\"message\":{},\"node\":{}}}",
                    js(&e.file),
                    e.line.map_or("null".into(), |l| l.to_string()),
                    js(e.code),
                    js(&e.message),
                    e.node.as_deref().map_or("null".into(), js)
                )
            });
            let diffs: Vec<String> = r
                .diffs
                .iter()
                .map(|(n, l)| format!("{{\"snapshot\":{},\"changes\":[{}]}}", js(n), l.iter().map(|x| js(x)).collect::<Vec<_>>().join(",")))
                .collect();
            format!(
                "{{\"test\":{},\"ok\":{},\"error\":{error},\"step\":{},\"diffs\":[{}],\"missing\":[{}],\"game_seconds\":{:.2}}}",
                js(&r.name),
                r.ok,
                r.step.as_deref().map_or("null".into(), js),
                diffs.join(","),
                r.missing.iter().map(|s| js(s)).collect::<Vec<_>>().join(","),
                r.game_seconds
            )
        })
        .collect();
    let failed = results.iter().filter(|r| !r.ok).count();
    format!("{{\"ok\":{},\"passed\":{},\"failed\":{failed},\"tests\":[{}]}}", failed == 0, results.len() - failed, items.join(","))
}

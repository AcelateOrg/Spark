//! Shared helpers for the machine-readable side of the CLI.
//!
//! Contract of every command (documented in `docs/SPARK_API.md`, "Command line"):
//! exit code `0` = ok, `1` = the game, a test or a check failed, `2` = bad usage or a broken environment.
//! With `--json` the command prints exactly one JSON object on stdout and nothing else.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// Removes `flag` from `args`; true if it was there.
pub fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != flag);
    args.len() != before
}

/// Value of `--name VALUE`, removed from `args`. `Err` when the value is missing.
pub fn take_value(args: &mut Vec<String>, name: &str) -> Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value"));
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Ok(Some(v))
}

/// Prints one JSON object (the only thing on stdout in `--json` mode).
pub fn print_json(v: &Value) {
    println!("{}", serde_json::to_string(v).unwrap_or_else(|_| "{}".into()));
}

/// The generic code of a command that could not run (bad arguments or environment).
pub const CLI_USAGE_CODE: &str = "SPK-1400";

/// `{"ok":false,"code":..,"error":..}` for usage / environment errors in `--json` mode. The code is the `SPK-` code the
/// message starts with (`SPK-1403: ...`), or [`CLI_USAGE_CODE`] when it has none, so an agent can always branch on it.
pub fn json_error(command: &str, message: &str) -> Value {
    json!({ "command": command, "ok": false, "exit_code": EXIT_USAGE, "code": error_code(message), "error": plain_text(message) })
}

/// The leading registered `SPK-*` code of a message (numbered or named), or `None`.
pub fn extract_registered_code(message: &str) -> Option<&'static str> {
    let head = message.trim_start();
    let end = head.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(head.len());
    let token = &head[..end];
    spark_api::lookup(token).map(spark_api::SpkCode::code)
}

/// The leading registered `SPK-*` code of a message, or [`CLI_USAGE_CODE`].
pub fn error_code(message: &str) -> &'static str {
    extract_registered_code(message).unwrap_or(CLI_USAGE_CODE)
}

/// Result of running this executable again with other arguments.
pub struct Child {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Killed after the time limit of [`run_limited`].
    pub timed_out: bool,
}

/// A tool's wall-clock budget starts when it is queued. Nested `run_self` calls inherit it on the worker.
pub(crate) struct ChildBudget {
    started: Instant,
    limit: Duration,
    cancelled: AtomicBool,
}

impl ChildBudget {
    pub(crate) fn new(limit: Duration) -> Self {
        Self { started: Instant::now(), limit, cancelled: AtomicBool::new(false) }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub(crate) fn expired(&self) -> bool {
        self.remaining().is_zero()
    }

    pub(crate) fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.cancelled() || self.expired()
    }
}

thread_local! {
    static CHILD_BUDGET: RefCell<Option<Arc<ChildBudget>>> = const { RefCell::new(None) };
}

pub(crate) fn with_child_budget<R>(budget: Arc<ChildBudget>, work: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<ChildBudget>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CHILD_BUDGET.replace(self.0.take());
        }
    }

    let _restore = Restore(CHILD_BUDGET.replace(Some(budget)));
    work()
}

pub(crate) fn child_budget() -> Option<Arc<ChildBudget>> {
    CHILD_BUDGET.with(|budget| budget.borrow().clone())
}

/// Runs `spark <args>` as a child process (same executable) and captures its output. Used to give commands
/// that print human text a `--json` envelope, and by the MCP server.
pub fn run_self(args: &[String], cwd: Option<&Path>) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the spark executable: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    run_limited(cmd, None)
}

/// How long the output of a killed child is still collected.
const DRAIN_AFTER_KILL: Duration = Duration::from_secs(2);

/// Runs `cmd` with its output captured. Past `limit` it is killed and fails with a message on stderr: one hung child must
/// not block its caller indefinitely. An MCP budget can also cancel the child or set an earlier deadline.
pub fn run_limited(mut cmd: Command, limit: Option<Duration>) -> Result<Child, String> {
    use std::io::Read;
    let budget = child_budget();
    let cancelled = || budget.as_ref().is_some_and(|budget| budget.cancelled());
    let started = Instant::now();
    let timed_out = || limit.is_some_and(|limit| started.elapsed() >= limit) || budget.as_ref().is_some_and(|budget| budget.expired());
    let timeout = |stdout, mut stderr: String| {
        let secs = budget.as_ref().map(|budget| budget.limit).or(limit).unwrap_or_default().as_secs();
        stderr.push_str(&format!("\nstopped after {secs} s: the run took too long (a loop that never ends, or too many frames)\n"));
        Child { code: EXIT_FAILED, stdout, stderr, timed_out: true }
    };
    if cancelled() {
        return Err("tool request cancelled".into());
    }
    if timed_out() {
        return Ok(timeout(String::new(), String::new()));
    }
    let mut child =
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("cannot start spark: {e}"))?;
    // Both pipes are read on threads: a child that fills one of them would otherwise never end.
    let read = |p: Option<Box<dyn Read + Send>>, sink: Arc<Mutex<Vec<u8>>>| {
        std::thread::spawn(move || {
            let mut chunk = [0; 16 * 1024];
            let Some(mut p) = p else { return };
            loop {
                match p.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(n) => sink.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        })
    };
    let (out_text, err_text) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let out = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), out_text.clone());
    let err = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>), err_text.clone());
    let mut killed = false;
    let status = loop {
        match child.try_wait().map_err(|e| format!("spark: {e}"))? {
            Some(s) => break s,
            None if cancelled() || timed_out() => {
                let _ = child.kill();
                killed = true;
                break child.wait().map_err(|e| format!("spark: {e}"))?;
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    // Killing a child does not end the processes it started (a compiler, an analyser), and those keep the pipes open:
    // after a kill take what has arrived instead of waiting for them.
    let drained = Instant::now() + DRAIN_AFTER_KILL;
    while killed && !(out.is_finished() && err.is_finished()) && Instant::now() < drained {
        std::thread::sleep(Duration::from_millis(10));
    }
    let text = |reader: std::thread::JoinHandle<()>, sink: &Mutex<Vec<u8>>| {
        if !killed || reader.is_finished() {
            let _ = reader.join();
        }
        String::from_utf8_lossy(&sink.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    };
    let (stdout, stderr) = (text(out, &out_text), text(err, &err_text));
    if cancelled() {
        return Err("tool request cancelled".into());
    }
    if killed {
        return Ok(timeout(stdout, stderr));
    }
    Ok(Child { code: status.code().unwrap_or(EXIT_FAILED), stdout, stderr, timed_out: false })
}

/// Files below `dir`, sorted per folder. Links and junctions are not followed (a junction to a parent folder would
/// repeat the walk until the path limit, and files outside the game would be read or rewritten), and the walk stops
/// 64 folders deep. `enter(name)` says whether a folder is entered, `keep(path, name)` whether a file is listed.
pub fn walk_files(dir: &Path, enter: &dyn Fn(&str) -> bool, keep: &dyn Fn(&Path, &str) -> bool, out: &mut Vec<PathBuf>) {
    fn go(dir: &Path, depth: u32, enter: &dyn Fn(&str) -> bool, keep: &dyn Fn(&Path, &str) -> bool, out: &mut Vec<PathBuf>) {
        if depth > 64 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            // `DirEntry::file_type` does not follow links: a link or junction is neither a folder nor a file here.
            let Ok(kind) = e.file_type() else { continue };
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if kind.is_dir() {
                if enter(&name) {
                    go(&path, depth + 1, enter, keep, out);
                }
            } else if kind.is_file() && keep(&path, &name) {
                out.push(path);
            }
        }
    }
    // Mods belong to the player: they are not shipped, and a broken one is no mistake of the game.
    let mods = dir.join("mods").is_dir() && spark_project::Manifest::load(dir).is_ok_and(|m| m.mods);
    go(dir, 0, enter, keep, out);
    if mods {
        let mods = dir.join("mods");
        out.retain(|path| !path.starts_with(&mods));
    }
}

/// Last `n` lines (log output of a child can be long; agents need the end).
pub fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Strips the `\\?\` prefix Windows adds to canonical paths (agents and humans copy paths).
pub fn plain_path(p: &Path) -> String {
    engine::vfs::shown(p)
}

/// The same for the paths inside a message.
pub fn plain_text(message: &str) -> String {
    message.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "")
}

/// A path to paste into a shell.
pub fn shell_path(p: &Path) -> String {
    let s = plain_path(p);
    if s.is_empty() || s.contains([' ', '(', ')', '&', ';', '\'']) { format!("\"{s}\"") } else { s }
}

/// The folder of a game and its `main.luau`, from the folder or the file a command was given.
pub fn game_location(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    if !path.exists() {
        return Err(format!("SPK-1403: game folder not found: '{}'", path.display()));
    }
    let main = if path.is_dir() { path.join("main.luau") } else { path.to_path_buf() };
    let parent = main.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let dir = parent.canonicalize().map_err(|e| format!("SPK-1403: game folder not found: '{}': {e}", parent.display()))?;
    let main = dir.join(main.file_name().unwrap_or_default());
    if !main.is_file() {
        return Err(format!("SPK-1403: no main.luau in '{}' (create a game with: spark new {})", plain_path(&dir), shell_path(path)));
    }
    Ok((dir, main))
}

/// Runs `command args` as a child and wraps its human output in a JSON envelope:
/// `{"command","ok","exit_code","stdout","stderr", ...extra}`.
pub fn envelope(command: &str, args: &[String], extra: Value) -> i32 {
    let mut all = vec![command.to_string()];
    all.extend(args.iter().cloned());
    match run_self(&all, None) {
        Ok(c) => {
            let mut v = json!({
                "command": command,
                "ok": c.code == 0,
                "exit_code": c.code,
                "stdout": c.stdout.trim_end(),
                "stderr": tail(&c.stderr, 40),
            });
            if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            print_json(&v);
            c.code
        }
        Err(e) => {
            print_json(&json_error(command, &e));
            EXIT_USAGE
        }
    }
}

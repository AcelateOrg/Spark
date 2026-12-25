//! `spark logs path/to/game [--tail N] [--json]`: what the last run wrote.
//!
//! A dev run writes `error.log` next to `main.luau` (see `spark_core::paths::log_candidates`); a game may write its
//! own `*.log` files anywhere in its folder, and a packed run writes `error.log` / `spark-crash.log` to the per-user
//! logs folder (`<user data>/SparkGames/<game>/logs`). All of them are read here, newest file first, each line with
//! the file it came from and its 1-based line number.
//!
//! `--tail N` keeps the N most recent lines (default 100): the newest files are read first and within a file its last
//! lines win, so the answer is "the end of the run", not the first lines of an old log.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

use crate::util::*;

const USAGE: &str = "usage: spark logs path/to/game [--tail N] [--json]";

/// How many of the most recent lines `--tail` shows unless asked otherwise.
pub const DEFAULT_TAIL: usize = 100;
/// Largest `--tail` accepted: more is a typo, and an agent never needs more than a run's end.
pub const MAX_TAIL: usize = 20_000;

/// Folders that never hold a game's own logs (build output, dependencies, VCS): walking them would read stale files.
const SKIP: &[&str] = &["dist", "target", "node_modules", "screenshots", ".git", ".spark"];

/// One line of a log file: `text` was line `line` (1-based) of `file`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogLine {
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// What `spark logs` found: `files` newest first, `lines` the tail of the run (newest files first, chronological
/// inside each file).
#[derive(Debug, Default)]
pub struct Report {
    pub files: Vec<String>,
    pub lines: Vec<LogLine>,
    /// Lines present in the files before `--tail` cut them (for the "showing N of M" note).
    pub total: usize,
}

impl Report {
    /// The last `n` lines, newest file first. Line numbers stay the file's own numbers, never 1..n.
    fn tail(&self, n: usize) -> Report {
        let mut lines = Vec::new();
        let mut budget = n;
        for file in &self.files {
            if budget == 0 {
                break;
            }
            let own: Vec<LogLine> = self.lines.iter().filter(|l| &l.file == file).cloned().collect();
            let take = own.len().min(budget);
            lines.extend(own[own.len() - take..].iter().cloned());
            budget -= take;
        }
        Report { files: self.files.clone(), lines, total: self.total }
    }

    fn json(&self, code: i32) -> Value {
        json!({
            "files": self.files,
            "lines": self.lines.iter().map(|l| json!({ "file": l.file, "line": l.line, "text": l.text })).collect::<Vec<_>>(),
            "exit_code": code,
        })
    }
}

/// A path as an agent should read it: relative to the game folder with `/`, or absolute when it is elsewhere
/// (the per-user logs folder).
fn display_path(dir: &Path, path: &Path) -> String {
    match path.strip_prefix(dir) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        Ok(_) => path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        Err(_) => plain_path(path),
    }
}

/// `(path, display, modified)`, newest first; a tie (or a filesystem without times) falls back to the path.
fn newest_first(mut found: Vec<(PathBuf, String, Option<SystemTime>)>) -> Vec<(PathBuf, String)> {
    found.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
    found.into_iter().map(|(p, d, _)| (p, d)).collect()
}

/// The last `keep` lines of one file and how many lines it has (streamed: a log can be gigabytes).
fn read_tail(path: &Path, keep: usize) -> std::io::Result<(Vec<(usize, String)>, usize)> {
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(std::fs::File::open(path)?);
    let mut buf: Vec<u8> = Vec::new();
    let mut number = 0usize;
    let mut kept: VecDeque<(usize, String)> = VecDeque::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        number += 1;
        while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
            buf.pop();
        }
        kept.push_back((number, String::from_utf8_lossy(&buf).into_owned()));
        if kept.len() > keep {
            kept.pop_front();
        }
    }
    Ok((kept.into_iter().collect(), number))
}

/// Every log file of `dir` (and, when it exists, the per-user logs folder of the game), newest first, with at most
/// `keep` lines read per file. Read errors go to `warnings`; they never stop the command.
pub fn collect(dir: &Path, keep: usize) -> (Report, Vec<String>) {
    let mut found: Vec<(PathBuf, String, Option<SystemTime>)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let error_log = dir.join("error.log");
    if error_log.is_file() {
        let modified = std::fs::metadata(&error_log).and_then(|m| m.modified()).ok();
        found.push((error_log, "error.log".into(), modified));
    }
    let mut walked = Vec::new();
    walk_files(dir, &|name| !SKIP.contains(&name) && !name.starts_with('.'), &|_, name| name.ends_with(".log"), &mut walked);
    for path in walked {
        let display = display_path(dir, &path);
        if found.iter().any(|(p, _, _)| p == &path) {
            continue;
        }
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        found.push((path, display, modified));
    }
    // A packed game (or a windowed crash) writes to the per-user folder, which is where `spark-crash.log` lives.
    // The folder is named after the save name (`game.toml`) when there is one, else after the game's folder.
    let user_logs = spark_project::manifest::Manifest::load(dir).ok().and_then(|manifest| {
        let title = manifest.display_title(dir);
        let game = manifest.save_name.as_deref().unwrap_or(&title);
        engine::paths::log_dir(game)
    });
    if let Some(logs) = user_logs.filter(|l| l.is_dir()) {
        let mut user = Vec::new();
        walk_files(&logs, &|_| false, &|_, name| name.ends_with(".log"), &mut user);
        for path in user {
            let display = plain_path(&path);
            if found.iter().any(|(p, _, _)| p == &path) {
                continue;
            }
            let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            found.push((path, display, modified));
        }
    }

    let mut report = Report { files: Vec::new(), lines: Vec::new(), total: 0 };
    for (path, display) in newest_first(found) {
        match read_tail(&path, keep) {
            Ok((lines, total)) => {
                report.total += total;
                report.lines.extend(lines.into_iter().map(|(line, text)| LogLine { file: display.clone(), line, text }));
                report.files.push(display);
            }
            Err(e) => warnings.push(format!("cannot read '{display}': {e}")),
        }
    }
    (report, warnings)
}

fn fail(json: bool, code: i32, msg: &str) -> i32 {
    if json {
        print_json(&json!({ "files": [], "lines": [], "exit_code": code, "code": crate::util::error_code(msg), "error": msg }));
    } else {
        eprintln!("spark logs: {msg}");
    }
    code
}

fn usage(json: bool, msg: &str) -> i32 {
    if json {
        print_json(&json!({ "files": [], "lines": [], "exit_code": EXIT_USAGE, "code": crate::util::error_code(msg), "error": msg }));
    } else {
        eprintln!("spark logs: {msg}\n{USAGE}");
    }
    EXIT_USAGE
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let tail = match take_value(&mut args, "--tail") {
        Ok(None) => DEFAULT_TAIL,
        Ok(Some(v)) => match v.parse::<usize>() {
            Ok(n) if n > 0 => n.min(MAX_TAIL),
            _ => return usage(json, &format!("--tail: expected a whole number above 0, got '{v}'")),
        },
        Err(e) => return usage(json, &e),
    };
    if let Some(a) = args.iter().find(|a| a.starts_with('-') && a.as_str() != "-") {
        return usage(json, &format!("unexpected option '{a}'"));
    }
    if let Some(more) = args.get(1) {
        return usage(json, &format!("unexpected argument '{more}'"));
    }
    let dir = PathBuf::from(args.first().map(String::as_str).unwrap_or("."));
    if !dir.is_dir() {
        return fail(
            json,
            EXIT_USAGE,
            &format!("SPK-1401: '{}' is not a game folder (pass the folder with main.luau; run the game first)", dir.display()),
        );
    }

    let (report, warnings) = collect(&dir, tail);
    let report = report.tail(tail);
    for w in &warnings {
        eprintln!("spark logs: {w}");
    }
    if json {
        print_json(&report.json(EXIT_OK));
        return EXIT_OK;
    }
    if report.files.is_empty() {
        println!(
            "spark logs: no .log files in {} (run the game first: `spark check .` inside the game folder, or `spark .`)",
            plain_path(&dir)
        );
        return EXIT_OK;
    }
    for l in &report.lines {
        println!("{}:{}: {}", l.file, l.line, l.text);
    }
    if report.lines.len() < report.total {
        eprintln!("spark logs: showing the last {} of {} lines (--tail N for more)", report.lines.len(), report.total);
    }
    EXIT_OK
}

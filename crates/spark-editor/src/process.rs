//! Child processes of the editor: the running game, checks, builds and targeted texture imports.
//!
//! Output is read on background threads and arrives as [`LogLine`]s; the UI drains them every frame.
//! The editor never runs the engine in-process: a crashing game cannot take the editor down, and the game
//! always runs exactly like it will for players.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

/// What a job does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// The game in a window, linked to the editor.
    Run,
    /// `spark check --json`: script errors without a window.
    Check,
    /// `spark assets --export-plan --json`: inspect the saved project without running it.
    ExportPlan,
    /// `spark build`: the player executable.
    Build,
    /// A single asset cache, using the saved project profile.
    Import,
    /// Starter files added by the editor itself, without a child process.
    Starter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
    /// Written by the editor itself ("game started", "exit code 1" ...).
    Editor,
}

/// One line of output.
#[derive(Clone, Debug)]
pub struct LogLine {
    pub level: Level,
    pub stream: Stream,
    pub job: JobKind,
    /// Workspace-local Check / Build invocation. Interleaved jobs keep separate logs.
    pub run: Option<u64>,
    pub text: String,
    /// Seconds since the editor started.
    pub time: f64,
    /// `file.luau:LINE` found in the text (click to open).
    pub location: Option<Location>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// As written in the message, usually relative to the game folder.
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Running,
    Exited(Option<i32>),
    Killed,
}

/// A running (or finished) child process.
pub struct Job {
    pub kind: JobKind,
    pub state: JobState,
    /// [`Job::poll`] has told about the kill.
    kill_reported: bool,
    child: Child,
    output: Receiver<Captured>,
    /// Whole stdout, for jobs that print a machine-readable result (`spark check --json`).
    stdout: String,
    keep_stdout: bool,
}

enum Captured {
    Line(Stream, String),
}

impl Job {
    /// Starts `exe args...` in `cwd`.
    pub fn spawn(kind: JobKind, exe: &Path, args: &[String], cwd: &Path) -> Result<Self, String> {
        Self::spawn_with_env(kind, exe, args, cwd, &[])
    }

    /// Like [`Job::spawn`] with extra environment variables (secrets go here, not into argv).
    pub fn spawn_with_env(kind: JobKind, exe: &Path, args: &[String], cwd: &Path, envs: &[(&str, &str)]) -> Result<Self, String> {
        let mut cmd = Command::new(exe);
        cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.envs(envs.iter().copied());
        // Colors / timestamps off: the console parses the plain env_logger format.
        cmd.env("RUST_LOG_STYLE", "never");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
        let (tx, rx) = mpsc::channel();
        if let Some(out) = child.stdout.take() {
            pipe(out, Stream::Stdout, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            pipe(err, Stream::Stderr, tx);
        }
        Ok(Self {
            kind,
            state: JobState::Running,
            kill_reported: false,
            child,
            output: rx,
            stdout: String::new(),
            keep_stdout: matches!(kind, JobKind::Check | JobKind::ExportPlan),
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn is_running(&self) -> bool {
        self.state == JobState::Running
    }

    /// New output lines + whether the process has just exited (or was killed). Call every frame.
    pub fn poll(&mut self, clock: &Instant) -> (Vec<LogLine>, Option<JobState>) {
        let mut lines = Vec::new();
        // The exit is looked at first: when the process has ended, everything it printed is read before it is reported (the
        // pipe threads may still be behind), or the result line of `spark check` would be missing.
        let mut finished = None;
        if self.state == JobState::Running
            && let Ok(Some(status)) = self.child.try_wait()
        {
            self.state = JobState::Exited(exit_code(status));
            finished = Some(self.state.clone());
        } else if self.state == JobState::Killed && !self.kill_reported {
            self.kill_reported = true;
            finished = Some(self.state.clone());
        }
        let captured: Vec<Captured> = if finished.is_some() {
            // Until both pipes are closed; a grandchild that keeps them open costs at most two seconds.
            let deadline = Instant::now() + std::time::Duration::from_secs(2);
            let mut all = Vec::new();
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                match self.output.recv_timeout(left) {
                    Ok(c) => all.push(c),
                    Err(_) => break,
                }
            }
            all
        } else {
            self.output.try_iter().collect()
        };
        for Captured::Line(stream, text) in captured {
            if self.keep_stdout && stream == Stream::Stdout {
                self.stdout.push_str(&text);
                self.stdout.push('\n');
                // Machine output (JSON) is not shown line by line.
                if self.kind == JobKind::ExportPlan || text.trim_start().starts_with('{') {
                    continue;
                }
            }
            lines.push(parse_line(self.kind, stream, &text, clock.elapsed().as_secs_f64()));
        }
        (lines, finished)
    }

    /// Everything the job printed to stdout so far (only kept for JSON jobs).
    pub fn stdout(&self) -> &str {
        &self.stdout
    }

    /// Kills the process (the game gets [`spark_devtools::EditorCommand::Quit`] first, see the session).
    pub fn kill(&mut self) {
        if self.state == JobState::Running {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.state = JobState::Killed;
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.kill();
    }
}

fn exit_code(status: ExitStatus) -> Option<i32> {
    status.code()
}

fn pipe<R: Read + Send + 'static>(reader: R, stream: Stream, tx: Sender<Captured>) {
    let _ = std::thread::Builder::new().name("spark-editor-pipe".into()).spawn(move || {
        let mut r = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                    if tx.send(Captured::Line(stream, text)).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

/// A line the editor writes itself.
pub fn editor_line(job: JobKind, level: Level, text: impl Into<String>, clock: &Instant) -> LogLine {
    let text = text.into();
    let location = find_location(&text);
    LogLine { level, stream: Stream::Editor, job, run: None, text, time: clock.elapsed().as_secs_f64(), location }
}

/// Understands env_logger lines (`[INFO ] text`, `[WARN  spark] text`) and Spark error lines.
pub fn parse_line(job: JobKind, stream: Stream, raw: &str, time: f64) -> LogLine {
    // Logger lines carry a tag. An untagged line on stderr is not a log record: a panic, a crash message or raw
    // output from a native library. It must not look like a plain Info line.
    let mut level = if stream == Stream::Stderr { Level::Warn } else { Level::Info };
    let mut tagged = false;
    let mut text = raw;
    if let Some(rest) = raw.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let tag = rest[..end].split_whitespace().next().unwrap_or("");
        let parsed = match tag {
            "TRACE" => Some(Level::Trace),
            "DEBUG" => Some(Level::Debug),
            "INFO" => Some(Level::Info),
            "WARN" => Some(Level::Warn),
            "ERROR" => Some(Level::Error),
            _ => None,
        };
        if let Some(l) = parsed {
            level = l;
            tagged = true;
            text = rest[end + 1..].trim_start();
        }
    }
    let lower = text.to_ascii_lowercase();
    let crash = !tagged && (lower.contains("panicked at") || lower.starts_with("fatal") || lower.contains("stack overflow"));
    let error_line = lower.starts_with("error") || lower.contains(": error:") || lower.starts_with("spark: ") && lower.contains("error");
    let build_failure = job == JobKind::Build
        && stream == Stream::Stderr
        && !tagged
        && lower.starts_with("spark build: ")
        && !lower.starts_with("spark build: warning:");
    if crash || build_failure || (level < Level::Warn && error_line) {
        level = Level::Error;
    } else if level < Level::Warn && lower.contains("warning:") {
        level = Level::Warn;
    }
    LogLine { level, stream, job, run: None, text: text.to_string(), time, location: find_location(text) }
}

/// First `something.luau:123` (or `.wgsl:`) in a message.
pub fn find_location(text: &str) -> Option<Location> {
    for ext in [".luau:", ".wgsl:", ".lua:"] {
        let mut from = 0;
        while let Some(i) = text[from..].find(ext).map(|i| i + from) {
            let after = &text[i + ext.len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(line) = digits.parse::<u32>() {
                // Walk back to the start of the file name.
                let start = text[..i]
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | '[' | '<' | ','))
                    .map(|(j, c)| j + c.len_utf8())
                    .unwrap_or(0);
                let file = text[start..i + ext.len() - 1].trim_start_matches("./").to_string();
                if !file.is_empty() {
                    return Some(Location { file, line });
                }
            }
            from = i + ext.len();
        }
    }
    None
}

/// The `spark` executable that runs games: the configured path, `$SPARK_EXE` (set by `spark editor`),
/// `spark` next to the editor, then `PATH`. Resolve it before moving the child to the game directory.
pub fn find_spark(configured: Option<&Path>) -> Option<PathBuf> {
    let name = if cfg!(windows) { "spark.exe" } else { "spark" };
    let candidates = configured
        .map(Path::to_path_buf)
        .into_iter()
        .chain(std::env::var_os("SPARK_EXE").map(PathBuf::from))
        .chain(std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(name))));
    let paths = std::env::var_os("PATH");
    let search = paths.iter().flat_map(std::env::split_paths).map(|dir| dir.join(name));
    candidates.chain(search).filter(|path| path.is_file()).find_map(|path| std::path::absolute(path).ok())
}

/// `spark check --json` result.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct CheckReport {
    pub ok: bool,
    #[serde(default)]
    pub errors: Vec<CheckProblem>,
    #[serde(default)]
    pub frames: u64,
    #[serde(default)]
    pub objects: u64,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct CheckProblem {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub file: String,
    pub line: Option<u32>,
    pub message: String,
}

impl CheckReport {
    /// One report is one revision. Preserve the raw lines in the console,
    /// but count each distinct location, code and diagnostic only once.
    pub fn diagnostics(&self) -> impl Iterator<Item = &CheckProblem> {
        let mut seen = std::collections::HashSet::new();
        self.errors.iter().filter(move |&e| seen.insert((e.file.trim_start_matches("./"), e.line, e.code.as_deref(), e.message.trim())))
    }

    /// Finds the JSON object in the captured stdout.
    pub fn parse(stdout: &str) -> Option<Self> {
        stdout.lines().rev().find_map(|l| serde_json::from_str(l.trim()).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_play_resolves_the_configured_file_before_changing_directory() {
        let local = Path::new("Cargo.toml");
        let selected = find_spark(Some(local)).unwrap();
        assert_eq!(selected, std::env::current_dir().unwrap().join(local));
    }

    #[test]
    fn parses_log_lines() {
        let l = parse_line(JobKind::Run, Stream::Stderr, "[WARN ] devtools: oops", 0.0);
        assert_eq!((l.level, l.text.as_str()), (Level::Warn, "devtools: oops"));
        let l = parse_line(JobKind::Run, Stream::Stderr, "[ERROR spark] src/player.luau:12: attempt to index nil", 0.0);
        assert_eq!(l.level, Level::Error);
        assert_eq!(l.location, Some(Location { file: "src/player.luau".into(), line: 12 }));
        let l = parse_line(JobKind::Run, Stream::Stdout, "hello", 0.0);
        assert_eq!((l.level, l.location), (Level::Info, None));
    }

    #[test]
    fn untagged_stderr_is_not_info() {
        let p = parse_line(JobKind::Run, Stream::Stderr, "thread 'main' panicked at src/lib.rs:5:9:", 0.0);
        assert_eq!(p.level, Level::Error);
        let w = parse_line(JobKind::Run, Stream::Stderr, "something odd on stderr", 0.0);
        assert_eq!(w.level, Level::Warn);
        let i = parse_line(JobKind::Run, Stream::Stdout, "hello", 0.0);
        assert_eq!(i.level, Level::Info);
        let t = parse_line(JobKind::Run, Stream::Stderr, "[INFO ] script loaded", 0.0);
        assert_eq!(t.level, Level::Info);
    }

    #[test]
    fn finds_locations() {
        assert_eq!(find_location("error in \"main.luau:3: x\"").unwrap().file, "main.luau");
        assert_eq!(
            find_location("./assets/shaders/water.wgsl:40:7 bad").unwrap(),
            Location { file: "assets/shaders/water.wgsl".into(), line: 40 }
        );
        assert_eq!(find_location("main.luau: no line"), None);
    }

    #[test]
    fn parses_check_report() {
        let out = "spark check: 1 error\n{\"ok\":false,\"errors\":[{\"file\":\"main.luau\",\"line\":3,\"message\":\"boom\"}],\"frames\":60,\"objects\":2}\n";
        let r = CheckReport::parse(out).unwrap();
        assert!(!r.ok);
        assert_eq!(r.errors[0].line, Some(3));
    }

    #[test]
    fn a_killed_job_is_reported_once() {
        let (exe, args) = if cfg!(windows) { ("cmd", ["/c", "ping -n 30 127.0.0.1"]) } else { ("sh", ["-c", "sleep 30"]) };
        let args = args.map(str::to_string);
        let mut job = Job::spawn(JobKind::Run, Path::new(exe), &args, &std::env::temp_dir()).unwrap();
        let clock = Instant::now();
        assert_eq!(job.poll(&clock).1, None);
        job.kill();
        assert_eq!(job.poll(&clock).1, Some(JobState::Killed));
        assert_eq!(job.poll(&clock).1, None);
    }

    #[test]
    fn the_last_line_is_read_before_the_exit_is_reported() {
        // A process that has already ended, and a pipe thread that is late with its last line (it happens when the
        // child exits right after printing).
        let (exe, args) = if cfg!(windows) { ("cmd", ["/c", "exit 0"]) } else { ("sh", ["-c", "exit 0"]) };
        let mut child = Command::new(exe).args(args).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let _ = child.wait();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let _ = tx.send(Captured::Line(Stream::Stdout, "{\"ok\":true}".into()));
        });
        let mut job = Job {
            kind: JobKind::Check,
            state: JobState::Running,
            kill_reported: false,
            child,
            output: rx,
            stdout: String::new(),
            keep_stdout: true,
        };
        let (_, finished) = job.poll(&Instant::now());
        assert_eq!(finished, Some(JobState::Exited(Some(0))));
        // The editor parses the report right when the exit is reported.
        assert!(job.stdout().contains("{\"ok\":true}"), "the report was not read yet");
    }
}

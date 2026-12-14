//! `spark replay`: record one headless run into a file and replay it byte-for-byte.
//!
//! A replay file is JSON that an agent can read, diff and edit:
//!
//! ```json
//! {
//!   "schema": "spark.replay",
//!   "version": 1,
//!   "engine": { "version": "1.0.0", "commit": null },
//!   "run": {
//!     "game": { "path": "tests/fixtures/games/beginner/03-physics", "absolute": "C:/.../tests/fixtures/games/beginner/03-physics" },
//!     "seed": 0, "frames": 40, "viewport": [320, 180], "fixed_dt": 0.016666668,
//!     "headless": true, "mute": true,
//!     "input": [ { "frame": 1, "event": "key", "name": "space", "down": true } ]
//!   },
//!   "expect": {
//!     "frames": 40,
//!     "state_hash": "sha256:...",
//!     "screenshot": { "sha256": "...", "width": 320, "height": 180, "bytes": 1234, "path": null }
//!   }
//! }
//! ```
//!
//! Everything that changes a frame is in `run`; `expect` is what the run produced. A replay re-runs the
//! same executable with the same seed, the same input script (written from `run.input`, never read from a
//! keyboard or a device), the same viewport and the same fixed step, then compares `expect` with what it
//! just observed. Nothing in that path reads the wall clock or an unseeded RNG: the child always runs
//! `--headless --mute`, and `run.input` is the only input.
//!
//! ## The state hash
//!
//! `state_hash` is the SHA-256 of `state_text` below: a canonical text projection of the state that
//! `spark inspect --json` already exposes, so the hash describes exactly what an agent can read. Numbers
//! are quantized to 4 decimals (the dump's own precision), `-0` becomes `0`, null is `-`, and the objects
//! and the UI widgets are sorted by their canonical line, so the hash does not depend on the process, the
//! machine or the insertion order of two identical objects. Excluded on purpose: the runtime
//! `id`/`parent`/`mesh` handles (slot indices differ between runs), `time.fps` (wall clock),
//! `physics.recent_collisions` (a bounded event tail, not state) and the resource byte totals.
//!
//! ## Exit codes
//!
//! `0` the replay reproduced the file, `1` it did not, `2` the file or the arguments are not usable. A file
//! that is not a replay, or one written by a different schema version, is reported with a stable
//! `error.code` (`not_a_replay`, `unsupported_version`, `invalid_replay`, `replay_game_missing`) and exit
//! code 2, never a panic.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::util::*;

/// The `schema` field of a replay file.
pub const SCHEMA: &str = "spark.replay";
/// The format version this build reads and writes.
pub const VERSION: u64 = 1;

const RECORD_USAGE: &str = "usage: spark replay record path/to/game --out FILE [--frames N] [--seed N] [--size WxH] [--fixed-dt S] [--input FILE] [--screenshot FILE] [--json]";
const VERIFY_USAGE: &str = "usage: spark replay verify FILE [--game DIR] [--screenshot FILE] [--tolerance T] [--max-bad F] [--json]";
const REPLAY_USAGE: &str = "usage: spark replay record|verify ...   (record: --out FILE; verify: FILE)   [--json]";

/// What `--record` parsed: game, output file, seed, frames, viewport, fixed step, events, reference PNG.
type RecordOptions = (String, PathBuf, u64, u32, (u32, u32), f64, Vec<InputEvent>, Option<PathBuf>);
/// What `verify` parsed: file, game override, screenshot output, tolerance, max bad fraction.
type VerifyOptions = (PathBuf, Option<PathBuf>, Option<PathBuf>, Option<f64>, f64);

/// Why a replay file (or a replay argument) is unusable. `code` is stable; an agent branches on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayError {
    pub code: &'static str,
    pub message: String,
}

impl ReplayError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// One scripted input event of a run, in the same vocabulary as an `--input` script.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Key { name: String, down: bool },
    Button { name: String, down: bool },
    Mouse { x: f64, y: f64 },
    Wheel { amount: f64 },
    Text(String),
}

/// An event and the frame it is applied before (frame numbers start at 1, like `time.frame`).
#[derive(Debug, Clone, PartialEq)]
pub struct InputEvent {
    pub frame: u64,
    pub event: Event,
}

/// What produced the run: enough to start the exact same one again.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// The game path as the recorder resolved it (a game folder; portable when given relative to the repo).
    pub game: String,
    /// The absolute path at record time, used only when `game` no longer resolves.
    pub absolute: Option<String>,
    pub seed: u64,
    /// The requested frame limit (`--frames`).
    pub frames: u32,
    pub viewport: (u32, u32),
    /// The fixed simulation step in seconds, passed to the child explicitly so a change of the engine default
    /// cannot silently change an old replay.
    pub fixed_dt: f64,
    pub input: Vec<InputEvent>,
}

/// The picture a run produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    /// Where the reference PNG was kept, when the recorder asked for it (`--screenshot`). Only used as a
    /// fallback for a pixel comparison; absent means the file has the hash only.
    pub path: Option<String>,
}

/// A whole replay artifact.
#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    pub engine_version: String,
    pub commit: Option<String>,
    pub run: Run,
    /// Frames that actually ran (a game may quit() before the limit).
    pub frames: u32,
    pub state_hash: String,
    pub shot: Option<Shot>,
}

// ---------------------------------------------------------------------------------------------------------------
// Input events: the `--input` grammar, in both directions.
// ---------------------------------------------------------------------------------------------------------------

impl Event {
    /// One line of an `--input` script (the same text the engine parses).
    pub fn script_line(&self, frame: u64) -> String {
        match self {
            Event::Key { name, down } => format!("{frame} key {} {name}", if *down { "down" } else { "up" }),
            Event::Button { name, down } => format!("{frame} button {} {name}", if *down { "down" } else { "up" }),
            Event::Mouse { x, y } => format!("{frame} mouse {x} {y}"),
            Event::Wheel { amount } => format!("{frame} wheel {amount}"),
            Event::Text(text) => format!("{frame} text {text}"),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Event::Key { name, down } => json!({ "event": "key", "name": name, "down": down }),
            Event::Button { name, down } => json!({ "event": "button", "name": name, "down": down }),
            Event::Mouse { x, y } => json!({ "event": "mouse", "x": x, "y": y }),
            Event::Wheel { amount } => json!({ "event": "wheel", "amount": amount }),
            Event::Text(text) => json!({ "event": "text", "text": text }),
        }
    }

    fn from_json(v: &Value, at: usize) -> Result<Event, ReplayError> {
        let bag = format!("run.input[{at}]");
        let kind = v
            .get("event")
            .and_then(Value::as_str)
            .ok_or_else(|| ReplayError::new("invalid_replay", format!("{bag}: missing \"event\" (key, button, mouse, wheel or text)")))?;
        let down = || -> Result<bool, ReplayError> {
            v.get("down")
                .and_then(Value::as_bool)
                .ok_or_else(|| ReplayError::new("invalid_replay", format!("{bag}: missing \"down\" (true = pressed)")))
        };
        let name = || -> Result<String, ReplayError> {
            v.get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| ReplayError::new("invalid_replay", format!("{bag}: missing \"name\"")))
        };
        let number = |key: &str| -> Result<f64, ReplayError> {
            v.get(key)
                .and_then(Value::as_f64)
                .ok_or_else(|| ReplayError::new("invalid_replay", format!("{bag}: missing \"{key}\" (a number)")))
        };
        Ok(match kind {
            "key" => Event::Key { name: name()?, down: down()? },
            "button" | "mouse_button" => Event::Button { name: name()?, down: down()? },
            "mouse" | "move" => Event::Mouse { x: number("x")?, y: number("y")? },
            "wheel" => Event::Wheel { amount: number("amount")? },
            "text" => Event::Text(
                v.get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| ReplayError::new("invalid_replay", format!("{bag}: missing \"text\"")))?,
            ),
            other => {
                return Err(ReplayError::new(
                    "invalid_replay",
                    format!("{bag}: unknown event '{other}' (key, button, mouse, wheel or text)"),
                ));
            }
        })
    }
}

/// Parses an `--input` script into events: `FRAME key|button DOWN|UP NAME`, `FRAME mouse X Y`,
/// `FRAME wheel AMOUNT`, `FRAME text STRING`, `#` comments. Events are sorted by frame, as the engine does.
pub fn parse_input_script(src: &str) -> Result<Vec<InputEvent>, String> {
    let mut out = Vec::new();
    for (n, line) in src.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let err = |m: &str| format!("--input line {}: {m}: '{line}'", n + 1);
        let mut parts = line.split_whitespace();
        let frame: u64 = parts.next().and_then(|f| f.parse().ok()).ok_or_else(|| err("expected a frame number first"))?;
        let kind = parts.next().ok_or_else(|| err("missing event"))?;
        let rest: Vec<&str> = parts.collect();
        let down = |s: Option<&&str>| match s.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("down" | "press") => Ok(true),
            Some("up" | "release") => Ok(false),
            _ => Err(err("expected down / up")),
        };
        let event = match kind {
            "key" => Event::Key { name: rest.get(1).ok_or_else(|| err("missing key name"))?.to_string(), down: down(rest.first())? },
            "mouse_button" | "button" => {
                Event::Button { name: rest.get(1).ok_or_else(|| err("missing mouse button name"))?.to_string(), down: down(rest.first())? }
            }
            "mouse" | "move" => {
                let x = rest.first().and_then(|v| v.parse().ok()).ok_or_else(|| err("expected X Y"))?;
                let y = rest.get(1).and_then(|v| v.parse().ok()).ok_or_else(|| err("expected X Y"))?;
                Event::Mouse { x, y }
            }
            "wheel" => Event::Wheel { amount: rest.first().and_then(|v| v.parse().ok()).ok_or_else(|| err("expected an amount"))? },
            "text" => Event::Text(rest.join(" ")),
            _ => return Err(err("unknown event (key, button, mouse, wheel, text)")),
        };
        out.push(InputEvent { frame, event });
    }
    out.sort_by_key(|e| e.frame);
    Ok(out)
}

/// The `--input` script text of a recorded event list (the inverse of the parser above).
pub fn input_script(events: &[InputEvent]) -> String {
    let mut out = String::new();
    for e in events {
        out.push_str(&e.event.script_line(e.frame));
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// The state hash.
// ---------------------------------------------------------------------------------------------------------------

fn get_path(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}

fn push_line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('\t');
    out.push_str(value);
    out.push('\n');
}

/// Canonical text of the state of one `spark inspect --json` scene: the input of `state_hash`.
///
/// Read this as the definition of the hash. Every line is `kind<TAB>value...`; floats are quantized to 4
/// decimals with `-0` folded to `0`, null prints as `-`, and strings escape a backslash and newlines.
/// Object and UI lines are sorted, so their order in the dump does not matter. The runtime handles `id`,
/// `parent` and `mesh` are not part of the state, and neither are `time.fps` (wall clock) or the collision
/// event tail.
pub fn state_text(scene: &Value) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("spark.state/1\n");
    let get = |path: &str| scene.pointer(path).cloned().unwrap_or(Value::Null);

    push_line(&mut out, "camera.position", &vec_q(scene.pointer("/camera/position")));
    push_line(&mut out, "camera.forward", &vec_q(scene.pointer("/camera/forward")));
    push_line(&mut out, "camera.fov", &num_q(&get("/camera/fov")));
    push_line(&mut out, "camera.ortho", &num_q(&get("/camera/ortho")));

    let mut objects: Vec<String> = Vec::new();
    for o in scene.get("objects").and_then(Value::as_array).into_iter().flatten() {
        objects.push(object_line(o));
    }
    objects.sort();
    push_line(&mut out, "objects", &objects.len().to_string());
    for line in &objects {
        out.push_str(line);
        out.push('\n');
    }

    push_line(&mut out, "time.frame", &int_q(&get("/time/frame")));
    push_line(&mut out, "time.elapsed", &num_q(&get("/time/elapsed")));
    push_line(&mut out, "time.fixed_dt", &num_q(&get("/time/fixed_dt")));
    push_line(&mut out, "time.scale", &num_q(&get("/time/scale")));

    for system in ["physics", "physics2d"] {
        push_line(&mut out, &format!("{system}.enabled"), &num_q(&get(&format!("/{system}/enabled"))));
        push_line(&mut out, &format!("{system}.gravity"), &vec_q(scene.pointer(&format!("/{system}/gravity"))));
        push_line(&mut out, &format!("{system}.bodies"), &int_q(&get(&format!("/{system}/bodies"))));
    }

    let mut widgets: Vec<String> = Vec::new();
    for w in scene.get("ui").and_then(Value::as_array).into_iter().flatten() {
        widgets.push(format!(
            "ui\t{}\t{}\t{},{},{},{}\t{}",
            text_v(&get_path(w, "name")),
            text_v(&get_path(w, "kind")),
            num_q(&get_path(w, "x")),
            num_q(&get_path(w, "y")),
            num_q(&get_path(w, "w")),
            num_q(&get_path(w, "h")),
            text_v(&get_path(w, "text"))
        ));
    }
    widgets.sort();
    push_line(&mut out, "ui", &widgets.len().to_string());
    for line in &widgets {
        out.push_str(line);
        out.push('\n');
    }

    for key in ["meshes", "textures", "cubemaps", "shaders"] {
        push_line(&mut out, &format!("resources.{key}"), &int_q(&get(&format!("/resources/{key}"))));
    }
    out
}

fn object_line(o: &Value) -> String {
    let name = o.get("name").and_then(Value::as_str).unwrap_or("");
    let identity = match o.get("node_id").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        Some(node) => format!("node:{node}"),
        None if name.is_empty() => "name:".to_string(),
        None => format!("name:{name}"),
    };
    let body = |key: &str| match o.get(key) {
        Some(b) if !b.is_null() => {
            format!("{},{}", b.get("kind").and_then(Value::as_str).unwrap_or("?"), vec_q(b.get("velocity")))
        }
        _ => "-".to_string(),
    };
    let bounds = match o.get("bounds") {
        Some(b) if !b.is_null() => {
            let a = b.as_array().cloned().unwrap_or_default();
            format!("{}-{}", vec_q(a.first()), vec_q(a.get(1)))
        }
        _ => "-".to_string(),
    };
    let mut tags: Vec<String> =
        o.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(text_q).collect();
    tags.sort();
    format!(
        "object\t{identity}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{bounds}\t{}\t{}\t{}\t{}",
        vec_q(o.get("position")),
        vec_q(o.get("world_position")),
        vec_q(o.get("rotation_deg")),
        vec_q(o.get("scale")),
        num_q(&get_path(o, "visible")),
        num_q(&get_path(o, "in_view")),
        num_q(&get_path(o, "light")),
        body("body"),
        body("body2d"),
        tags.join(","),
        text_v(&get_path(o, "script")),
    )
}

/// One number, quantized to the 4 decimals the dump prints and printed canonically (`-0` is `0`).
fn num_q(v: &Value) -> String {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.is_finite() => {
                let r = (f * 10_000.0).round() / 10_000.0;
                let r = if r == 0.0 { 0.0 } else { r };
                format!("{r:.4}")
            }
            _ => "nan".to_string(),
        },
        Value::Bool(b) => b.to_string(),
        Value::String(s) => text_q(s),
        _ => "-".to_string(),
    }
}

/// A whole number without a fractional part (`40`, not `40.0000`).
fn int_q(v: &Value) -> String {
    match v.as_u64() {
        Some(i) => i.to_string(),
        None => num_q(v),
    }
}

fn vec_q(v: Option<&Value>) -> String {
    match v.and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a.iter().map(num_q).collect::<Vec<_>>().join(","),
        _ => "-".to_string(),
    }
}

fn text_v(v: &Value) -> String {
    match v {
        Value::String(s) => text_q(s),
        Value::Null => String::new(),
        other => text_q(&other.to_string()),
    }
}

fn text_q(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// SHA-256 of `state_text`, as `sha256:<hex>`.
pub fn state_hash(scene: &Value) -> String {
    let mut hash = engine::sha256::Sha256::new();
    hash.update(state_text(scene).as_bytes());
    format!("sha256:{}", engine::sha256::hex(&hash.finalize()))
}

/// SHA-256 of some bytes, as `sha256:<hex>`.
fn bytes_hash(bytes: &[u8]) -> String {
    let mut hash = engine::sha256::Sha256::new();
    hash.update(bytes);
    format!("sha256:{}", engine::sha256::hex(&hash.finalize()))
}

/// The frame a scene dump reports, or `0` when it has no clock.
pub fn frames_of(scene: &Value) -> u32 {
    scene.pointer("/time/frame").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32
}

/// The engine's default fixed step (1/60 s), in the precision the file stores.
pub fn default_fixed_dt() -> f64 {
    stored_dt(f64::from(1.0f32 / 60.0))
}

/// The step as it is stored: 9 decimals, the precision at which every f32 step round-trips exactly.
fn stored_dt(dt: f64) -> f64 {
    (dt * 1e9).round() / 1e9
}

/// The `--fixed-dt` text of a value. The recorder and the replayer pass the same text, so a replay never
/// depends on the engine's default step.
fn dt_text(dt: f64) -> String {
    format!("{:.9}", dt)
}

impl Replay {
    /// The JSON an agent reads and the artifact on disk (keys sorted by the writer, so the bytes are stable).
    pub fn to_json(&self) -> Value {
        json!({
            "schema": SCHEMA,
            "version": VERSION,
            "engine": { "version": self.engine_version, "commit": self.commit },
            "run": {
                "game": { "path": self.run.game, "absolute": self.run.absolute },
                "seed": self.run.seed,
                "frames": self.run.frames,
                "viewport": [self.run.viewport.0, self.run.viewport.1],
                "fixed_dt": stored_dt(self.run.fixed_dt),
                "headless": true,
                "mute": true,
                "input": self.run.input.iter().map(|e| {
                    let mut v = e.event.to_json();
                    v["frame"] = json!(e.frame);
                    v
                }).collect::<Vec<_>>(),
            },
            "expect": {
                "frames": self.frames,
                "state_hash": self.state_hash,
                "screenshot": match &self.shot {
                    Some(s) => json!({
                        "sha256": s.sha256, "width": s.width, "height": s.height,
                        "bytes": s.bytes, "path": s.path,
                    }),
                    None => Value::Null,
                },
            },
        })
    }

    /// The artifact text.
    pub fn to_text(&self) -> String {
        let mut text = serde_json::to_string_pretty(&self.to_json()).unwrap_or_else(|_| "{}".into());
        text.push('\n');
        text
    }

    /// Reads an artifact. A file that is not one, or one from another format version, is a coded error.
    pub fn parse(text: &str) -> Result<Replay, ReplayError> {
        let v: Value =
            serde_json::from_str(text).map_err(|e| ReplayError::new("not_a_replay", format!("this is not a replay file: {e}")))?;
        if v.get("schema").and_then(Value::as_str) != Some(SCHEMA) {
            return Err(ReplayError::new(
                "not_a_replay",
                format!("this is not a replay file: it has no \"schema\": \"{SCHEMA}\" (record one with `spark replay record`)"),
            ));
        }
        let version = v
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| ReplayError::new("invalid_replay", "version: missing (a whole number)"))?;
        if version != VERSION {
            return Err(ReplayError::new(
                "unsupported_version",
                format!("replay version {version} is not supported by this Spark (it reads version {VERSION})"),
            ));
        }
        let engine = v.get("engine").cloned().unwrap_or(Value::Null);
        let run = v.get("run").ok_or_else(|| ReplayError::new("invalid_replay", "run: missing (seed, frames, viewport, input)"))?;
        let expect = v.get("expect").ok_or_else(|| ReplayError::new("invalid_replay", "expect: missing (frames, state_hash)"))?;
        let game = run
            .pointer("/game/path")
            .and_then(Value::as_str)
            .ok_or_else(|| ReplayError::new("invalid_replay", "run.game.path: missing"))?
            .to_string();
        let viewport = run
            .get("viewport")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 2)
            .map(|a| (a[0].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32, a[1].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .ok_or_else(|| ReplayError::new("invalid_replay", "run.viewport: expected [width, height] above 0"))?;
        let mut input = Vec::new();
        for (i, e) in run.get("input").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let frame = e
                .get("frame")
                .and_then(Value::as_u64)
                .ok_or_else(|| ReplayError::new("invalid_replay", format!("run.input[{i}]: missing \"frame\" (a whole number)")))?;
            input.push(InputEvent { frame, event: Event::from_json(e, i)? });
        }
        input.sort_by_key(|e| e.frame);
        let shot = match expect.get("screenshot") {
            Some(s) if !s.is_null() => {
                let sha = s
                    .get("sha256")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ReplayError::new("invalid_replay", "expect.screenshot.sha256: missing"))?;
                Some(Shot {
                    sha256: sha.to_string(),
                    width: s.get("width").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32,
                    height: s.get("height").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32,
                    bytes: s.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                    path: s.get("path").and_then(Value::as_str).map(str::to_string),
                })
            }
            _ => None,
        };
        Ok(Replay {
            engine_version: engine.get("version").and_then(Value::as_str).unwrap_or("unknown").to_string(),
            commit: engine.get("commit").and_then(Value::as_str).map(str::to_string),
            run: Run {
                game,
                absolute: run.pointer("/game/absolute").and_then(Value::as_str).map(str::to_string),
                seed: run
                    .get("seed")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| ReplayError::new("invalid_replay", "run.seed: missing (a whole number)"))?,
                frames: run
                    .get("frames")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| ReplayError::new("invalid_replay", "run.frames: missing (a whole number)"))?
                    .min(u32::MAX as u64) as u32,
                viewport,
                fixed_dt: stored_dt(run.get("fixed_dt").and_then(Value::as_f64).unwrap_or_else(default_fixed_dt)),
                input,
            },
            frames: expect
                .get("frames")
                .and_then(Value::as_u64)
                .ok_or_else(|| ReplayError::new("invalid_replay", "expect.frames: missing (a whole number)"))?
                .min(u32::MAX as u64) as u32,
            state_hash: expect
                .get("state_hash")
                .and_then(Value::as_str)
                .ok_or_else(|| ReplayError::new("invalid_replay", "expect.state_hash: missing"))?
                .to_string(),
            shot,
        })
    }

    /// Writes the artifact, creating its folder.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create '{}': {e}", parent.display()))?;
        }
        std::fs::write(path, self.to_text()).map_err(|e| format!("cannot write '{}': {e}", path.display()))
    }
}

/// Reads an artifact from disk.
pub fn read(path: &Path) -> Result<Replay, ReplayError> {
    let text =
        std::fs::read_to_string(path).map_err(|e| ReplayError::new("not_a_replay", format!("cannot read '{}': {e}", path.display())))?;
    Replay::parse(&text)
}

// ---------------------------------------------------------------------------------------------------------------
// Running the game.
// ---------------------------------------------------------------------------------------------------------------

/// The scene and the picture one child run produced.
struct Observed {
    scene: Value,
    shot: Option<Vec<u8>>,
}

/// A file that must stay on disk until the child has read it.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl TempFile {
    fn new(suffix: &str, bytes: &[u8]) -> Result<Self, String> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let n = SERIAL.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("spark-replay-{}-{n}{suffix}", std::process::id()));
        std::fs::write(&path, bytes).map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

/// The child command of a replay: headless, muted, explicit seed, explicit fixed step, scripted input only.
fn child_args(run: &Run, game: &Path, shot: Option<&Path>, input: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = vec![
        plain_path(game),
        "--headless".into(),
        "--mute".into(),
        "--frames".into(),
        run.frames.to_string(),
        "--size".into(),
        format!("{}x{}", run.viewport.0, run.viewport.1),
        "--fixed-dt".into(),
        dt_text(run.fixed_dt),
        "--seed".into(),
        run.seed.to_string(),
        "--dump-scene-json".into(),
        "-".into(),
    ];
    if let Some(input) = input {
        args.push("--input".into());
        args.push(plain_path(input));
    }
    if let Some(shot) = shot {
        args.push("--screenshot".into());
        args.push(plain_path(shot));
    }
    args
}

/// Runs the recorded child and returns its scene dump and picture.
fn observe(run: &Run, game: &Path, shot: Option<&Path>) -> Result<Observed, String> {
    let script = if run.input.is_empty() { None } else { Some(TempFile::new(".input", input_script(&run.input).as_bytes())?) };
    let args = child_args(run, game, shot, script.as_ref().map(TempFile::path));
    let child = run_self(&args, None)?;
    if child.code != 0 {
        return Err(format!("the game did not run (exit {}):\n{}", child.code, tail(&child.stderr, 25)));
    }
    let scene = child
        .stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .and_then(|l| serde_json::from_str::<Value>(l).ok())
        .ok_or_else(|| format!("the game printed no scene dump:\n{}", tail(&child.stderr, 20)))?;
    let shot = match shot {
        Some(path) => Some(std::fs::read(path).map_err(|e| format!("the game saved no screenshot at '{}': {e}", path.display()))?),
        None => None,
    };
    Ok(Observed { scene, shot })
}

/// The folder of a game argument (a `.luau` file means its folder), canonical when possible.
fn game_folder(arg: &str) -> PathBuf {
    let p = PathBuf::from(arg);
    let dir = if p.is_file() {
        p.parent().map(Path::to_path_buf).filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from("."))
    } else {
        p
    };
    dir.canonicalize().unwrap_or(dir)
}

fn fixed_dt_arg(args: &mut Vec<String>) -> Result<f64, String> {
    match take_value(args, "--fixed-dt")? {
        None => Ok(default_fixed_dt()),
        Some(v) => {
            let dt: f64 = v.parse().map_err(|_| format!("--fixed-dt: expected seconds, e.g. 0.0166667, got '{v}'"))?;
            if !(0.0001..=1.0).contains(&dt) {
                return Err(format!("--fixed-dt: expected 0.0001 to 1 seconds, got {dt}"));
            }
            Ok(dt)
        }
    }
}

fn size_arg(args: &mut Vec<String>) -> Result<(u32, u32), String> {
    let size = take_value(args, "--size")?.unwrap_or_else(|| "1280x720".into());
    let Some((w, h)) = size.split_once(['x', 'X']) else {
        return Err(format!("--size: expected WIDTHxHEIGHT, e.g. 1280x720, got '{size}'"));
    };
    let parse = |s: &str| s.parse::<u32>().ok().filter(|n| *n > 0);
    match (parse(w), parse(h)) {
        (Some(w), Some(h)) => Ok((w, h)),
        _ => Err(format!("--size: expected WIDTHxHEIGHT above 0, e.g. 1280x720, got '{size}'")),
    }
}

/// `--seed N`, defaulting to 0 (the same default a headless run uses).
fn seed_arg(args: &mut Vec<String>) -> Result<u64, String> {
    match take_value(args, "--seed")? {
        None => Ok(0),
        Some(v) => v.parse().map_err(|_| format!("--seed: expected a whole number, e.g. --seed 42, got '{v}'")),
    }
}

fn frames_arg(args: &mut Vec<String>) -> Result<u32, String> {
    match take_value(args, "--frames")? {
        None => Ok(60),
        Some(v) => v.parse::<u32>().map_err(|_| format!("--frames: expected a whole number, got '{v}'")),
    }
}

fn fraction_arg(args: &mut Vec<String>, name: &str, default: f64) -> Result<f64, String> {
    match take_value(args, name)? {
        None => Ok(default),
        Some(v) => v
            .parse::<f64>()
            .ok()
            .filter(|f| (0.0..=1.0).contains(f))
            .ok_or_else(|| format!("{name}: expected a number from 0 to 1, got '{v}'")),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Commands.
// ---------------------------------------------------------------------------------------------------------------

/// `spark replay`: `record` writes an artifact, `verify` (or a bare path) checks one.
pub fn run(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let json = take_flag(&mut args, "--json");
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{REPLAY_USAGE}");
        return EXIT_OK;
    }
    match args.first().map(String::as_str) {
        Some("record") => record(&mut args[1..].to_vec(), json),
        Some("verify") => verify(&mut args[1..].to_vec(), json),
        _ => verify(&mut args, json),
    }
}

fn record(args: &mut Vec<String>, json: bool) -> i32 {
    let fail = |code: i32, message: &str| -> i32 {
        if json {
            print_json(
                &json!({ "command": "replay", "verb": "record", "ok": false, "exit_code": code, "code": crate::util::error_code(message), "error": message }),
            );
        } else {
            eprintln!("spark replay record: {message}");
        }
        code
    };
    let parsed = (|| -> Result<RecordOptions, String> {
        let out = take_value(args, "--out")?.ok_or("--out FILE is required: that is where the replay file goes")?;
        let frames = frames_arg(args)?;
        let seed = seed_arg(args)?;
        let viewport = size_arg(args)?;
        let fixed_dt = fixed_dt_arg(args)?;
        let input = match take_value(args, "--input")? {
            None => Vec::new(),
            Some(path) => {
                let text = std::fs::read_to_string(&path).map_err(|e| format!("--input {path}: {e}"))?;
                parse_input_script(&text)?
            }
        };
        let shot = take_value(args, "--screenshot")?;
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unexpected option '{a}'"));
        }
        let Some(game) = args.first().cloned() else {
            return Err(RECORD_USAGE.to_string());
        };
        Ok((game, PathBuf::from(out), seed, frames.max(1), viewport, fixed_dt, input, shot.map(PathBuf::from)))
    })();
    let (game, out, seed, frames, viewport, fixed_dt, input, keep_shot) = match parsed {
        Ok(v) => v,
        Err(e) => return fail(EXIT_USAGE, &e),
    };
    let folder = game_folder(&game);
    let run = Run { game: plain_path(&folder), absolute: Some(plain_path(&folder)), seed, frames, viewport, fixed_dt, input };
    let temp_shot = match &keep_shot {
        Some(p) => {
            if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty())
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                return fail(EXIT_USAGE, &format!("cannot create '{}': {e}", parent.display()));
            }
            p.clone()
        }
        None => std::env::temp_dir().join(format!("spark-replay-{}-shot.png", std::process::id())),
    };
    let observed = match observe(&run, &folder, Some(&temp_shot)) {
        Ok(v) => v,
        Err(e) => {
            if keep_shot.is_none() {
                let _ = std::fs::remove_file(&temp_shot);
            }
            return fail(EXIT_FAILED, &e);
        }
    };
    let shot_bytes = observed.shot.clone().unwrap_or_default();
    let dimensions = image::image_dimensions(&temp_shot).unwrap_or(viewport);
    if keep_shot.is_none() {
        let _ = std::fs::remove_file(&temp_shot);
    }
    let replay = Replay {
        engine_version: engine::VERSION.to_string(),
        commit: commit_hint(&folder),
        run,
        frames: frames_of(&observed.scene),
        state_hash: state_hash(&observed.scene),
        shot: Some(Shot {
            sha256: bytes_hash(&shot_bytes),
            width: dimensions.0,
            height: dimensions.1,
            bytes: shot_bytes.len() as u64,
            path: keep_shot.as_ref().map(|p| plain_path(p)),
        }),
    };
    if let Err(e) = replay.write(&out) {
        return fail(EXIT_USAGE, &e);
    }
    if json {
        print_json(&json!({
            "command": "replay", "verb": "record", "ok": true, "exit_code": EXIT_OK,
            "file": plain_path(&out),
            "replay": replay.to_json(),
        }));
    } else {
        println!(
            "spark replay: recorded {} ({}, seed {}) -> {}",
            plain_path(&folder),
            describe_run(&replay.run),
            replay.run.seed,
            plain_path(&out)
        );
        println!("  {}", describe_expect(&replay));
    }
    EXIT_OK
}

fn verify(args: &mut Vec<String>, json: bool) -> i32 {
    let fail = |code: i32, error: &ReplayError| -> i32 {
        if json {
            print_json(&json!({
                "command": "replay", "verb": "verify", "ok": false, "exit_code": code,
                "error": error.message, "code": error.code,
            }));
        } else {
            eprintln!("spark replay: {}", error.message);
        }
        code
    };
    let parsed = (|| -> Result<VerifyOptions, String> {
        let game = take_value(args, "--game")?;
        let shot = take_value(args, "--screenshot")?;
        let tolerance = match take_value(args, "--tolerance")? {
            None => None,
            Some(v) => Some(
                v.parse::<f64>()
                    .ok()
                    .filter(|f| (0.0..=1.0).contains(f))
                    .ok_or_else(|| format!("--tolerance: expected a number from 0 to 1, got '{v}'"))?,
            ),
        };
        let max_bad = fraction_arg(args, "--max-bad", 0.02)?;
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unexpected option '{a}'"));
        }
        let Some(file) = args.first() else {
            return Err(VERIFY_USAGE.to_string());
        };
        Ok((PathBuf::from(file), game.map(PathBuf::from), shot.map(PathBuf::from), tolerance, max_bad))
    })();
    let (file, game_override, shot_out, tolerance, max_bad) = match parsed {
        Ok(v) => v,
        Err(e) => {
            if json {
                print_json(&json!({
                    "command": "replay", "verb": "verify", "ok": false, "exit_code": EXIT_USAGE,
                    "error": e, "code": "bad_usage",
                }));
            } else {
                eprintln!("spark replay verify: {e}");
            }
            return EXIT_USAGE;
        }
    };
    let replay = match read(&file) {
        Ok(v) => v,
        Err(e) => return fail(EXIT_USAGE, &e),
    };
    // The file names the engine version that made it. A different build may still reproduce, but the caller has
    // to know that the comparison is not the one the artifact promises, so this fails instead of guessing.
    let build = engine::VERSION.to_string();
    if replay.engine_version != build {
        let error = ReplayError::new(
            "engine_version_mismatch",
            format!(
                "this replay was recorded by Spark {} and this build is {build}: re-record it with this build, or verify it with the build that wrote it",
                replay.engine_version
            ),
        );
        return fail(EXIT_FAILED, &error);
    }
    let folder = match resolve_game(&replay.run, game_override.as_deref()) {
        Ok(v) => v,
        Err(e) => return fail(EXIT_USAGE, &e),
    };
    let observed_shot = match &shot_out {
        Some(p) => {
            if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty())
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                return fail(EXIT_USAGE, &ReplayError::new("bad_usage", format!("cannot create '{}': {e}", parent.display())));
            }
            p.clone()
        }
        None => std::env::temp_dir().join(format!("spark-replay-{}-verify.png", std::process::id())),
    };
    let observed = match observe(&replay.run, &folder, Some(&observed_shot)) {
        Ok(v) => v,
        Err(e) => {
            if shot_out.is_none() {
                let _ = std::fs::remove_file(&observed_shot);
            }
            return fail(EXIT_FAILED, &ReplayError::new("replay_failed", e));
        }
    };
    let frames = frames_of(&observed.scene);
    let state = state_hash(&observed.scene);
    let image = observed.shot.clone().unwrap_or_default();
    let image_hash = bytes_hash(&image);
    let mut differences: Vec<String> = Vec::new();
    if frames != replay.frames {
        differences.push(format!("frames: expected {}, got {frames}", replay.frames));
    }
    if state != replay.state_hash {
        differences.push(format!("state: expected {}, got {state}", replay.state_hash));
    }
    let mut image_verdict = "not-recorded";
    if let Some(expected) = &replay.shot {
        if image_hash == expected.sha256 {
            image_verdict = "identical";
        } else {
            let reference = expected.path.as_ref().map(PathBuf::from).filter(|p| p.is_file());
            match (&reference, tolerance) {
                (Some(path), Some(tolerance)) => match pixel_diff(&image, path) {
                    Ok((mean, bad)) => {
                        if mean <= tolerance && bad <= max_bad {
                            image_verdict = "within-tolerance";
                        } else {
                            image_verdict = "different";
                            differences.push(format!(
                                "image: expected {}, got {image_hash} (mean error {mean:.4} > {tolerance}, {:.2}% of pixels differ > {:.0}%)",
                                expected.sha256,
                                bad * 100.0,
                                max_bad * 100.0
                            ));
                        }
                    }
                    Err(e) => {
                        image_verdict = "different";
                        differences.push(format!("image: expected {}, got {image_hash} ({e})", expected.sha256));
                    }
                },
                _ => {
                    image_verdict = "different";
                    differences.push(format!("image: expected {}, got {image_hash}", expected.sha256));
                }
            }
        }
    }
    if shot_out.is_none() {
        let _ = std::fs::remove_file(&observed_shot);
    }
    let ok = differences.is_empty();
    if json {
        print_json(&json!({
            "command": "replay", "verb": "verify", "ok": ok, "exit_code": if ok { EXIT_OK } else { EXIT_FAILED },
            "file": plain_path(&file),
            "run": { "game": plain_path(&folder), "seed": replay.run.seed, "frames": replay.run.frames,
                     "viewport": [replay.run.viewport.0, replay.run.viewport.1],
                     "input": replay.run.input.len() },
            "expected": { "frames": replay.frames, "state_hash": replay.state_hash,
                          "screenshot": replay.shot.as_ref().map(|s| s.sha256.clone()) },
            "observed": { "frames": frames, "state_hash": state,
                          "screenshot": replay.shot.as_ref().map(|_| image_hash.clone()) },
            "image": image_verdict,
            "differences": differences,
        }));
    } else if ok {
        println!("spark replay: {} reproduced ({})", plain_path(&file), describe_run(&replay.run));
        println!("  {}", describe_expect(&replay));
    } else {
        eprintln!("spark replay: {} did NOT reproduce ({}):", plain_path(&file), describe_run(&replay.run));
        for d in &differences {
            eprintln!("  {d}");
        }
    }
    if ok { EXIT_OK } else { EXIT_FAILED }
}

/// The game folder of a recorded run: `--game`, else the recorded path, else its absolute hint.
fn resolve_game(run: &Run, override_path: Option<&Path>) -> Result<PathBuf, ReplayError> {
    if let Some(p) = override_path {
        return Ok(p.to_path_buf());
    }
    let given = PathBuf::from(&run.game);
    if given.exists() {
        return Ok(given);
    }
    if let Some(absolute) = &run.absolute
        && Path::new(absolute).exists()
    {
        return Ok(PathBuf::from(absolute));
    }
    Err(ReplayError::new(
        "replay_game_missing",
        format!(
            "the recorded game '{}' is not there (also tried {}). Run the replay from the folder it was recorded in, or pass --game DIR",
            run.game,
            run.absolute.as_deref().unwrap_or("nothing")
        ),
    ))
}

/// Best-effort provenance. The preview has no build-time commit stamp, so this is `null` unless the recorder
/// sets `SPARK_GIT_COMMIT` in the environment of `spark` or the game folder is inside a git work tree with
/// `git` installed. It is metadata only: it never feeds a hash.
fn commit_hint(folder: &Path) -> Option<String> {
    if let Some(commit) = option_env!("SPARK_GIT_COMMIT") {
        return Some(commit.to_string());
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["rev-parse", "--short", "HEAD"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Mean channel error and bad-pixel fraction of two PNGs, with the thresholds `spark diff` uses.
fn pixel_diff(observed: &[u8], reference: &Path) -> Result<(f64, f64), String> {
    let a = image::load_from_memory(observed).map_err(|e| format!("cannot read the replayed PNG: {e}"))?.to_rgba8();
    let b = image::open(reference).map_err(|e| format!("cannot read '{}': {e}", reference.display()))?.to_rgba8();
    let (diff, _) = crate::visual::compare(&a, &b)?;
    Ok((diff.mean_error, diff.bad_fraction))
}

fn describe_run(run: &Run) -> String {
    let inputs = if run.input.is_empty() { "no input".to_string() } else { format!("{} input event(s)", run.input.len()) };
    format!("{} frames, seed {}, {}x{}, {inputs}", run.frames, run.seed, run.viewport.0, run.viewport.1)
}

fn describe_expect(replay: &Replay) -> String {
    match &replay.shot {
        Some(shot) => format!("state {}, image {} ({}x{})", replay.state_hash, shot.sha256, shot.width, shot.height),
        None => format!("state {}", replay.state_hash),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// `--replay FILE` on inspect, screenshot and check.
// ---------------------------------------------------------------------------------------------------------------

/// Takes `--replay FILE` out of the arguments of another command and reads the artifact.
pub fn take(args: &mut Vec<String>) -> Result<Option<Replay>, ReplayError> {
    let path = take_value(args, "--replay").map_err(|e| ReplayError::new("bad_usage", e))?;
    match path {
        None => Ok(None),
        Some(path) => read(Path::new(&path)).map(Some),
    }
}

/// A recorded run, ready to be handed to the child of `inspect` / `screenshot`.
pub struct Prepared {
    pub game: PathBuf,
    pub frames: u32,
    pub size: String,
    pub seed: u64,
    script: Option<TempFile>,
}

impl Prepared {
    /// The `--input` script of the run, when it has events.
    pub fn input(&self) -> Option<&str> {
        self.script.as_ref().and_then(|f| f.path().to_str())
    }
}

/// Turns an artifact into the arguments of another command (the game, the frame count, the viewport, the seed
/// and the input script written out for the child).
pub fn prepare(replay: &Replay, game: Option<&str>) -> Result<Prepared, ReplayError> {
    let folder = resolve_game(&replay.run, game.map(Path::new))?;
    let script = if replay.run.input.is_empty() {
        None
    } else {
        Some(TempFile::new(".input", input_script(&replay.run.input).as_bytes()).map_err(|e| ReplayError::new("replay_failed", e))?)
    };
    Ok(Prepared {
        game: folder,
        frames: replay.run.frames,
        size: format!("{}x{}", replay.run.viewport.0, replay.run.viewport.1),
        seed: replay.run.seed,
        script,
    })
}

/// Frames and seed of a replay, for a command that cannot apply scripted input (`spark check`).
pub fn check_plan(replay: &Replay) -> Result<(u32, u64), ReplayError> {
    if !replay.run.input.is_empty() {
        return Err(ReplayError::new(
            "replay_input_unsupported",
            format!(
                "'{}' records {} scripted input event(s) and spark check cannot apply input; use spark inspect --replay or spark replay verify",
                replay.run.game,
                replay.run.input.len()
            ),
        ));
    }
    Ok((replay.run.frames, replay.run.seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(objects: Value) -> Value {
        json!({
            "camera": { "position": [3.0, 2.5, 4.0], "forward": [-0.5571, -0.3714, -0.7428], "fov": 60.0, "ortho": Value::Null },
            "objects": objects,
            "time": { "frame": 40, "elapsed": 0.6667, "fps": 0.0, "fixed_dt": 0.0167, "scale": 1.0 },
            "physics": { "enabled": true, "gravity": [0.0, -9.81, 0.0], "bodies": 0, "recent_collisions": [] },
            "physics2d": { "enabled": true, "gravity": [0.0, 9.81], "bodies": 0, "recent_collisions": [] },
            "ui": [],
            "resources": { "meshes": 2, "textures": 0, "cubemaps": 0, "shaders": 0, "mesh_bytes": 1512, "texture_bytes": 0, "assets": [] },
        })
    }

    fn cube(id: i64, node: Option<&str>, pos: [f64; 3]) -> Value {
        json!({
            "id": id, "node_id": node, "name": "", "parent": Value::Null, "mesh": 1,
            "position": pos, "world_position": pos, "rotation_deg": [-0.0, 1.9099, 0.0], "scale": [1.0, 1.0, 1.0],
            "visible": true, "bounds": [[-0.5, 0.0, -0.5], [0.5, 1.0, 0.5]], "body": Value::Null, "body2d": Value::Null,
            "light": false, "in_view": true, "tags": [], "script": Value::Null,
        })
    }

    #[test]
    fn the_state_hash_ignores_handles_wall_clock_and_order() {
        let a = scene(json!([cube(0, None, [0.0, 0.5, 0.0]), cube(1, None, [1.0, 0.5, 0.0])]));
        let mut b = scene(json!([cube(4, None, [1.0, 0.5, 0.0]), cube(9, None, [0.0, 0.5, 0.0])]));
        b["time"]["fps"] = json!(57.25);
        b["objects"][0]["parent"] = json!(3);
        b["objects"][0]["mesh"] = json!(7);
        b["physics"]["recent_collisions"] = json!([{ "frame": 39, "a": { "id": 0 }, "b": { "id": 4 } }]);
        assert_eq!(state_hash(&a), state_hash(&b), "the hash describes the state, not the process:\n{}", state_text(&a));

        let moved = scene(json!([cube(0, None, [0.0, 0.6, 0.0]), cube(1, None, [1.0, 0.5, 0.0])]));
        assert_ne!(state_hash(&a), state_hash(&moved), "a moved object is a different state");
        let mut later = a.clone();
        later["time"]["frame"] = json!(41);
        assert_ne!(state_hash(&a), state_hash(&later), "a different frame is a different state");
    }

    #[test]
    fn the_state_hash_quantizes_to_four_decimals_and_folds_negative_zero() {
        let a = scene(json!([cube(0, None, [0.00004, 0.5, 0.0])]));
        let b = scene(json!([cube(0, None, [0.00003, 0.5, 0.0])]));
        assert_eq!(state_hash(&a), state_hash(&b), "both round to 0.0000");
        let mut c = a.clone();
        c["objects"][0]["rotation_deg"] = json!([0.0, 0.0, 0.0]);
        let mut d = a.clone();
        d["objects"][0]["rotation_deg"] = json!([-0.0, 0.0, 0.0]);
        assert_eq!(state_hash(&c), state_hash(&d), "-0 and 0 are the same number");
    }

    #[test]
    fn the_state_hash_has_the_documented_shape() {
        let text = state_text(&scene(json!([cube(0, Some("n1"), [0.0, 0.5, 0.0])])));
        assert!(text.starts_with("spark.state/1\n"), "{text}");
        for key in ["camera.position", "time.frame", "physics.gravity", "resources.meshes", "objects"] {
            assert!(text.contains(key), "{key} is missing from:\n{text}");
        }
        assert!(text.contains("object\tnode:n1\t"), "node ids are the object identity:\n{text}");
        assert!(!text.contains("fps"), "the wall-clock fps is not state:\n{text}");
        let hash = state_hash(&scene(json!([])));
        assert!(hash.starts_with("sha256:") && hash.len() == "sha256:".len() + 64, "{hash}");
    }

    #[test]
    fn an_input_script_round_trips_through_the_file() {
        let src = "# a jump\n1 key down space\n3 mouse 100 240.5\n4 wheel 1.5\n7 text hello world\n9 button up left\n";
        let events = parse_input_script(src).expect("the script parses");
        assert_eq!(events.len(), 5);
        assert_eq!(events[1].event, Event::Mouse { x: 100.0, y: 240.5 });
        assert_eq!(events[4].event, Event::Button { name: "left".into(), down: false });
        let again = parse_input_script(&input_script(&events)).expect("the written script parses");
        assert_eq!(again, events, "the file carries the events, byte for byte");
        assert!(parse_input_script("x key down space").is_err(), "a bad frame is an error");
        assert!(parse_input_script("1 key down").is_err(), "a missing key name is an error");
    }

    /// The help says `DOWN|UP`: the parser accepts either case (and `PRESS|RELEASE`), so the two agree.
    #[test]
    fn input_actions_are_case_insensitive() {
        let events = parse_input_script("5 key DOWN right\n6 key Up right\n7 button PRESS left\n8 button release left\n")
            .expect("uppercase and press/release parse");
        assert_eq!(events[0].event, Event::Key { name: "right".into(), down: true });
        assert_eq!(events[1].event, Event::Key { name: "right".into(), down: false });
        assert_eq!(events[2].event, Event::Button { name: "left".into(), down: true });
        assert_eq!(events[3].event, Event::Button { name: "left".into(), down: false });
    }

    fn sample() -> Replay {
        Replay {
            engine_version: engine::VERSION.to_string(),
            commit: None,
            run: Run {
                game: "tests/fixtures/games/beginner/03-physics".into(),
                absolute: None,
                seed: 7,
                frames: 40,
                viewport: (320, 180),
                fixed_dt: default_fixed_dt(),
                input: parse_input_script("5 key down space\n").unwrap(),
            },
            frames: 40,
            state_hash: "sha256:00".into(),
            shot: Some(Shot { sha256: "sha256:11".into(), width: 320, height: 180, bytes: 1234, path: None }),
        }
    }

    #[test]
    fn an_artifact_round_trips_byte_for_byte() {
        let replay = sample();
        let text = replay.to_text();
        assert_eq!(text, replay.to_text(), "the writer is stable");
        let back = Replay::parse(&text).expect("the artifact parses");
        assert_eq!(back, replay);
        assert!(text.contains("\"schema\": \"spark.replay\""), "{text}");
        assert!(text.ends_with("}\n"), "one trailing newline: {text:?}");
    }

    #[test]
    fn a_malformed_or_old_artifact_is_a_coded_error() {
        let err = Replay::parse("not json").expect_err("not JSON");
        assert_eq!(err.code, "not_a_replay");
        let err = Replay::parse("{\"command\":\"inspect\"}").expect_err("a report is not a replay");
        assert_eq!(err.code, "not_a_replay");
        let err = Replay::parse("{\"schema\":\"spark.replay\",\"version\":2}").expect_err("this build reads version 1");
        assert_eq!(err.code, "unsupported_version");
        assert!(err.message.contains("version 2"), "{}", err.message);
        let err = Replay::parse("{\"schema\":\"spark.replay\",\"version\":1}").expect_err("no run");
        assert_eq!(err.code, "invalid_replay");
        let mut broken = sample().to_json();
        broken["run"]["seed"] = Value::Null;
        let err = Replay::parse(&broken.to_string()).expect_err("no seed");
        assert_eq!(err.code, "invalid_replay");
        assert!(err.message.contains("run.seed"), "{}", err.message);
        let mut broken = sample().to_json();
        broken["run"]["viewport"] = json!([0, 0]);
        let err = Replay::parse(&broken.to_string()).expect_err("a 0 viewport");
        assert_eq!(err.code, "invalid_replay");
        let mut broken = sample().to_json();
        broken["run"]["input"][0]["event"] = json!("teleport");
        let err = Replay::parse(&broken.to_string()).expect_err("an unknown event");
        assert_eq!(err.code, "invalid_replay");
        assert!(err.message.contains("run.input[0]"), "{}", err.message);
        let mut broken = sample().to_json();
        broken["run"]["input"][0]["down"] = Value::Null;
        let err = Replay::parse(&broken.to_string()).expect_err("a key without down");
        assert_eq!(err.code, "invalid_replay");
    }

    #[test]
    fn the_recorded_fixed_step_text_is_the_one_the_child_parses() {
        let text = dt_text(default_fixed_dt());
        assert_eq!(text, "0.016666668");
        assert_eq!(text.parse::<f32>().unwrap().to_bits(), (1.0f32 / 60.0).to_bits());
        let stored = sample().to_json()["run"]["fixed_dt"].as_f64().expect("a number");
        assert_eq!(dt_text(stored), text, "a JSON round trip keeps the exact --fixed-dt text");
    }

    #[test]
    fn a_replay_with_scripted_input_is_not_a_check_plan() {
        let err = check_plan(&sample()).expect_err("check cannot apply input");
        assert_eq!(err.code, "replay_input_unsupported");
        let mut quiet = sample();
        quiet.run.input.clear();
        assert_eq!(check_plan(&quiet).expect("a run without input is fine"), (40, 7));
    }
}

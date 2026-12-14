//! `spark report path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--audio] [--json]`: ONE
//! headless run of the game, and ONE JSON document with everything an agent needs from that run. It is the superset of
//! `spark profile --json`, `spark bench --json` and `spark inspect --json` (the telemetry
//! item): three commands become one, and no field may disappear. The drift test in
//! `crates/spark-cli/tests/report.rs` compares every key path of the three sources against this document, so a dropped
//! or renamed field fails the build.
//!
//! The run happens in this process, exactly once: `ScriptGame` + `World` + a headless `Renderer`, the same pieces the
//! engine's headless runner uses (`run_headless` in `crates/spark/src/app.rs`), with the profiler on. There is no child
//! process and no second run, so `run.runs` is always 1 and every number in the document describes the same frames.
//!
//! The document (stable shape; the drift test depends on it):
//!
//! ```text
//! {
//!   "command": "report", "ok": true, "exit_code": 0,
//!   "engine": {"name": "spark", "version": "1.0.0", "profile": "debug" | "release"},
//!   "run":    {"seed": 0, "frames": 60, "requested_frames": 60, "viewport": [1280, 720], "input": null, "runs": 1},
//!   "audio":  {"device": "", "status": "unavailable", "event": "no-device", "recoveries": 0, "last_gap_ms": 0,
//!              "master_volume": 1.0, "buses": [{"name", "volume", "paused", "effects": {... 18 keys ...}}],
//!              "buses_omitted": 0, "active_streams": 0, "cache_entries": 0},
//!   "profile": {"frames": 60, "mean_ms": 0.9, "systems": [{"name", "calls", "mean_ms", "last_ms", "share"}, ...]},
//!   "bench":  {"frames", "width", "height", "objects", "draw_calls", "instances", "culled", "occluded", "gpu_culled",
//!              "gpu_visible", "lights_dropped",
//!              "cluster_overflow", "clusters", "triangles", "canvas_draw_calls", "canvas_quads", "update_ms",
//!              "record_ms", "gpu_ms", "frame_ms", "all_frame_ms", "all_update_ms", "total_frames",
//!              "warmup_frame_ms", "draw_samples": {"first", "worst", "worst_steady"},
//!              "warmup_frames", "frames_over_60hz_budget", "steady_frames_over_60hz_budget", "gpu",
//!              "adapter", "timing_mode", "scene_residency", "meshlet_lod", "diffuse_gi", "gi_budget",
//!              "probe_refresh": {"submitted", "completed", "stale", "failed", "blocking_completed", "pending",
//!                                "samples", "sample_limit", "truncated", "latency_ms", "latency_frames"},
//!              "resources": {...}, "stream": {...}},
//!   "scene":  {... what `spark inspect --json` prints under "scene" ...},
//!   "render": {"draw_calls", "culled", "occluded", "instances", "lights_dropped", "cluster_overflow", "clusters",
//!              "cluster_lights", "cluster_max", "triangles", "canvas_draw_calls", "canvas_quads", "post_passes",
//!              "internal_size", "pass_count", "passes": [{"name", "gpu_ms"}, ...]},
//!   "error":  null | {"code": "SPK-1000", "file": "main.luau", "line": 3, "message": "..."}
//! }
//! ```
//!
//! A game that fails is a result, not a tool error: `ok` is false, `error` carries the same stable `SPK-` code `spark
//! check` reports for the same script error, and the exit code is 1 (2 = bad usage or no GPU).
//!
//! The `audio` member is always there, which is why a report never stays silent about sound: a run without a device
//! says so (`"status": "unavailable"`, `"event": "no-device"`) instead of leaving the question open, and the buses are
//! the ones the game configured with `sound.*` during the run, listed by name. `--audio` is opt-in: without it the run
//! is exactly as headless and silent as before (CI has no sound card), with it the real default output device is opened
//! before `start()`, so the member carries that device's name, status, event, recovery count and the run's stream and
//! cache numbers. A device that will not open is `"event": "open-failed"` with an empty name — never an error, and
//! never silence.

use std::path::{Path, PathBuf};
use std::time::Instant;

use engine::bench::{Bench, number, round3};
use engine::input_script::{apply_input, parse_input_script};
use engine::script::ScriptGame;
use engine::{FrameStats, Game, Renderer, World, run_frame_fixed};
use serde_json::{Value, json};

use crate::util::{EXIT_FAILED, EXIT_OK, EXIT_USAGE};

/// Game runs one invocation performs. A report that needs a second run for a field would describe two different
/// frames, so the number is a constant and [`Report::to_json`] writes it into the document instead of the document
/// carrying its own copy.
const RUNS_PER_INVOCATION: u32 = 1;

pub const USAGE: &str = "usage: spark report path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--audio] [--json]";

/// One logic frame is one fixed simulation step, exactly what `spark bench` runs.
const FIXED_DT: f32 = 1.0 / 60.0;
/// `Instant` pairs measured once at startup, so the document states the profiler's own cost instead of guessing
/// (the same idea, and count, as `spark profile`).
const CALIBRATION_PASSES: u32 = 512;
/// The slowest systems the human summary lists; the JSON document always carries every one.
const HUMAN_SYSTEMS: usize = 4;

/// What one run is asked for. `frames` counts game logic frames (0 = `start()` only), like `spark bench`.
#[derive(Debug, Clone)]
pub struct Opts {
    pub frames: u32,
    pub size: String,
    pub seed: u64,
    pub input: Option<String>,
    /// `--audio`: open the real default output device for the run. Opt-in, so a report stays silent and fast by
    /// default and no existing run starts touching a sound card.
    pub audio: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self { frames: 60, size: "1280x720".into(), seed: 0, input: None, audio: false }
    }
}

/// A finished report: the document plus what the run reached.
#[derive(Debug, Clone)]
pub struct Report {
    /// The whole document (see the module docs).
    pub json: Value,
    /// Game runs this command performed. One invocation means one run: a field filled by a second run would describe
    /// different frames than the rest of the document.
    pub runs: u32,
    /// Coded problems (`SPK-`), the same shape `spark check` reports.
    pub errors: Vec<crate::check::Problem>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.errors.is_empty() && self.json.get("ok").and_then(Value::as_bool) == Some(true)
    }

    /// The document as one line of JSON (`--json` prints exactly this). `run.runs` is written from the field, so the
    /// document cannot claim a number of runs the command did not perform.
    pub fn to_json(&self) -> String {
        let mut document = self.json.clone();
        match document.get_mut("run").and_then(Value::as_object_mut) {
            Some(run) => run.insert("runs".into(), Value::from(self.runs)),
            None => None,
        };
        serde_json::to_string(&document).unwrap_or_else(|_| "{}".into())
    }
}

/// `spark report`: parse the flags, run once, print the document (or the human summary).
pub fn run(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let mut game: Option<PathBuf> = None;
    let mut opts = Opts::default();
    let usage = |msg: String| -> i32 {
        if json {
            crate::util::print_json(&crate::util::json_error("report", &msg));
        }
        eprintln!("spark report: {msg}\n{USAGE}");
        EXIT_USAGE
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => {}
            "--audio" => opts.audio = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return EXIT_OK;
            }
            "--frames" => match it.next().and_then(|n| n.parse::<u32>().ok()) {
                Some(n) => opts.frames = n,
                None => return usage("--frames needs a whole number, e.g. --frames 120".into()),
            },
            "--size" => match it.next() {
                Some(v) if v.contains(['x', 'X']) => opts.size = v.clone(),
                _ => return usage("--size needs WIDTHxHEIGHT, e.g. --size 1280x720".into()),
            },
            "--seed" => match it.next().and_then(|n| n.parse::<u64>().ok()) {
                Some(n) => opts.seed = n,
                None => return usage("--seed needs a whole number, e.g. --seed 42".into()),
            },
            "--input" => match it.next() {
                Some(v) if !v.starts_with('-') => opts.input = Some(v.clone()),
                _ => return usage("--input needs a file, e.g. --input run.input".into()),
            },
            _ if game.is_none() && !a.starts_with("--") => game = Some(PathBuf::from(a)),
            _ => return usage(format!("unexpected argument '{a}'")),
        }
    }
    let game = game.unwrap_or_else(|| PathBuf::from("."));
    match collect(&game, &opts) {
        Ok(report) => {
            if json {
                println!("{}", report.to_json());
            } else {
                print_human(&report);
            }
            if report.ok() { EXIT_OK } else { EXIT_FAILED }
        }
        Err(e) => usage(e),
    }
}

/// Runs `path` once, headless, with the profiler and the renderer on, and builds the document. `Err` is a usage or
/// environment problem (missing game, no GPU adapter), never a game failure.
pub fn collect(path: &Path, opts: &Opts) -> Result<Report, String> {
    let (dir, main) = game_location(path)?;
    let (w, h) = viewport(&opts.size)?;
    // The scripted input is read before the device is made: a bad file must not look like a GPU problem.
    let script = match &opts.input {
        Some(p) => parse_input_script(&std::fs::read_to_string(p).map_err(|e| format!("--input {p}: {e}"))?)?,
        None => Vec::new(),
    };
    let asset_memory_limit = crate::command_manifest(&dir)?.asset_memory_limit_bytes();
    // The same order as `run_headless`: the renderer owns the GPU device for the whole run.
    let mut renderer = Renderer::new_headless(w, h).map_err(|e| format!("no GPU adapter: {e}"))?;
    let mut world = World::new();
    world.time.fixed_dt = FIXED_DT;
    engine::physics::install(&mut world);
    // `--audio` is opt-in: without it the run stays silent and headless like every other report, so no test and no CI
    // job needs a sound card. A device that will not open is a state of the document (`open-failed`, see
    // [`audio_value`]), never an error: the game still runs, and the report states what happened.
    if opts.audio
        && let Some(backend) = engine::audio::KiraBackend::new()
    {
        world.audio_mut().set_backend(Box::new(backend));
    }
    renderer.configure_skinning(&mut world);
    world.canvas.set_output_size(w, h);
    world.profile.set_enabled(true);
    world.profile.calibrate(CALIBRATION_PASSES);
    let mut game = ScriptGame::new(main).hot_reload(false).asset_memory_limit(asset_memory_limit).seed(Some(opts.seed));
    game.start(&mut world);
    let mut bench = Bench::default();
    let mut next_event = 0usize;
    let mut last = Instant::now();
    while world.time.frame < u64::from(opts.frames) {
        // Events for the frame about to run (frame numbers start at 1, like time.frame).
        let frame = world.time.frame + 1;
        while let Some((at, event)) = script.get(next_event) {
            if *at > frame {
                break;
            }
            apply_input(&mut world, event);
            next_event += 1;
        }
        if game.error().is_some() {
            break;
        }
        let frame_start = Instant::now();
        let real = frame_start.duration_since(last).as_secs_f32();
        last = frame_start;
        // One simulated step per frame, deterministic; `real` only feeds the wall clock.
        run_frame_fixed(&mut game, &mut world, real, FIXED_DT);
        let update = frame_start.elapsed();
        // Every frame is drawn and timed, like `spark bench`: the counters and the frame times describe the same run.
        let (record, gpu) =
            renderer.draw_timed(&world).map_err(|e| format!("the renderer failed after {} frames: {e}", world.time.frame))?;
        bench.add_draw(update, record, gpu, &renderer.last_stats());
        if game.error().is_some() || world.quit_requested() {
            break;
        }
    }
    // Read every number while the renderer is alive: dropping it frees the GPU device.
    let frames = world.time.frame;
    let objects = world.scene.len();
    let stats = renderer.last_stats();
    let gpu = renderer.info().clone();
    let profile = world.profile.report();
    // The mixer as the game left it. Read here, with the profile and the render counters, because the world (and the
    // audio backend that owns the output device) is dropped when this function returns.
    let audio = audio_value(world.audio(), opts.audio);
    let mut bench_json = bench.json(&gpu, stats, (w, h), objects);
    if let Value::Object(members) = &mut bench_json {
        members.insert("resources".into(), engine::bench::resources_json(&world, &renderer));
        members.insert("stream".into(), engine::bench::stream_json(&world.stream));
    }
    // The same dump the app writes: inspect_json alone has no sim member, and the drift test compares every
    // member spark inspect prints.
    let scene = scene_value(&engine::with_sim_state(world.inspect_json(), &world), stats);
    let render = render_value(stats);
    // `spark profile --json` prints exactly this object; it is parsed, never rebuilt by hand, so the two cannot drift.
    let profile_json = serde_json::from_str::<Value>(&profile.to_json()).unwrap_or(Value::Null);
    // A game that fails is a result: the coded error `spark check` reports for the same script error, and exit code 1.
    let problem = game.error().map(|e| crate::check::parse_error(&format!("script error: {e}"), "main.luau"));
    let error = match &problem {
        Some(p) => json!({ "code": p.code, "file": p.file.as_str(), "line": p.line, "message": p.message.as_str() }),
        None => Value::Null,
    };
    let ok = problem.is_none();
    let document = json!({
        "command": "report",
        "ok": ok,
        "exit_code": if ok { EXIT_OK } else { EXIT_FAILED },
        "engine": {
            "name": "spark",
            "version": engine::VERSION,
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        },
        "run": {
            "seed": opts.seed,
            "frames": frames,
            "requested_frames": opts.frames,
            "viewport": [w, h],
            "input": opts.input.as_deref(),
            "runs": RUNS_PER_INVOCATION,
        },
        "audio": audio,
        "profile": profile_json,
        "bench": bench_json,
        "scene": scene,
        "render": render,
        "error": error,
    });
    // The game owns the save file: dropping it flushes it (its Drop also stops the script workers).
    drop(game);
    Ok(Report { json: document, runs: RUNS_PER_INVOCATION, errors: problem.into_iter().collect() })
}

/// The game folder and its `main.luau`: a missing one names the command that creates a game.
fn game_location(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let main = if path.is_dir() { path.join("main.luau") } else { path.to_path_buf() };
    let Some(parent) = main.parent() else {
        return Err(format!("game folder not found: {}", path.display()));
    };
    let dir = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
    let dir = dir.canonicalize().map_err(|e| format!("game folder not found: {}: {e}", dir.display()))?;
    let main = dir.join(main.file_name().unwrap_or_default());
    if !main.is_file() {
        return Err(format!("no main.luau in '{}' (create a game with: spark new {})", dir.display(), path.display()));
    }
    Ok((dir, main))
}

/// `--size WxH`, both sides above 0: the validation (and the message) of `spark screenshot`.
fn viewport(size: &str) -> Result<(u32, u32), String> {
    let Some((w, h)) = size.split_once(['x', 'X']) else {
        return Err(format!("--size: expected WIDTHxHEIGHT, e.g. 1280x720, got '{size}'"));
    };
    let side = |n: &str| {
        let digits = !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| n.parse::<u32>().ok()).flatten().filter(|n| *n > 0)
    };
    match (side(w), side(h)) {
        (Some(w), Some(h)) => Ok((w, h)),
        _ => Err(format!("--size: expected WIDTHxHEIGHT above 0, e.g. 1280x720, got '{size}'")),
    }
}

/// What `spark inspect --json` prints under "scene", plus the member `with_render_stats` adds in `app.rs`: how many
/// instance records the last frame drew, how many frustum culling removed (`culled`), how many objects occlusion
/// culling removed, how many lights were drawn nowhere (`lights_dropped`), how many light-cluster pairs a full cluster
/// cut (`cluster_overflow`) and how many clusters lit something (`clusters`), the 2D canvas counters
/// (`canvas_draw_calls`, `canvas_quads`), and — only when per-pass timings are on — the passes of that frame with their
/// GPU time. The keys and their shape are the ones the engine's own dump writes; when that dump grows a member, the
/// drift test in `tests/report.rs` fails until it is mirrored here, which is the point of comparing against the real
/// command instead of a written list.
fn scene_value(scene: &str, stats: FrameStats) -> Value {
    let mut render = json!({
        "instances": stats.instances,
        "culled": stats.culled,
        "occluded": stats.occluded,
        "lights_dropped": stats.lights_dropped,
        "cluster_overflow": stats.cluster_overflow,
        "clusters": stats.clusters,
        "canvas_draw_calls": stats.canvas_draw_calls,
        "canvas_quads": stats.canvas_quads,
    });
    // The key is absent when the timings are off, exactly like `spark inspect`; a count past the buffer's length
    // cannot slice past its end.
    if !passes(stats).is_empty() {
        render["passes"] = Value::Array(passes(stats));
    }
    match serde_json::from_str::<Value>(scene.trim()) {
        Ok(Value::Object(mut members)) => {
            members.insert("render".into(), render);
            Value::Object(members)
        }
        _ => Value::Null,
    }
}

/// The passes that ran this frame, in order, with their GPU time — the same `{name, gpu_ms}` objects
/// `with_render_stats` writes in `app.rs`. Empty when per-pass timings are off.
fn passes(stats: FrameStats) -> Vec<Value> {
    let shown = (stats.pass_count as usize).min(stats.passes.len());
    stats.passes[..shown].iter().map(|p| json!({"name": p.name, "gpu_ms": pass_ms(p.gpu_ms)})).collect()
}

/// A pass's GPU time in milliseconds to 3 decimals: a finite value always prints as valid JSON, and an adapter without
/// timestamp support reports 0.0 rather than the NaN that would make the document unparseable (the guard `pass_ms`
/// uses in `app.rs`).
fn pass_ms(ms: f32) -> f64 {
    round3(f64::from(ms))
}

/// Every `FrameStats` field of the last drawn frame, named the way `spark inspect` and the editor read them.
fn render_value(stats: FrameStats) -> Value {
    json!({
        "draw_calls": stats.draw_calls,
        "culled": stats.culled,
        "occluded": stats.occluded,
        "instances": stats.instances,
        "lights_dropped": stats.lights_dropped,
        "cluster_overflow": stats.cluster_overflow,
        "clusters": stats.clusters,
        "cluster_lights": stats.cluster_lights,
        "cluster_max": stats.cluster_max,
        "triangles": stats.triangles,
        "diffuse_gi": engine::bench::diffuse_gi_json(stats.diffuse_gi),
        "scene_residency": engine::bench::residency_json(stats.residency),
        "meshlet_lod": engine::bench::meshlet_json(stats.meshlets),
        "canvas_draw_calls": stats.canvas_draw_calls,
        "canvas_quads": stats.canvas_quads,
        "post_passes": stats.post_passes,
        "internal_size": [stats.internal_size.0, stats.internal_size.1],
        "pass_count": (stats.pass_count as usize).min(stats.passes.len()),
        "passes": passes(stats),
    })
}

/// Longest device name the document keeps. The core bounds `MixerDump::device` to the same number (its own
/// `MAX_DEVICE_NAME`); the report states the bound in its own code too, so the document's contract does not depend on
/// a constant of a crate this one only reaches through the engine.
const MAX_DEVICE_NAME: usize = 96;

/// The `audio` member of the document: the mixer the run left behind, in a shape an agent compares between two runs.
///
/// Always present, which is the point: a run that never opened a device says so (`status` `"unavailable"`, `event`
/// `"no-device"`) instead of staying silent about audio. When `--audio` was asked for and no device opened, `event` is
/// `"open-failed"` and `device` stays empty — the report states the failure instead of hiding it. The buses are the
/// ones the game configured with `sound.*` during the run, listed by name (at most 32, the rest counted in
/// `buses_omitted`) with their volumes, pause state and the effect keys.
///
/// Built from `engine::Audio::mixer_dump` and nothing else, so the shape is tested without a GPU, a device or a run.
fn audio_value(audio: &engine::Audio, open_requested: bool) -> Value {
    let dump = audio.mixer_dump();
    // `--audio` asked for a device and no backend exists: that must not look like a run that never asked for one.
    let event = if open_requested && !audio.has_backend() { "open-failed" } else { dump.event.code() };
    json!({
        "device": bound_device(&dump.device),
        "status": dump.status.code(),
        "event": event,
        "recoveries": dump.recoveries,
        "last_gap_ms": dump.last_gap_ms,
        "master_volume": number(f64::from(dump.master_volume)),
        "buses": dump.buses.iter().map(|bus| json!({
            "name": bus.name.as_str(),
            "volume": number(f64::from(bus.volume)),
            "paused": bus.paused,
            "effects": effects_value(&bus.effects),
        })).collect::<Vec<_>>(),
        "buses_omitted": dump.buses_omitted,
        "active_streams": dump.active_streams,
        "cache_entries": dump.cache_entries,
    })
}

/// One bus's effects object, in a fixed key order, every value a finite number (a NaN never reaches the document).
fn effects_value(effects: &engine::BusEffects) -> Value {
    let n = |v: f32| number(f64::from(v));
    json!({
        "lowpass": n(effects.lowpass),
        "reverb": n(effects.reverb),
        "room": n(effects.room),
        "compressor_threshold": n(effects.compressor_threshold),
        "compressor_ratio": n(effects.compressor_ratio),
        "compressor_attack": n(effects.compressor_attack),
        "compressor_release": n(effects.compressor_release),
        "compressor_makeup": n(effects.compressor_makeup),
        "eq_low": n(effects.eq_low),
        "eq_mid": n(effects.eq_mid),
        "eq_high": n(effects.eq_high),
        "eq_low_frequency": n(effects.eq_low_frequency),
        "eq_mid_frequency": n(effects.eq_mid_frequency),
        "eq_high_frequency": n(effects.eq_high_frequency),
        "eq_mid_q": n(effects.eq_mid_q),
        "delay_time": n(effects.delay_time),
        "delay_feedback": n(effects.delay_feedback),
        "delay_mix": n(effects.delay_mix),
    })
}

/// A device name cut to [`MAX_DEVICE_NAME`] characters on a character boundary: a runaway driver string cannot flood
/// the document, and a multi-byte name is never cut inside a character.
fn bound_device(name: &str) -> String {
    match name.char_indices().nth(MAX_DEVICE_NAME) {
        Some((at, _)) => name[..at].to_string(),
        None => name.to_string(),
    }
}

/// Same final snapshot for both human reports. A missing backend reading is not a zero.
pub(crate) fn print_allocator(resources: &Value) {
    let allocator = &resources["wgpu_allocator"];
    if let (Some(used), Some(reserved)) = (allocator["allocated_bytes"].as_u64(), allocator["reserved_bytes"].as_u64()) {
        let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        println!("  wgpu allocator at end: {:.2} MiB in use, {:.2} MiB reserved (not VRAM)", mib(used), mib(reserved));
    } else {
        println!("  wgpu allocator at end: unavailable");
    }
}

/// The human summary: one line, the slowest systems, the render counters, the resources, the objects and the GPU.
fn print_human(report: &Report) {
    let doc = &report.json;
    let frames = doc["run"]["frames"].as_u64().unwrap_or(0);
    let requested = doc["run"]["requested_frames"].as_u64().unwrap_or(0);
    let objects = doc["bench"]["objects"].as_u64().unwrap_or(0);
    let width = doc["run"]["viewport"][0].as_u64().unwrap_or(0);
    let height = doc["run"]["viewport"][1].as_u64().unwrap_or(0);
    let mean = doc["profile"]["mean_ms"].as_f64().unwrap_or(0.0);
    let ran = if frames == requested { format!("{frames} frames") } else { format!("{frames}/{requested} frames") };
    println!("spark report: {ran}, mean {mean:.3} ms, {objects} objects ({width}x{height})");

    if let Some(systems) = doc["profile"]["systems"].as_array() {
        println!("  {:<14}{:>8}{:>12}{:>12}{:>9}", "system", "calls", "mean ms", "last ms", "share");
        let timed = systems.iter().filter(|s| s["calls"].as_u64().unwrap_or(0) > 0);
        for system in timed.take(HUMAN_SYSTEMS) {
            println!(
                "  {:<14}{:>8}{:>12.3}{:>12.3}{:>9.1}%",
                system["name"].as_str().unwrap_or("?"),
                system["calls"].as_u64().unwrap_or(0),
                system["mean_ms"].as_f64().unwrap_or(0.0),
                system["last_ms"].as_f64().unwrap_or(0.0),
                system["share"].as_f64().unwrap_or(0.0) * 100.0
            );
        }
    }

    let render = &doc["render"];
    println!(
        "  render: {} draw calls, {} instances ({} culled, {} occluded), {} triangles, {} post passes, {}x{} internal",
        render["draw_calls"],
        render["instances"],
        render["culled"],
        render["occluded"],
        render["triangles"],
        render["post_passes"],
        render["internal_size"][0],
        render["internal_size"][1]
    );
    println!(
        "  2D canvas: {} draw calls, {} quads (3D: instances and triangles above)",
        render["canvas_draw_calls"], render["canvas_quads"]
    );

    let load = &doc["bench"]["resources"];
    let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    let assets = load["assets"].as_array().map_or(0, Vec::len);
    println!(
        "  resources: {:.2} MiB of meshes, {:.2} MiB of textures (GPU {:.2} MiB / {:.2} MiB), {} assets",
        mb(load["mesh_bytes"].as_u64().unwrap_or(0)),
        mb(load["texture_bytes"].as_u64().unwrap_or(0)),
        mb(load["gpu_mesh_bytes"].as_u64().unwrap_or(0)),
        mb(load["gpu_texture_bytes"].as_u64().unwrap_or(0)),
        assets
    );
    if let Some(bytes) = load["gpu_particle_buffer_bytes"].as_u64().filter(|n| *n > 0) {
        println!("  particle compute buffers: {:.2} MiB", mb(bytes));
    }
    print_allocator(load);
    println!("  objects: {objects} after {frames} frames");
    println!("  gpu: {}", doc["bench"]["gpu"].as_str().unwrap_or("unknown"));
    println!("  audio: {}", audio_line(&doc["audio"]));

    if let Some(error) = doc.get("error").filter(|e| !e.is_null()) {
        let code = error["code"].as_str().unwrap_or("SPK-1000");
        let file = error["file"].as_str().unwrap_or("main.luau");
        let message = error["message"].as_str().unwrap_or("");
        match error["line"].as_u64() {
            Some(line) => eprintln!("spark report: {code} {file}:{line}: {message} (after {frames} frames)"),
            None => eprintln!("spark report: {code} {file}: {message} (after {frames} frames)"),
        }
    }
}

/// The one human line about audio: the device (or why there is none), the bus volumes the game left, and how often the
/// device had to be reopened. Reads the `audio` member, so the line always agrees with the document.
fn audio_line(audio: &Value) -> String {
    let device = audio["device"].as_str().unwrap_or("");
    let status = audio["status"].as_str().unwrap_or("unavailable");
    let event = audio["event"].as_str().unwrap_or("no-device");
    let mut line = match (device.is_empty(), event) {
        // A report of a run that never opened audio says how to change that instead of showing a blank device.
        (true, _) if matches!(status, "active" | "recovered") => format!("unnamed output ({status})"),
        (true, "no-device") => "no device (not opened; pass --audio)".to_string(),
        (true, _) => format!("no device ({event})"),
        (false, _) => format!("{device} ({status})"),
    };
    let buses = audio["buses"].as_array().map(Vec::as_slice).unwrap_or_default();
    let volumes: Vec<String> =
        buses.iter().map(|bus| format!("{} {:.2}", bus["name"].as_str().unwrap_or("?"), bus["volume"].as_f64().unwrap_or(0.0))).collect();
    if !volumes.is_empty() {
        line.push_str(", ");
        line.push_str(&volumes.join(", "));
    }
    if let Some(omitted) = audio["buses_omitted"].as_u64().filter(|n| *n > 0) {
        line.push_str(&format!(" (+{omitted} more)"));
    }
    let gap = audio["last_gap_ms"].as_u64().unwrap_or(0);
    match audio["recoveries"].as_u64().unwrap_or(0) {
        0 => {}
        1 => line.push_str(&format!(", 1 device recovery (last gap {gap} ms)")),
        n => line.push_str(&format!(", {n} device recoveries (last gap {gap} ms)")),
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One headless device at a time: several in parallel have deadlocked the Windows driver (see
    /// `crates/spark-render/src/tests.rs`).
    fn gpu_guard() -> std::sync::MutexGuard<'static, ()> {
        static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());
        GPU.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The only way a GPU test may stop: under the release gate a skipped GPU test is a failure.
    fn unavailable(reason: &str) {
        assert!(std::env::var_os("SPARK_REQUIRE_GPU_TESTS").is_none(), "required GPU test unavailable: {reason}");
        eprintln!("skipping GPU test: {reason}");
    }

    fn game(files: &[(&str, &str)]) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("spark-report-unit-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        for (rel, text) in files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).expect("create the game folder");
            }
            std::fs::write(p, text).expect("write a game file");
        }
        dir
    }

    /// `collect` for a tiny game; `None` when this machine has no adapter (only allowed off the gate).
    fn collect_or_skip(dir: &Path, opts: &Opts) -> Option<Report> {
        match collect(dir, opts) {
            Ok(report) => Some(report),
            Err(e) if e.starts_with("no GPU adapter") => {
                unavailable(&e);
                None
            }
            Err(e) => panic!("the report could not run: {e}"),
        }
    }

    /// The frame-time statistics `spark bench` prints, on values whose answer can be checked by hand.
    #[test]
    fn the_scene_render_member_is_the_one_inspect_adds() {
        let stats = FrameStats {
            draw_calls: 3,
            instances: 41,
            culled: 5,
            occluded: 7,
            lights_dropped: 2,
            cluster_overflow: 4,
            clusters: 9,
            canvas_draw_calls: 2,
            canvas_quads: 9,
            ..Default::default()
        };
        let scene = scene_value("{\"objects\":[],\"time\":{\"frame\":2}}", stats);
        assert_eq!(
            scene["render"],
            json!({"instances": 41, "culled": 5, "occluded": 7, "lights_dropped": 2, "cluster_overflow": 4, "clusters": 9,
                   "canvas_draw_calls": 2, "canvas_quads": 9}),
            "{scene}"
        );
        assert_eq!(scene["time"]["frame"], 2, "the rest of the inspect document is kept as it is");
        // Per-pass timings on: the same members `with_render_stats` writes, in the order the passes ran.
        let mut timed = FrameStats { instances: 41, occluded: 7, pass_count: 2, ..Default::default() };
        // Field by field: the pass type itself is not exported by the engine, its fields are public.
        timed.passes[0].name = "main";
        timed.passes[0].gpu_ms = 0.5;
        timed.passes[1].name = "post";
        timed.passes[1].gpu_ms = f32::NAN;
        let scene = scene_value("{\"objects\":[]}", timed);
        assert_eq!(scene["render"]["passes"], json!([{"name": "main", "gpu_ms": 0.5}, {"name": "post", "gpu_ms": 0.0}]), "{scene}");
        let render = render_value(timed);
        assert_eq!(render["pass_count"], 2, "the flat render numbers say how many passes were timed");
        assert_eq!(render["passes"][1]["gpu_ms"], 0.0, "a NaN time prints as 0.0, never as invalid JSON");
        // The cluster counters sit beside the light budget they overflow, and a scene without lights reports 0.
        let counted = FrameStats {
            lights_dropped: 2,
            cluster_overflow: 5,
            clusters: 9,
            cluster_lights: 11,
            cluster_max: 3,
            canvas_draw_calls: 2,
            canvas_quads: 9,
            ..Default::default()
        };
        let flat = render_value(counted);
        let numbers = ["lights_dropped", "cluster_overflow", "clusters", "cluster_lights", "cluster_max"].map(|k| flat[k].as_u64());
        assert_eq!(numbers, [Some(2), Some(5), Some(9), Some(11), Some(3)], "{flat}");
        let canvas = ["canvas_draw_calls", "canvas_quads"].map(|k| flat[k].as_u64());
        assert_eq!(canvas, [Some(2), Some(9)], "the 2D counters sit beside the 3D ones: {flat}");
        assert_eq!(scene_value("not json", stats), Value::Null, "an unparseable dump is null, never a broken document");
    }

    /// The audio member is stable and bounded: the honest no-device state (with and without `--audio`), the bus order
    /// and cap, the effect keys a game reads by name, and the device-name cut. No GPU, no sound card and no run: the
    /// mixer is built from `engine::Audio` by hand.
    #[test]
    fn the_audio_member_is_the_mixer_bounded_and_honest() {
        // A run that never opened audio says so; the document stays silent about nothing.
        let idle = audio_value(&engine::Audio::default(), false);
        let keys: std::collections::BTreeSet<&str> =
            idle.as_object().expect("the audio member is an object").keys().map(String::as_str).collect();
        let documented: std::collections::BTreeSet<&str> = [
            "device",
            "status",
            "event",
            "recoveries",
            "last_gap_ms",
            "master_volume",
            "buses",
            "buses_omitted",
            "active_streams",
            "cache_entries",
        ]
        .into_iter()
        .collect();
        assert_eq!(keys, documented, "the audio member has the documented keys: {idle}");
        assert_eq!(
            (idle["device"].as_str(), idle["status"].as_str(), idle["event"].as_str()),
            (Some(""), Some("unavailable"), Some("no-device")),
            "{idle}"
        );
        assert_eq!(idle["master_volume"].as_f64(), Some(1.0), "{idle}");
        assert_eq!(idle["buses"].as_array().map(Vec::len), Some(0), "{idle}");
        for key in ["recoveries", "last_gap_ms", "buses_omitted", "active_streams", "cache_entries"] {
            assert_eq!(idle[key].as_u64(), Some(0), "{key} is 0 without a backend: {idle}");
        }
        assert_eq!(audio_line(&idle), "no device (not opened; pass --audio)");

        // `--audio` asked for a device and got none: a coded event, not a silent headless run.
        let failed = audio_value(&engine::Audio::default(), true);
        assert_eq!(failed["event"].as_str(), Some("open-failed"), "{failed}");
        assert_eq!(failed["device"].as_str(), Some(""), "a device that never opened has no name: {failed}");

        assert_eq!(audio_line(&failed), "no device (open-failed)");
        let opened = json!({"status": "active", "event": "opened", "device": ""});
        assert_eq!(audio_line(&opened), "unnamed output (active)");
        let back = json!({"status": "recovered", "event": "reopened", "device": "", "recoveries": 1, "last_gap_ms": 52});
        assert_eq!(audio_line(&back), "unnamed output (recovered), 1 device recovery (last gap 52 ms)");

        // The buses the game made, created out of name order: the document lists them by name so two runs compare.
        let mut audio = engine::Audio::default();
        let music = audio.bus("music");
        audio.bus("sfx");
        let ui = audio.bus("ui");
        audio.set_bus_volume(music, 0.25, 0.0);
        audio.pause_bus(ui, true, 0.0);
        audio.set_master_volume(0.5);
        let member = audio_value(&audio, false);
        assert_eq!(member["master_volume"].as_f64(), Some(0.5), "{member}");
        let buses = member["buses"].as_array().expect("buses is an array");
        let names: Vec<&str> = buses.iter().map(|bus| bus["name"].as_str().unwrap_or("")).collect();
        assert_eq!(names, ["music", "sfx", "ui"], "buses are listed by name, not creation order: {member}");
        assert_eq!(buses[0]["volume"].as_f64(), Some(0.25), "{member}");
        assert_eq!(buses[2]["paused"].as_bool(), Some(true), "{member}");
        // The effects object is exactly the keys a game sets, so an agent reads them by name instead of by guess.
        let effects = buses[0]["effects"].as_object().expect("effects is an object");
        let set: std::collections::BTreeSet<&str> = effects.keys().map(String::as_str).collect();
        let documented: std::collections::BTreeSet<&str> = [
            "lowpass",
            "reverb",
            "room",
            "compressor_threshold",
            "compressor_ratio",
            "compressor_attack",
            "compressor_release",
            "compressor_makeup",
            "eq_low",
            "eq_mid",
            "eq_high",
            "eq_low_frequency",
            "eq_mid_frequency",
            "eq_high_frequency",
            "eq_mid_q",
            "delay_time",
            "delay_feedback",
            "delay_mix",
        ]
        .into_iter()
        .collect();
        assert_eq!(set, documented, "the effects object has the documented keys: {}", buses[0]["effects"]);
        assert_eq!(effects["lowpass"].as_f64(), Some(20_000.0), "the default lowpass is off, not a guess");
        assert_eq!(effects["delay_mix"].as_f64(), Some(0.0));

        // Bounded: past 32 buses the document counts the rest instead of growing without end.
        for i in 0..40 {
            audio.bus(&format!("bus{i:02}"));
        }
        let capped = audio_value(&audio, false);
        let listed = capped["buses"].as_array().expect("buses is an array");
        assert_eq!(listed.len(), 32, "at most 32 buses are listed: {capped}");
        assert_eq!(capped["buses_omitted"].as_u64(), Some(11), "the other 11 buses are counted: {capped}");
        let names: Vec<&str> = listed.iter().map(|bus| bus["name"].as_str().unwrap_or("")).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "the listed buses are sorted by name: {capped}");
        assert_eq!((names.first(), names.last()), (Some(&"bus00"), Some(&"bus31")), "{capped}");

        // A driver's runaway name is cut to 96 characters on a character boundary (the core bounds its dump too).
        assert_eq!(bound_device(&"A".repeat(120)).chars().count(), 96);
        assert_eq!(bound_device(&"é".repeat(120)).chars().count(), 96, "a name is cut between characters, never inside one");
        assert_eq!(bound_device("Speakers"), "Speakers", "a normal name is kept whole");
        assert_eq!(bound_device(""), "");
    }

    /// The superset property end to end: one run fills profile, bench, scene and render with the same frames.
    #[test]
    fn one_report_run_is_a_superset_of_profile_bench_and_inspect() {
        let _gpu = gpu_guard();
        let dir = game(&[
            (
                "main.luau",
                "local box\n\
                 local music\n\
                 function start()\n\
                 \x20   sun(vec3(-0.4, -1, -0.3), \"white\", 1.2)\n\
                 \x20   box = spawn(Mesh.cube(), \"orange\", { position = vec3(0, 0.5, 0) })\n\
                 \x20   camera.position = vec3(0, 1.5, 4)\n\
                 \x20   camera:look_at(vec3(0, 0.5, 0))\n\
                 \x20   music = sound.bus(\"music\")\n\
                 \x20   music.volume = 0.25\n\
                 \x20   music:effects({ reverb = 0.4 })\n\
                 \x20   sound.bus(\"sfx\")\n\
                 \x20   sound.volume = 0.5\n\
                 end\n\
                 function update(dt)\n\
                 \x20   box:translate(vec3(0.2 * dt, 0, 0))\n\
                 end\n",
            ),
            ("game.toml", "title = \"Report\"\nspark = \"1.0\"\n"),
        ]);
        let opts = Opts { frames: 5, size: "160x120".into(), seed: 7, input: None, audio: false };
        let Some(report) = collect_or_skip(&dir, &opts) else { return };
        assert_eq!(report.runs, 1, "one invocation is one run");
        assert!(report.ok(), "{}", report.to_json());
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let json = &report.json;
        assert_eq!(json["command"], "report");
        assert_eq!(json["ok"], true);
        assert_eq!(json["exit_code"], 0);
        assert_eq!(json["run"]["runs"], 1);
        assert_eq!(json["run"]["frames"], 5);
        assert_eq!(json["run"]["requested_frames"], 5);
        assert_eq!(json["run"]["viewport"], json!([160, 120]));
        assert_eq!(json["run"]["seed"], 7);
        assert_eq!(json["profile"]["frames"], 5, "the profiler measured the same frames");
        assert_eq!(json["bench"]["total_frames"], 5, "the bench measured the same frames");
        assert_eq!(json["bench"]["timing_mode"], "offscreen_cpu_submit_wait");
        assert!(json["bench"]["adapter"]["backend"].is_string());
        assert_eq!(json["bench"]["diffuse_gi"], json["render"]["diffuse_gi"]);
        assert!(json["bench"]["gi_budget"]["max_traced"].is_number());
        assert_eq!(json["bench"]["meshlet_lod"], json["render"]["meshlet_lod"]);
        assert_eq!(json["bench"]["scene_residency"], json["render"]["scene_residency"]);
        let allocator = json["bench"]["resources"].get("wgpu_allocator").expect("explicit null on unsupported backends");
        if !allocator.is_null() {
            let used = allocator["allocated_bytes"].as_u64().unwrap();
            let reserved = allocator["reserved_bytes"].as_u64().unwrap();
            assert!(used <= reserved);
        }
        assert_eq!(json["engine"]["name"], "spark");
        assert_eq!(json["engine"]["version"], engine::VERSION);
        assert!(json["error"].is_null(), "a healthy game has no error");
        // Audio is a member of every report: `--audio` is opt-in, so this run opened no device, and the buses the game
        // configured with sound.* are listed with the volumes and effects it gave them.
        let audio = &json["audio"];
        assert_eq!(audio["status"], "unavailable", "{}", audio);
        assert_eq!(audio["event"], "no-device", "{}", audio);
        assert_eq!(audio["device"], "", "{}", audio);
        assert_eq!(audio["master_volume"], 0.5, "sound.volume is the master volume of the dump: {audio}");
        let buses = audio["buses"].as_array().expect("buses is an array");
        let names: Vec<&str> = buses.iter().map(|bus| bus["name"].as_str().unwrap_or("")).collect();
        assert_eq!(names, ["music", "sfx"], "the game's buses, by name: {audio}");
        assert_eq!(buses[0]["volume"], 0.25, "{audio}");
        assert_eq!(buses[0]["paused"], false, "{audio}");
        let reverb = buses[0]["effects"]["reverb"].as_f64().unwrap_or(0.0);
        assert!((reverb - 0.4).abs() < 1e-6, "the effect the game set: {audio}");
        assert_eq!(audio["buses_omitted"], 0, "{audio}");
        let objects = json["scene"]["objects"].as_array().expect("the scene lists its objects");
        assert!(!objects.is_empty(), "{}", json["scene"]);
        assert!(json["render"]["triangles"].is_number(), "{}", json["render"]);
        assert!(json["scene"]["render"]["instances"].is_number(), "{}", json["scene"]["render"]);
        let systems = json["profile"]["systems"].as_array().expect("systems is an array");
        assert!(systems.iter().any(|s| s["name"] == "physics"), "{systems:?}");
        // The document is one line of JSON without NaN or Infinity in it.
        let text = report.to_json();
        assert!(!text.contains('\n'), "{text}");
        assert!(serde_json::from_str::<Value>(&text).is_ok(), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_captures_a_probe_loaded_from_a_scene_without_a_script_handle() {
        let _gpu = gpu_guard();
        let dir = game(&[
            ("game.toml", "title = \"Gallery\"\nspark = \"1.0\"\n"),
            (
                "main.luau",
                r#"function start()
                scene.load("gallery.scene", { replace = true })
                spawn(Mesh.cube(1), Material.pbr("white", 1, 0.05))
            end"#,
            ),
            (
                "gallery.scene",
                r#"[scene]
format_version = 2
[[node]]
id = "gallery_probe"
name = "Gallery Probe"
[node.transform]
position = [0, 3, 2]
[node.reflection_probe]
size = [12, 7, 12]
blend = 1.0
update = "Once"
resolution = 32
"#,
            ),
        ]);
        let opts = Opts { frames: 1, size: "64x64".into(), ..Opts::default() };
        let report = collect_or_skip(&dir, &opts);
        let _ = std::fs::remove_dir_all(&dir);
        let Some(report) = report else { return };
        assert!(report.ok(), "{}", report.to_json());
        let refresh = &report.json["bench"]["probe_refresh"];
        assert_eq!(refresh["submitted"], 1, "{refresh}");
        assert_eq!(refresh["failed"], 0, "{refresh}");
    }

    /// A game that fails in `start()` is a result: exit code 1 and the coded error `spark check` reports.
    #[test]
    fn a_broken_game_reports_a_coded_failure_not_a_tool_error() {
        let _gpu = gpu_guard();
        let dir = game(&[
            ("main.luau", "function start()\n  local t = nil\n  return t.x\nend\nfunction update(dt) end\n"),
            ("game.toml", "title = \"Broken\"\nspark = \"1.0\"\n"),
        ]);
        let opts = Opts { frames: 5, size: "160x120".into(), seed: 0, input: None, audio: false };
        let Some(report) = collect_or_skip(&dir, &opts) else { return };
        assert!(!report.ok(), "{}", report.to_json());
        let json = &report.json;
        assert_eq!(json["ok"], false);
        assert_eq!(json["exit_code"], 1);
        assert_eq!(json["run"]["runs"], 1, "a failed game is still one run");
        assert_eq!(json["run"]["frames"], 0, "the failure happened before the first frame");
        assert_eq!(json["audio"]["status"], "unavailable", "a failed run still states what audio did: {}", json["audio"]);
        assert_eq!(json["audio"]["event"], "no-device", "{}", json["audio"]);
        let code = json["error"]["code"].as_str().expect("the failure has a stable code");
        assert!(code.starts_with("SPK-"), "got {code:?} in {}", report.to_json());
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert_eq!(report.errors[0].code, code, "the report and its coded error agree");
        assert!(json["error"]["file"].as_str().is_some_and(|f| f.ends_with(".luau")), "{}", json["error"]["file"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

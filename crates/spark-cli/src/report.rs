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
//!              "adapter", "timing_mode", "scene_residency", "meshlet_lod", "virtual_geometry", "diffuse_gi", "gi_budget",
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
    let manifest = crate::command_manifest(&dir)?;
    let asset_memory_limit = manifest.asset_memory_limit_bytes();
    // The same order as `run_headless`: the renderer owns the GPU device for the whole run.
    let mut renderer = Renderer::new_headless(w, h).map_err(|e| format!("no GPU adapter: {e}"))?;
    let mut world = World::new();
    world.time.fixed_dt = FIXED_DT;
    engine::physics::install(&mut world);
    engine::audio::install(&mut world);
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
    let mut game = ScriptGame::new(main)
        .hot_reload(false)
        .asset_memory_limit(asset_memory_limit)
        .offline_services(manifest.http_hosts)
        .seed(Some(opts.seed));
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
        "virtual_geometry": engine::bench::virtual_json(stats.virtual_geometry),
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
        "chorus_rate": n(effects.chorus_rate),
        "chorus_depth": n(effects.chorus_depth),
        "chorus_mix": n(effects.chorus_mix),
        "phaser_rate": n(effects.phaser_rate),
        "phaser_feedback": n(effects.phaser_feedback),
        "phaser_mix": n(effects.phaser_mix),
        "distortion_drive": n(effects.distortion_drive),
        "distortion_mix": n(effects.distortion_mix),
        "pitch_shift": n(effects.pitch_shift),
        "limiter": n(effects.limiter),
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

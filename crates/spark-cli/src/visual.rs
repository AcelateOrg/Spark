//! `spark screenshot`, `spark inspect`, `spark diff`, `spark golden`: see what the game looks like and how it is built,
//! as JSON, without a window. They run the game headless through this same executable.

use std::path::{Path, PathBuf};

use image::RgbaImage;
use serde_json::{Value, json};

use crate::check::{Problem, parse_error};
use crate::util::*;

mod why;

fn game_dir(arg: Option<&String>) -> PathBuf {
    let p = PathBuf::from(arg.map(String::as_str).unwrap_or("."));
    if p.is_file() {
        p.parent().map(Path::to_path_buf).filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from("."))
    } else {
        p
    }
}

/// `--help` / `-h` anywhere in `args`: prints the usage line and returns the exit code to stop with.
fn help(args: &[String], usage: &str) -> Option<i32> {
    args.iter().any(|a| a == "--help" || a == "-h").then(|| {
        println!("{usage}");
        EXIT_OK
    })
}

const SCREENSHOT_USAGE: &str = "usage: spark screenshot path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--debug-view NAME] [--out FILE] [--replay FILE] [--json]";
const INSPECT_USAGE: &str =
    "usage: spark inspect path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--screenshot FILE] [--replay FILE] [--json]";
const DIFF_USAGE: &str = "usage: spark diff a.png b.png [--tolerance 0.01] [--max-bad 0.02] [--out diff.png] [--json]";
const GOLDEN_USAGE: &str =
    "usage: spark golden path/to/game [--golden FILE] [--update] [--frames N] [--size WxH] [--tolerance T] [--max-bad F] [--json]";

/// `spark screenshot`: frames, size, output file, seed, scripted input.
type ScreenshotOptions = (u32, String, Option<String>, Option<u64>, Option<String>, Option<String>);
/// `spark inspect`: frames, size, seed, scripted input, screenshot file.
type InspectOptions = (u32, String, Option<u64>, Option<String>, Option<String>);

/// Keep human/JSON CLI output and the MCP response on the same code path. MCP must never print an
/// unframed JSON document to stdout; its worker calls run_self directly so cancellation reaches the renderer.
enum Output<'a> {
    Human,
    Json,
    Capture(&'a mut String),
}

impl Output<'_> {
    fn cli(args: &mut Vec<String>) -> Self {
        if take_flag(args, "--json") { Self::Json } else { Self::Human }
    }

    fn is_json(&self) -> bool {
        !matches!(self, Self::Human)
    }

    fn write(self, report: &Value) {
        match self {
            Self::Human => unreachable!("human output does not write JSON"),
            Self::Json => print_json(report),
            Self::Capture(response) => *response = report.to_string(),
        }
    }
}

pub(super) fn json_in_process(name: &str, args: Vec<String>) -> (String, i32) {
    let mut body = String::new();
    let output = Output::Capture(&mut body);
    let code = match name {
        "spark_screenshot" => screenshot_to(args, output),
        "spark_inspect" => inspect_to(args, output),
        "spark_diagnose" => diagnose_to(args, output),
        "spark_bench" => bench_to(args, output),
        "spark_golden" => golden_to(args, output),
        _ => fail(name, output, EXIT_USAGE, "unknown visual tool"),
    };
    (body, code)
}

fn fail(command: &str, output: Output<'_>, code: i32, msg: &str) -> i32 {
    if output.is_json() {
        output.write(&json!({ "command": command, "ok": false, "exit_code": code, "code": crate::util::error_code(msg), "error": msg }));
    } else {
        eprintln!("spark {command}: {msg}");
    }
    code
}

/// A failed headless run as `spark check` and `spark report` state it: a stable code, the script, the line and the message.
fn fail_run(command: &str, output: Output<'_>, code: i32, problem: &Problem) -> i32 {
    let file = (!problem.file.is_empty()).then_some(problem.file.as_str());
    let message = problem.message.as_str();
    if output.is_json() {
        let error = json!({ "code": problem.code, "file": file, "line": problem.line, "message": message });
        output.write(&json!({
            "command": command, "ok": false, "exit_code": code,
            "code": problem.code, "file": file, "line": problem.line, "message": message,
            "error": error,
        }));
    } else {
        match (file, problem.line) {
            (Some(file), Some(line)) => eprintln!("spark {command}: {file}:{line}: {message}"),
            (Some(file), None) => eprintln!("spark {command}: {file}: {message}"),
            (None, _) => eprintln!("spark {command}: {message}"),
        }
    }
    code
}

/// The coded reason a headless child failed, read from its stderr. The engine logs `script error: <detail>` both when it
/// fails at start and when it ends; the last one is the reason the run ended.
fn run_problem(stderr: &str, dir: &Path) -> Problem {
    // The detail runs on over the indented lines below the log line ("in start()" / "runtime error: main.luau:11: ..."
    // / the stack trace); the location is on those, not on the first one.
    let lines: Vec<&str> = stderr.lines().collect();
    let detail = lines.iter().enumerate().rev().find_map(|(i, line)| {
        let (_, first) = line.split_once("script error: ")?;
        let more = lines[i + 1..].iter().take_while(|l| l.starts_with([' ', '\t'])).map(|l| l.trim());
        Some(std::iter::once(first.trim()).chain(more).collect::<Vec<_>>().join("\n"))
    });
    let detail = detail.as_deref();
    let fallback = dir.join("main.luau").file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "main.luau".into());
    match detail {
        Some(detail) => {
            let mut problem = parse_error(detail, &fallback);
            // Compile errors carry no location in their text, but `spark check` reports them as SPK-1100.
            if detail.contains("syntax error") {
                problem.code = "SPK-1100";
            }
            problem
        }
        None => Problem { file: String::new(), line: None, code: CLI_USAGE_CODE, message: tail(stderr, 20), node: None },
    }
}

/// The `SPK-1403` problem of a folder that is not a game, worded like `spark map`; `None` when `main.luau` is there.
fn missing_main(dir: &Path) -> Option<Problem> {
    if dir.join("main.luau").is_file() {
        return None;
    }
    let message = if dir.is_dir() {
        format!("no main.luau in '{}' (create a game with: spark new {})", plain_path(dir), dir.display())
    } else {
        format!("game folder not found: '{}'", dir.display())
    };
    Some(Problem { file: "main.luau".into(), line: None, code: "SPK-1403", message, node: None })
}

/// The `errors` array of a scene dump: the object scripts that failed, shaped like `spark map` (`code`, `message`,
/// `object`, `node`).
fn script_errors(scene: &Value) -> Vec<Value> {
    scene
        .pointer("/sim/script_failures")
        .and_then(Value::as_array)
        .map(|all| {
            all.iter()
                .map(|f| {
                    json!({
                        "code": f.get("code").cloned().unwrap_or(Value::Null),
                        "message": f.get("message").cloned().unwrap_or(Value::Null),
                        "object": f.get("object").cloned().unwrap_or(Value::Null),
                        "node": f.get("node_id").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The scene dump a child prints as the last JSON line (`--dump-scene-json -`).
fn scene_json(stdout: &str) -> Option<Value> {
    stdout.lines().rev().find(|line| line.trim_start().starts_with('{')).and_then(|line| serde_json::from_str(line).ok())
}

/// What one headless run gave: its exit code, the scene dump and stderr.
struct Run {
    code: i32,
    scene: Option<Value>,
    stderr: String,
}

/// `--name F` as a number from 0 to 1, or `default`; a value that is not one is a usage error, not the default.
fn fraction(args: &mut Vec<String>, name: &str, default: f64) -> Result<f64, String> {
    match take_value(args, name)? {
        None => Ok(default),
        Some(v) => {
            v.parse::<f64>().ok().filter(|f| (0.0..=1.0).contains(f)).ok_or(format!("{name}: expected a number from 0 to 1, got '{v}'"))
        }
    }
}

/// What is left after the options: at most `max` plain arguments, no unknown options.
fn leftover(args: &[String], max: usize) -> Result<(), String> {
    if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
        return Err(format!("unexpected option '{a}'"));
    }
    if args.len() > max {
        return Err(format!("unexpected argument '{}'", args[max]));
    }
    Ok(())
}

/// `--seed N` for a reproducible run: the same seed, input and frame give the same state and picture.
fn seed_arg(args: &mut Vec<String>, name: &str) -> Result<Option<u64>, String> {
    match take_value(args, name)? {
        None => Ok(None),
        Some(v) => v.parse::<u64>().map(Some).map_err(|_| format!("{name}: expected a whole number, got '{v}'")),
    }
}

/// The scripted-input file of a headless run. A value that looks like a flag is a misspelled option, not a file.
fn input_arg(value: Option<String>) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(v) if v.starts_with('-') => Err(format!("--input: expected a file, got '{v}'")),
        Some(v) => Ok(Some(v)),
    }
}

/// `--size WxH`, both sides above 0. The child validates it too; this makes a bad value a usage error with the same
/// message on every command.
fn size_arg(args: &mut Vec<String>) -> Result<String, String> {
    let size = take_value(args, "--size")?.unwrap_or_else(|| "1280x720".into());
    let Some((w, h)) = size.split_once(['x', 'X']) else {
        return Err(format!("--size: expected WIDTHxHEIGHT, e.g. 1280x720, got '{size}'"));
    };
    let ok = [w, h].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok_and(|n| n > 0));
    if ok { Ok(size) } else { Err(format!("--size: expected WIDTHxHEIGHT above 0, e.g. 1280x720, got '{size}'")) }
}

/// Width and height of a [`size_arg`] value.
fn viewport(size: &str) -> (u32, u32) {
    size.split_once(['x', 'X']).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).unwrap_or((1280, 720))
}

/// Renders `frames` frames headless and saves the last one to `out`. Returns what the child printed and the coded
/// problem when it did not finish.
fn render(
    dir: &Path,
    frames: u32,
    size: &str,
    out: &Path,
    seed: Option<u64>,
    input: Option<&str>,
    view: Option<&str>,
) -> Result<Run, Problem> {
    if let Some(problem) = missing_main(dir) {
        return Err(problem);
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| Problem {
            file: String::new(),
            line: None,
            code: CLI_USAGE_CODE,
            message: format!("cannot create '{}': {e}", parent.display()),
            node: None,
        })?;
    }
    let mut args: Vec<String> = [
        &dir.display().to_string(),
        "--headless",
        "--mute",
        "--frames",
        &frames.to_string(),
        "--size",
        size,
        "--screenshot",
        &out.display().to_string(),
        "--dump-scene-json",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(seed) = seed {
        args.extend(["--seed".into(), seed.to_string()]);
    }
    if let Some(input) = input {
        args.extend(["--input".into(), input.into()]);
    }
    if let Some(view) = view {
        args.extend(["--debug-view".into(), view.into()]);
    }
    let c = run_self(&args, None).map_err(|e| Problem { file: String::new(), line: None, code: CLI_USAGE_CODE, message: e, node: None })?;
    if c.code != 0 {
        return Err(run_problem(&c.stderr, dir));
    }
    if !out.is_file() {
        return Err(Problem {
            file: String::new(),
            line: None,
            code: CLI_USAGE_CODE,
            message: format!("the game did not save the screenshot:\n{}", tail(&c.stderr, 20)),
            node: None,
        });
    }
    Ok(Run { code: c.code, scene: scene_json(&c.stdout), stderr: c.stderr })
}

pub fn screenshot(mut args: Vec<String>) -> i32 {
    if let Some(code) = help(&args, SCREENSHOT_USAGE) {
        return code;
    }
    let output = Output::cli(&mut args);
    screenshot_to(args, output)
}

fn screenshot_to(mut args: Vec<String>, output: Output<'_>) -> i32 {
    let replay = match crate::replay::take(&mut args) {
        Ok(v) => v,
        Err(e) => return fail("screenshot", output, EXIT_USAGE, &e.message),
    };
    if replay.is_some()
        && let Some(flag) = ["--frames", "--size", "--seed", "--input"].into_iter().find(|f| args.iter().any(|a| a == f))
    {
        return fail("screenshot", output, EXIT_USAGE, &format!("--replay owns {flag}: the replay file records it"));
    }
    let parse = |args: &mut Vec<String>| -> Result<ScreenshotOptions, String> {
        let frames = take_value(args, "--frames")?
            .map(|v| v.parse::<u32>().map_err(|_| "--frames: expected a whole number".to_string()))
            .transpose()?
            .unwrap_or(30);
        let size = take_value(args, "--size")?.unwrap_or_else(|| "1280x720".into());
        let seed = seed_arg(args, "--seed")?;
        let input = input_arg(take_value(args, "--input")?)?;
        let out = take_value(args, "--out")?;
        let view = take_value(args, "--debug-view")?;
        if frames == 0 {
            return Err("--frames needs at least one frame: there is no picture before a frame ran".into());
        }
        if let Some(v) = &view
            && engine::DebugView::parse(v).is_none()
        {
            let names: Vec<&str> = engine::DebugView::ALL.iter().map(|(_, n)| *n).collect();
            return Err(format!("--debug-view: unknown '{v}' (use {})", names.join(", ")));
        }
        leftover(args, 1)?;
        Ok((frames.max(1), size, out, seed, input, view))
    };
    let (frames, size, out, seed, input, view) = match parse(&mut args) {
        Ok(v) => v,
        Err(e) => return fail("screenshot", output, EXIT_USAGE, &e),
    };
    // A replay file owns the run: its frames, viewport, seed and input replace the flags.
    let prepared = match &replay {
        Some(r) => match crate::replay::prepare(r, args.first().map(String::as_str)) {
            Ok(p) => Some(p),
            Err(e) => return fail("screenshot", output, EXIT_USAGE, &e.message),
        },
        None => None,
    };
    let (frames, size, seed, input, dir) = match &prepared {
        Some(p) => (p.frames, p.size.clone(), Some(p.seed), p.input().map(str::to_string), p.game.clone()),
        None => (frames, size, seed, input, game_dir(args.first())),
    };
    let out = PathBuf::from(out.unwrap_or_else(|| "screenshots/shot.png".into()));
    match render(&dir, frames, &size, &out, seed, input.as_deref(), view.as_deref()) {
        Ok(run) => {
            let errors = run.scene.as_ref().map(script_errors).unwrap_or_default();
            let ok = errors.is_empty();
            let (w, h) = image::image_dimensions(&out).unwrap_or((0, 0));
            let abs = out.canonicalize().unwrap_or(out.clone());
            if output.is_json() {
                output.write(&json!({
                    "command": "screenshot", "ok": ok, "exit_code": if ok { EXIT_OK } else { EXIT_FAILED },
                    "path": plain_path(&abs),
                    "width": w, "height": h, "frames": frames,
                    "run": { "seed": seed, "frame": frames, "viewport": [w, h], "input": input },
                    "errors": errors,
                }));
            } else {
                println!("spark screenshot: {} ({w}x{h}, frame {frames})", plain_path(&abs));
                for error in &errors {
                    eprintln!(
                        "spark screenshot: {} ({}): {}",
                        error["object"].as_str().unwrap_or(""),
                        error["code"].as_str().unwrap_or(""),
                        error["message"].as_str().unwrap_or("")
                    );
                }
            }
            if ok { EXIT_OK } else { EXIT_FAILED }
        }
        // A folder that is not a game is bad usage, as for `inspect`, `diagnose` and `bench`; a game that fails is a failure.
        Err(problem) => fail_run("screenshot", output, if problem.code == "SPK-1403" { EXIT_USAGE } else { EXIT_FAILED }, &problem),
    }
}

/// Runs one headless scene dump. Returns the child's result: its exit code, the parsed scene (if any) and stderr.
fn dump_scene(dir: &Path, frames: u32, size: &str, seed: Option<u64>, input: Option<&str>, shot: Option<&Path>) -> Result<Run, String> {
    let mut child_args: Vec<String> =
        [&dir.display().to_string(), "--headless", "--mute", "--frames", &frames.to_string(), "--size", size, "--dump-scene-json", "-"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    if let Some(seed) = seed {
        child_args.extend(["--seed".into(), seed.to_string()]);
    }
    if let Some(input) = input {
        child_args.extend(["--input".into(), input.into()]);
    }
    if let Some(path) = shot {
        child_args.extend(["--screenshot".into(), path.display().to_string()]);
    }
    let c = run_self(&child_args, None)?;
    Ok(Run { code: c.code, scene: scene_json(&c.stdout), stderr: c.stderr })
}

pub fn inspect(mut args: Vec<String>) -> i32 {
    if let Some(code) = help(&args, INSPECT_USAGE) {
        return code;
    }
    let output = Output::cli(&mut args);
    inspect_to(args, output)
}

fn inspect_to(mut args: Vec<String>, output: Output<'_>) -> i32 {
    let replay = match crate::replay::take(&mut args) {
        Ok(v) => v,
        Err(e) => return fail("inspect", output, EXIT_USAGE, &e.message),
    };
    if replay.is_some()
        && let Some(flag) = ["--frames", "--size", "--seed", "--input"].into_iter().find(|f| args.iter().any(|a| a == f))
    {
        return fail("inspect", output, EXIT_USAGE, &format!("--replay owns {flag}: the replay file records it"));
    }
    let parse = |args: &mut Vec<String>| -> Result<InspectOptions, String> {
        let frames = match take_value(args, "--frames")? {
            Some(v) => v.parse::<u32>().map_err(|_| format!("--frames: expected a whole number, got '{v}'"))?,
            None => 60,
        };
        let size = size_arg(args)?;
        let seed = seed_arg(args, "--seed")?;
        let input = input_arg(take_value(args, "--input")?)?;
        let screenshot = take_value(args, "--screenshot")?;
        leftover(args, 1)?;
        if let Some(path) = &screenshot {
            if path.starts_with('-') {
                return Err(format!("--screenshot: expected a file, got '{path}'"));
            }
            if frames == 0 {
                return Err("--screenshot needs at least one frame: there is no picture before a frame ran".into());
            }
        }
        Ok((frames, size, seed, input, screenshot))
    };
    let (frames, size, seed, input, screenshot) = match parse(&mut args) {
        Ok(v) => v,
        Err(e) => return fail("inspect", output, EXIT_USAGE, &e),
    };
    // A replay file owns the run: its frames, viewport, seed and input replace the flags.
    let prepared = match &replay {
        Some(r) => match crate::replay::prepare(r, args.first().map(String::as_str)) {
            Ok(p) => Some(p),
            Err(e) => return fail("inspect", output, EXIT_USAGE, &e.message),
        },
        None => None,
    };
    let (frames, size, seed, input, dir) = match &prepared {
        Some(p) => (p.frames, p.size.clone(), Some(p.seed), p.input().map(str::to_string), p.game.clone()),
        None => (frames, size, seed, input, game_dir(args.first())),
    };
    if let Some(problem) = missing_main(&dir) {
        return fail_run("inspect", output, EXIT_USAGE, &problem);
    }
    let shot = screenshot.as_ref().map(PathBuf::from);
    if let Some(path) = &shot
        && let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return fail("inspect", output, EXIT_USAGE, &format!("cannot create '{}': {e}", parent.display()));
    }
    let run = match dump_scene(&dir, frames, &size, seed, input.as_deref(), shot.as_deref()) {
        Ok(v) => v,
        Err(e) => return fail("inspect", output, EXIT_USAGE, &e),
    };
    if run.code != 0 {
        let problem = run_problem(&run.stderr, &dir);
        return fail_run("inspect", output, run.code, &problem);
    }
    if shot.as_ref().is_some_and(|p| !p.is_file()) {
        return fail("inspect", output, EXIT_FAILED, &format!("the game did not save the screenshot:\n{}", tail(&run.stderr, 20)));
    }
    let Some(scene) = run.scene else {
        return fail("inspect", output, EXIT_FAILED, &format!("the game did not produce a scene dump:\n{}", tail(&run.stderr, 20)));
    };
    let errors = script_errors(&scene);
    let ok = errors.is_empty();
    let objects = scene.get("objects").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    // What the game ran, not what was asked: `--frames 0` is a startup snapshot.
    let ran = scene.pointer("/time/frame").and_then(Value::as_u64).unwrap_or(frames as u64);
    let (w, h) = match &shot {
        Some(path) => image::image_dimensions(path).unwrap_or_else(|_| viewport(&size)),
        None => viewport(&size),
    };
    let run = json!({ "seed": seed, "frame": ran, "viewport": [w, h], "input": input });
    let picture = shot.as_ref().map(|path| {
        let abs = path.canonicalize().unwrap_or_else(|_| path.clone());
        json!({ "path": plain_path(&abs), "width": w, "height": h })
    });
    if output.is_json() {
        let mut report = json!({
            "command": "inspect", "ok": ok, "exit_code": if ok { EXIT_OK } else { EXIT_FAILED },
            "requested_frames": frames, "frames": ran,
            "object_count": objects, "run": run, "scene": scene, "errors": errors
        });
        if let Some(picture) = picture {
            report["screenshot"] = picture;
        }
        output.write(&report);
    } else {
        println!("spark inspect: {objects} objects after {ran} of {frames} frames ({w}x{h})");
        println!("{}", serde_json::to_string_pretty(&scene).unwrap_or_default());
        if let Some(path) = &shot {
            let abs = path.canonicalize().unwrap_or_else(|_| path.clone());
            println!("spark inspect: screenshot {}", plain_path(&abs));
        }
        for error in &errors {
            eprintln!(
                "spark inspect: {} ({}): {}",
                error["object"].as_str().unwrap_or(""),
                error["code"].as_str().unwrap_or(""),
                error["message"].as_str().unwrap_or("")
            );
        }
    }
    if ok { EXIT_OK } else { EXIT_FAILED }
}

const DIAGNOSE_USAGE: &str =
    "usage: spark diagnose path/to/game [--object NAME] [--why] [--frames N] [--seed N] [--input FILE] [--size WxH] [--json]";

fn vector(v: Option<&Value>) -> Option<[f64; 3]> {
    let a = v?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

fn note(code: &str, severity: &str, object: &Value, problem: String, fix: String) -> Value {
    json!({
        "code": code,
        "severity": severity,
        "object": object.get("name").and_then(Value::as_str).unwrap_or(""),
        "id": object.get("id").cloned().unwrap_or(Value::Null),
        "node_id": object.get("node_id").cloned().unwrap_or(Value::Null),
        "problem": problem,
        "fix": fix,
    })
}

/// Why is the scene not doing what the author expects? A pure analysis of one `spark inspect` dump.
///
/// Codes are stable: an agent may branch on them. `error` means the object cannot work; `warn` means it
/// probably does not work; `info` explains a plausible surprise.
fn diagnose_scene(scene: &Value, only: Option<&str>) -> Value {
    use std::collections::HashMap;
    let empty = Vec::new();
    let objects = scene.get("objects").and_then(Value::as_array).unwrap_or(&empty);
    let by_id: HashMap<i64, &Value> = objects.iter().filter_map(|o| Some((o.get("id")?.as_i64()?, o))).collect();
    let mut issues: Vec<Value> = Vec::new();

    if only.is_none() {
        if let Some(fov) = scene.pointer("/camera/fov").and_then(Value::as_f64)
            && !(fov > 0.0 && fov < 180.0)
        {
            issues.push(json!({
                "code": "SPK-CAM-FOV", "severity": "error", "object": "<camera>", "id": Value::Null, "node_id": Value::Null,
                "problem": format!("camera fov is {fov}, which cannot produce a usable projection"),
                "fix": "set camera.fov between 1 and 179 degrees",
            }));
        }
        let mut nodes: HashMap<&str, usize> = HashMap::new();
        for o in objects {
            if let Some(n) = o.get("node_id").and_then(Value::as_str) {
                *nodes.entry(n).or_default() += 1;
            }
        }
        for (node, count) in nodes {
            if count > 1 {
                issues.push(json!({
                    "code": "SPK-DOC-DUP-NODE", "severity": "error", "object": "", "id": Value::Null, "node_id": node,
                    "problem": format!("{count} objects share the persistent node id {node}"),
                    "fix": "give each object a unique node id (scenes are saved by node id; duplicates overwrite each other)",
                }));
            }
        }
    }

    let only = only.map(str::to_ascii_lowercase);
    // An object script that raised explains more than any field: it is an error the run recorded, not a guess.
    for failure in scene.pointer("/sim/script_failures").and_then(Value::as_array).into_iter().flatten() {
        let object = failure.get("object").and_then(Value::as_str).unwrap_or("");
        if let Some(want) = &only
            && !object.to_ascii_lowercase().contains(want.as_str())
        {
            continue;
        }
        let node = failure.get("node_id").cloned().unwrap_or(Value::Null);
        let id = objects.iter().find(|o| node.as_str().is_some() && o.get("node_id") == Some(&node)).and_then(|o| o.get("id").cloned());
        issues.push(json!({
            "code": failure.get("code").cloned().unwrap_or(Value::Null),
            "severity": "error",
            "object": object,
            "id": id.unwrap_or(Value::Null),
            "node_id": node,
            "problem": failure.get("message").and_then(Value::as_str).unwrap_or("the script failed"),
            "fix": "fix the script: `spark check` prints the file and line",
        }));
    }
    let mut off_camera: Vec<Value> = Vec::new();
    for o in objects {
        let name = o.get("name").and_then(Value::as_str).unwrap_or("");
        if let Some(want) = &only
            && !name.to_ascii_lowercase().contains(want.as_str())
        {
            continue;
        }
        let visible = o.get("visible").and_then(Value::as_bool).unwrap_or(true);
        let mesh = o.get("mesh").and_then(Value::as_u64);
        let light = o.get("light").and_then(Value::as_bool).unwrap_or(false);
        let script = o.get("script").and_then(Value::as_str);
        // Particles, an animator, a cloth or a vehicle are content too: an emitter on an empty group draws.
        let components = o.get("components").and_then(Value::as_array).map_or(0, Vec::len);
        let parent = o.get("parent").and_then(Value::as_i64);
        let id = o.get("id").and_then(Value::as_i64);
        let pos = vector(o.get("position"));
        let world = vector(o.get("world_position"));
        let scale = vector(o.get("scale"));

        // A non-finite transform cannot be saved or rendered.
        if pos.is_none() || world.is_none() || scale.is_none() {
            issues.push(note(
                "SPK-TRS-NONFINITE",
                "error",
                o,
                "position or scale is NaN or infinite".into(),
                "reset the transform in the scene or guard the script math (division by zero, sqrt of a negative number)".into(),
            ));
            continue;
        }
        let scale = scale.unwrap();
        if scale.iter().any(|s| s.abs() < 1e-6) {
            issues.push(note(
                "SPK-TRS-ZERO-SCALE",
                "error",
                o,
                format!("scale is {scale:?}, so the object collapses to nothing"),
                "set every scale component away from zero (use 1.0 for the default size)".into(),
            ));
        }
        if let Some(p) = parent
            && !by_id.contains_key(&p)
        {
            issues.push(note(
                "SPK-HIER-ORPHAN",
                "error",
                o,
                format!("parent id {p} does not exist"),
                "clear the parent or recreate the missing parent object".into(),
            ));
        }
        if !visible {
            let severity = if mesh.is_some() || light { "error" } else { "info" };
            issues.push(note(
                "SPK-VIS-HIDDEN",
                severity,
                o,
                "visible = false".into(),
                "set visible = true, or remove the code or parent that hides it".into(),
            ));
        }
        if visible && mesh.is_some() && o.get("bounds").is_some_and(Value::is_null) {
            issues.push(note(
                "SPK-MESH-NO-BOUNDS",
                "warn",
                o,
                "the mesh has no bounds, so in_view is unknown and culling cannot work".into(),
                "re-import the mesh or use a primitive (Mesh.cube, Mesh.sphere) that has bounds".into(),
            ));
        }
        if visible && mesh.is_none() && !light && script.is_none() && components == 0 {
            let has_children = objects.iter().any(|c| c.get("parent").and_then(Value::as_i64) == id);
            if !has_children {
                issues.push(note(
                    "SPK-DRAW-NOTHING",
                    "warn",
                    o,
                    "nothing to draw: no mesh, no light, no script, no particles or other component and no children".into(),
                    "give it a mesh or light, attach a script, or delete the object".into(),
                ));
            }
        }
        if visible && mesh.is_some() && o.get("in_view").and_then(Value::as_bool) == Some(false) {
            let hidden_parent = std::iter::successors(parent, |p| by_id.get(p).and_then(|o| o.get("parent")).and_then(Value::as_i64))
                .any(|p| by_id.get(&p).is_some_and(|o| o.get("visible").and_then(Value::as_bool) == Some(false)));
            if hidden_parent {
                issues.push(note(
                    "SPK-VIS-PARENT-HIDDEN",
                    "error",
                    o,
                    "the object is visible, but one of its parents is hidden".into(),
                    "set the parent visible = true".into(),
                ));
            } else if name.is_empty() && script.is_none() {
                // Unnamed level geometry off camera is normal (walls behind the player): one summary note below, not a
                // warning per wall telling the agent to move the level.
                off_camera.push(o.get("id").cloned().unwrap_or(Value::Null));
            } else {
                let cam = vector(scene.pointer("/camera/position"));
                let distance = match (cam, world) {
                    (Some(c), Some(w)) => {
                        format!(", {:.1} m from the camera", ((w[0] - c[0]).powi(2) + (w[1] - c[1]).powi(2) + (w[2] - c[2]).powi(2)).sqrt())
                    }
                    _ => String::new(),
                };
                // A pickup, patrol point or door ahead of the player is normally off this frame's camera: being
                // outside the frustum is a state, not a defect. `info`, with no advice to move gameplay.
                issues.push(note(
                    "SPK-CAM-OUTSIDE",
                    "info",
                    o,
                    format!("visible and drawable, but outside the camera frustum{distance}"),
                    "nothing to do when the player will reach it; aim the camera at it only if it should be on screen".into(),
                ));
            }
        }
        if let Some(body) = o.get("body").filter(|b| !b.is_null()) {
            let dynamic = body.get("kind").and_then(Value::as_str) == Some("dynamic");
            let speed_sq = body.get("velocity").and_then(|v| vector(Some(v))).map_or(0.0, |v| v.iter().map(|x| x * x).sum::<f64>());
            if dynamic && script.is_none() && speed_sq < 1e-8 {
                issues.push(note(
                    "SPK-PHYS-IDLE",
                    "info",
                    o,
                    "a dynamic body with zero velocity and no script only moves when something hits it".into(),
                    "add a script or an impulse if it should move on its own".into(),
                ));
            }
        }
    }
    if !off_camera.is_empty() {
        let count = off_camera.len();
        issues.push(json!({
            "code": "SPK-CAM-OUTSIDE",
            "severity": "info",
            "object": "",
            "id": Value::Null,
            "node_id": Value::Null,
            "ids": off_camera,
            "problem": format!(
                "{} unnamed objects are outside the camera view (normal for level geometry behind or beside the camera; ids in `ids`)",
                count
            ),
            "fix": "nothing to do unless one of them should be visible: name it, or aim the camera at it",
        }));
    }
    let rank = |sev: Option<&str>| match sev {
        Some("error") => 0,
        Some("warn") => 1,
        _ => 2,
    };
    issues
        .sort_by(|a, b| rank(a["severity"].as_str()).cmp(&rank(b["severity"].as_str())).then(a["code"].as_str().cmp(&b["code"].as_str())));
    let count = |sev: &str| issues.iter().filter(|i| i["severity"] == sev).count();
    let (errors, warns, infos) = (count("error"), count("warn"), count("info"));
    json!({
        "objects": objects.len(),
        "issues": issues,
        "summary": { "error": errors, "warn": warns, "info": infos },
    })
}

/// What `--frames`, the viewport, `--seed`, `--input` and `--object` parsed to before the run.
type DiagnoseFlags = (u32, String, Option<u64>, Option<String>, Option<String>);

/// `spark diagnose`: run the game headless and explain, in stable codes, why the scene is not doing
/// what the author expects. Reads exactly the state `spark inspect` prints.
pub fn diagnose(mut args: Vec<String>) -> i32 {
    if let Some(code) = help(&args, DIAGNOSE_USAGE) {
        return code;
    }
    let output = Output::cli(&mut args);
    diagnose_to(args, output)
}

fn diagnose_to(mut args: Vec<String>, output: Output<'_>) -> i32 {
    let why = take_flag(&mut args, "--why");
    let parse = |args: &mut Vec<String>| -> Result<DiagnoseFlags, String> {
        let frames = match take_value(args, "--frames")? {
            Some(v) => v.parse::<u32>().map_err(|_| format!("--frames: expected a whole number, got '{v}'"))?,
            None => 60,
        };
        let size = size_arg(args)?;
        let seed = seed_arg(args, "--seed")?;
        let input = input_arg(take_value(args, "--input")?)?;
        let only = take_value(args, "--object")?.filter(|s| !s.is_empty());
        leftover(args, 1)?;
        Ok((frames, size, seed, input, only))
    };
    let (frames, size, seed, input, only) = match parse(&mut args) {
        Ok(v) => v,
        Err(e) => return fail("diagnose", output, EXIT_USAGE, &e),
    };
    if why && only.is_none() {
        return fail("diagnose", output, EXIT_USAGE, "--why explains one object: pass --object NAME");
    }
    let dir = game_dir(args.first());
    if let Some(problem) = missing_main(&dir) {
        return fail_run("diagnose", output, EXIT_USAGE, &problem);
    }
    let run = match dump_scene(&dir, frames, &size, seed, input.as_deref(), None) {
        Ok(v) => v,
        Err(e) => return fail("diagnose", output, EXIT_USAGE, &e),
    };
    if run.code != 0 {
        let problem = run_problem(&run.stderr, &dir);
        return fail_run("diagnose", output, run.code, &problem);
    }
    let Some(scene) = run.scene else {
        return fail("diagnose", output, EXIT_FAILED, &format!("the game did not produce a scene dump:\n{}", tail(&run.stderr, 20)));
    };
    if why {
        return explain_why(&scene, only.as_deref().unwrap_or_default(), &size, output);
    }
    let report = diagnose_scene(&scene, only.as_deref());
    let ran = scene.pointer("/time/frame").and_then(Value::as_u64).unwrap_or(frames as u64);
    let errors = report.pointer("/summary/error").and_then(Value::as_u64).unwrap_or(0);
    if output.is_json() {
        let mut out = json!({
            "command": "diagnose",
            "ok": errors == 0,
            "exit_code": if errors == 0 { EXIT_OK } else { EXIT_FAILED },
            "objects": report["objects"],
            "frames": ran,
            "run": { "seed": seed, "frame": ran, "viewport": viewport(&size), "input": input },
            "issues": report["issues"],
            "summary": report["summary"],
        });
        if let Some(only) = &only {
            out["object_filter"] = json!(only);
        }
        output.write(&out);
    } else {
        let objects = report["objects"].as_u64().unwrap_or(0);
        let warns = report.pointer("/summary/warn").and_then(Value::as_u64).unwrap_or(0);
        let infos = report.pointer("/summary/info").and_then(Value::as_u64).unwrap_or(0);
        println!("spark diagnose: {objects} objects, {errors} error(s), {warns} warning(s), {infos} note(s) after {ran} frames");
        for issue in report["issues"].as_array().into_iter().flatten() {
            let mark = match issue["severity"].as_str() {
                Some("error") => "FAIL",
                Some("warn") => "warn",
                _ => "note",
            };
            // The id names an unnamed object, so the line is actionable even without a name.
            let who = match (issue["object"].as_str().unwrap_or(""), issue["id"].as_i64()) {
                ("", Some(id)) => format!("#{id}"),
                (name, Some(id)) => format!("{name} #{id}"),
                (name, None) => name.to_string(),
            };
            println!("[{mark}] {who} ({}): {}", issue["code"].as_str().unwrap_or(""), issue["problem"].as_str().unwrap_or(""));
            println!("       fix: {}", issue["fix"].as_str().unwrap_or(""));
        }
        if errors == 0 {
            println!("nothing broken found; `spark inspect . --json` has the full state");
        }
    }
    if errors == 0 { EXIT_OK } else { EXIT_FAILED }
}

/// `spark diagnose --why --object NAME`: why one object did not move, appear or fire, per system, from the dump the run
/// produced. The codes come from the registry, so an agent can branch on them and a person can look up the fix.
fn explain_why(scene: &Value, object: &str, size: &str, output: Output<'_>) -> i32 {
    let report = match why::why(scene, object) {
        Ok(report) => report,
        Err(e) => {
            if output.is_json() {
                output.write(&json!({
                    "command": "diagnose",
                    "ok": false,
                    "exit_code": EXIT_FAILED,
                    "code": e.code,
                    "error": e.message,
                }));
            } else {
                eprintln!("spark diagnose: {}: {}", e.code, e.message);
            }
            return EXIT_FAILED;
        }
    };
    let ok = report["ok"].as_bool().unwrap_or(false);
    let code = if ok { EXIT_OK } else { EXIT_FAILED };
    if output.is_json() {
        output.write(&json!({
            "command": "diagnose",
            "ok": ok,
            "exit_code": code,
            "why": report,
            "frames": scene.pointer("/time/frame").and_then(Value::as_u64).unwrap_or(0),
            "run": { "viewport": viewport(size) },
        }));
        return code;
    }
    let named = report.pointer("/object/name").and_then(Value::as_str).unwrap_or(object);
    match report["cause"].as_str() {
        Some(cause) => println!("spark diagnose --why {named}: {cause} is the cause"),
        None => println!("spark diagnose --why {named}: nothing broken in any of the four systems"),
    }
    for system in report["systems"].as_array().into_iter().flatten() {
        let name = system["system"].as_str().unwrap_or("");
        if system["ok"].as_bool() == Some(true) {
            println!("  {name:<9} ok");
            continue;
        }
        let value = system["value"].to_string();
        println!(
            "  {name:<9} {} ({}) {} = {}",
            system["code"].as_str().unwrap_or(""),
            system["severity"].as_str().unwrap_or(""),
            system["field"].as_str().unwrap_or(""),
            tail(&value, 1),
        );
        println!("            {}", system["problem"].as_str().unwrap_or(""));
        println!("            next: {}", system["next"].as_str().unwrap_or(""));
    }
    code
}
const BENCH_USAGE: &str = "usage: spark bench path/to/game [--frames N] [--size WxH] [--json]";

/// `spark bench`: runs the game headless, draws every frame and reports how long frames take.
pub fn bench(mut args: Vec<String>) -> i32 {
    if let Some(code) = help(&args, BENCH_USAGE) {
        return code;
    }
    let output = Output::cli(&mut args);
    bench_to(args, output)
}

fn bench_to(mut args: Vec<String>, output: Output<'_>) -> i32 {
    let parse = |args: &mut Vec<String>| -> Result<(u32, String), String> {
        let frames = match take_value(args, "--frames")? {
            Some(v) => v.parse::<u32>().ok().filter(|n| *n > 0).ok_or("--frames: expected a whole number above 0")?,
            None => 300,
        };
        let size = take_value(args, "--size")?.unwrap_or_else(|| "1280x720".into());
        leftover(args, 1)?;
        Ok((frames, size))
    };
    let (frames, size) = match parse(&mut args) {
        Ok(v) => v,
        Err(e) => return fail("bench", output, EXIT_USAGE, &e),
    };
    let dir = game_dir(args.first());
    if let Some(problem) = missing_main(&dir) {
        return fail_run("bench", output, EXIT_USAGE, &problem);
    }
    let child: Vec<String> =
        [&dir.display().to_string(), "--headless", "--mute", "--bench", "--frames", &frames.to_string(), "--size", &size]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let c = match run_self(&child, None) {
        Ok(c) => c,
        Err(e) => return fail("bench", output, EXIT_USAGE, &e),
    };
    let report: Option<Value> = c
        .stdout
        .lines()
        .rev()
        .filter(|l| l.starts_with('{'))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("frames_over_60hz_budget").is_some());
    let (0, Some(r)) = (c.code, report) else {
        let problem = run_problem(&c.stderr, &dir);
        return fail_run("bench", output, if c.code == 0 { EXIT_FAILED } else { c.code }, &problem);
    };
    if output.is_json() {
        output.write(&json!({ "command": "bench", "ok": true, "bench": r }));
    } else {
        println!(
            "spark bench: {} frames at {size}, {} objects, {} instances drawn ({} occluded), {} draw calls, {} triangles",
            r["frames"], r["objects"], r["instances"], r["occluded"], r["draw_calls"], r["triangles"]
        );
        println!("  2D canvas: {} draw calls, {} quads (the counters above are the 3D pass)", r["canvas_draw_calls"], r["canvas_quads"]);
        // The lights the frame left out, the pairs a full cluster cut and the clusters it filled: the same numbers the
        // JSON document carries.
        println!(
            "  lights: {} dropped, {} cluster pairs cut, {} clusters of the view grid lit something",
            r["lights_dropped"], r["cluster_overflow"], r["clusters"]
        );
        println!("{}", r["gpu"].as_str().unwrap_or_default());
        for (label, key) in [("update", "update_ms"), ("record", "record_ms"), ("gpu", "gpu_ms"), ("frame", "frame_ms")] {
            println!(
                "  {label:<7} p50 {:>8.3} ms   p95 {:>8.3} ms   p99 {:>8.3} ms   max {:>8.3} ms",
                r[key]["p50"].as_f64().unwrap_or(0.0),
                r[key]["p95"].as_f64().unwrap_or(0.0),
                r[key]["p99"].as_f64().unwrap_or(0.0),
                r[key]["max"].as_f64().unwrap_or(0.0)
            );
        }
        println!("update = scripts, physics, animation; record = preparing the frame; gpu = submit to completion (wall time)");
        crate::report::print_allocator(&r["resources"]);
        let gi = &r["gi_budget"];
        if gi["active_draws"].as_u64().unwrap_or_default() > 0 {
            println!(
                "  diffuse GI peaks: {}/{} traces, {}/{} requests, {}/{} streamed probes, {} atlas upload bytes",
                gi["max_traced"],
                gi["trace_budget"],
                gi["max_stream_attempts"],
                gi["request_budget"],
                gi["max_streamed"],
                gi["stream_budget"],
                gi["max_atlas_upload_bytes"]
            );
            if let Some(ms) = gi["cpu_ms"].as_object() {
                println!("  diffuse GI CPU: p95 {} ms   p99 {} ms   ({} steady draws)", ms["p95"], ms["p99"], gi["samples"]);
            }
        }
        let probes = &r["probe_refresh"];
        if probes["submitted"].as_u64().unwrap_or_default() > 0 {
            println!(
                "  probes: {} completed, {} stale, {} failed; {} steady samples",
                probes["completed"], probes["stale"], probes["failed"], probes["samples"]
            );
            if let Some(percentiles) = probes["latency_ms"].as_object() {
                println!(
                    "  refresh latency: p50 {} ms   p95 {} ms   p99 {} ms",
                    percentiles["p50"], percentiles["p95"], percentiles["p99"]
                );
            }
        }
        println!(
            "  all {} frames: max {:.3} ms; {} exceeded the 60 Hz frame budget",
            r["total_frames"],
            r["all_frame_ms"]["max"].as_f64().unwrap_or_default(),
            r["frames_over_60hz_budget"]
        );
    }
    EXIT_OK
}

/// Differences between two images.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Diff {
    /// Mean absolute channel difference, 0..1.
    pub mean_error: f64,
    /// Fraction of pixels where any channel differs by more than `PIXEL_THRESHOLD`.
    pub bad_fraction: f64,
}

const PIXEL_THRESHOLD: i32 = 24;

pub fn compare(a: &RgbaImage, b: &RgbaImage) -> Result<(Diff, RgbaImage), String> {
    if a.dimensions() != b.dimensions() {
        return Err(format!("sizes differ: {}x{} vs {}x{}", a.width(), a.height(), b.width(), b.height()));
    }
    let mut map = RgbaImage::new(a.width(), a.height());
    let (mut sum, mut bad) = (0u64, 0u64);
    for ((pa, pb), pm) in a.pixels().zip(b.pixels()).zip(map.pixels_mut()) {
        let mut worst = 0i32;
        for c in 0..4 {
            let d = (pa[c] as i32 - pb[c] as i32).abs();
            sum += d as u64;
            worst = worst.max(d);
        }
        if worst > PIXEL_THRESHOLD {
            bad += 1;
        }
        let v = (worst * 4).min(255) as u8;
        *pm = image::Rgba([v, 0, 0, 255]);
    }
    let n = (a.width() as u64 * a.height() as u64).max(1);
    Ok((Diff { mean_error: sum as f64 / (n * 4 * 255) as f64, bad_fraction: bad as f64 / n as f64 }, map))
}

pub fn diff(mut args: Vec<String>) -> i32 {
    if let Some(code) = help(&args, DIFF_USAGE) {
        return code;
    }
    let output = Output::cli(&mut args);
    let opts = (|| -> Result<(f64, f64, Option<String>), String> {
        let t = fraction(&mut args, "--tolerance", 0.01)?;
        let b = fraction(&mut args, "--max-bad", 0.02)?;
        let o = take_value(&mut args, "--out")?;
        leftover(&args, 2)?;
        Ok((t, b, o))
    })();
    let (tol, max_bad, out) = match opts {
        Ok(v) => v,
        Err(e) => return fail("diff", output, EXIT_USAGE, &e),
    };
    let [a, b] = args.as_slice() else {
        return fail("diff", output, EXIT_USAGE, DIFF_USAGE);
    };
    let load = |p: &String| image::open(p).map(|i| i.to_rgba8()).map_err(|e| format!("cannot read '{p}': {e}"));
    let (ia, ib) = match (load(a), load(b)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(e), _) | (_, Err(e)) => return fail("diff", output, EXIT_USAGE, &e),
    };
    let (d, map) = match compare(&ia, &ib) {
        Ok(r) => r,
        Err(e) => return fail("diff", output, EXIT_FAILED, &e),
    };
    let same = d.mean_error <= tol && d.bad_fraction <= max_bad;
    if let Some(o) = &out {
        let _ = map.save(o);
    }
    if output.is_json() {
        output.write(
            &json!({ "command": "diff", "ok": same, "exit_code": if same { 0 } else { 1 }, "mean_error": d.mean_error, "bad_fraction": d.bad_fraction, "tolerance": tol, "max_bad": max_bad, "diff_image": out }),
        );
    } else {
        println!(
            "spark diff: mean error {:.4}, {:.2}% of pixels differ by more than {PIXEL_THRESHOLD}/255 -> {}",
            d.mean_error,
            d.bad_fraction * 100.0,
            if same { "same" } else { "DIFFERENT" }
        );
    }
    if same { EXIT_OK } else { EXIT_FAILED }
}

/// `spark golden path/to/game [--golden FILE] [--update] [--frames N] [--size WxH] [--tolerance T]`: compares a headless render
/// with `tests/golden.png` (or FILE); on a mismatch writes `screenshots/golden-current.png` and `screenshots/golden-diff.png`.
pub fn golden(mut args: Vec<String>) -> i32 {
    if let Some(code) = help(&args, GOLDEN_USAGE) {
        return code;
    }
    let output = Output::cli(&mut args);
    golden_to(args, output)
}

fn golden_to(mut args: Vec<String>, output: Output<'_>) -> i32 {
    let update = take_flag(&mut args, "--update");
    let golden_file = match take_value(&mut args, "--golden") {
        Ok(v) => v,
        Err(e) => return fail("golden", output, EXIT_USAGE, &e),
    };
    let opts = (|| -> Result<(u32, String, f64, f64), String> {
        let frames = take_value(&mut args, "--frames")?
            .map(|v| v.parse::<u32>().map_err(|_| "--frames: expected a whole number".to_string()))
            .transpose()?
            .unwrap_or(30);
        let size = take_value(&mut args, "--size")?.unwrap_or_else(|| "640x360".into());
        let tol = fraction(&mut args, "--tolerance", 0.02)?;
        let bad = fraction(&mut args, "--max-bad", 0.05)?;
        leftover(&args, 1)?;
        Ok((frames.max(1), size, tol, bad))
    })();
    let (frames, size, tol, max_bad) = match opts {
        Ok(o) => o,
        Err(e) => return fail("golden", output, EXIT_USAGE, &e),
    };
    let dir = game_dir(args.first());
    if let Some(problem) = missing_main(&dir) {
        return fail_run("golden", output, EXIT_USAGE, &problem);
    }
    let golden = golden_file.map(PathBuf::from).unwrap_or_else(|| dir.join("tests/golden.png"));
    let current = dir.join("screenshots/golden-current.png");
    if let Err(problem) = render(&dir, frames, &size, &current, None, None, None) {
        return fail_run("golden", output, EXIT_FAILED, &problem);
    }
    if child_budget().is_some_and(|budget| budget.interrupted()) {
        return fail("golden", output, EXIT_FAILED, "interrupted before updating the golden image");
    }
    if update || !golden.is_file() {
        if !update {
            return fail(
                "golden",
                output,
                EXIT_FAILED,
                &format!("no golden image at {}: run `spark golden {} --update` and review the picture", golden.display(), dir.display()),
            );
        }
        if let Some(p) = golden.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if let Err(e) = std::fs::copy(&current, &golden) {
            return fail("golden", output, EXIT_USAGE, &format!("cannot write {}: {e}", golden.display()));
        }
        if output.is_json() {
            output.write(&json!({ "command": "golden", "ok": true, "updated": true, "golden": plain_path(&golden) }));
        } else {
            println!("spark golden: wrote {}", golden.display());
        }
        return EXIT_OK;
    }
    let load = |p: &Path| image::open(p).map(|i| i.to_rgba8()).map_err(|e| format!("cannot read '{}': {e}", p.display()));
    let (a, b) = match (load(&golden), load(&current)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return fail("golden", output, EXIT_USAGE, &e),
    };
    match compare(&a, &b) {
        Ok((d, map)) => {
            let same = d.mean_error <= tol && d.bad_fraction <= max_bad;
            let diff_path = dir.join("screenshots/golden-diff.png");
            if !same {
                let _ = map.save(&diff_path);
            }
            if output.is_json() {
                output.write(
                    &json!({ "command": "golden", "ok": same, "exit_code": if same { 0 } else { 1 }, "mean_error": d.mean_error, "bad_fraction": d.bad_fraction, "tolerance": tol, "max_bad": max_bad,
                    "current": plain_path(&current), "diff_image": if same { Value::Null } else { json!(plain_path(&diff_path)) } }),
                );
            } else if same {
                println!("spark golden: same (mean error {:.4}, {:.2}% pixels differ)", d.mean_error, d.bad_fraction * 100.0);
            } else {
                eprintln!(
                    "spark golden: DIFFERENT (mean error {:.4} > {tol}, or {:.2}% pixels differ > {:.0}%). See {} and {}",
                    d.mean_error,
                    d.bad_fraction * 100.0,
                    max_bad * 100.0,
                    current.display(),
                    diff_path.display()
                );
            }
            if same { EXIT_OK } else { EXIT_FAILED }
        }
        Err(e) => fail("golden", output, EXIT_FAILED, &format!("{e}; render at the golden's size (--size) or run --update")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_mcp_calls_capture_usage_and_game_errors_without_writing_to_stdout() {
        for name in ["spark_screenshot", "spark_inspect", "spark_diagnose", "spark_golden", "spark_bench"] {
            let (body, code) = json_in_process(name, vec!["--invalid".into()]);
            let error: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(code, EXIT_USAGE);
            assert_eq!(error["command"], name.trim_start_matches("spark_"));
            assert_eq!(error["code"], CLI_USAGE_CODE);
            let (body, code) = json_in_process(name, vec!["nonexistent-spark-visual-mcp-test-folder".into()]);
            let missing: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(code, EXIT_USAGE);
            assert_eq!(missing["code"], "SPK-1403");
        }
    }

    #[test]
    fn an_error_thrown_in_start_keeps_its_line_and_message() {
        let stderr = "[INFO ] Spark 1.0.0 (headless 1280x720)
[ERROR] script error: in start()
    runtime error: main.luau:11: boom from start
    stack traceback:
    	[C]: in function 'error'
    	main.luau:11: in function 'start'
";
        let p = run_problem(stderr, Path::new("game"));
        assert_eq!((p.file.as_str(), p.line), ("main.luau", Some(11)));
        assert!(p.message.starts_with("boom from start"), "{}", p.message);
        let field = "[ERROR] script error: in start()
    runtime error: main.luau:5: attempt to set an unknown field 'clear_color'
";
        let p = run_problem(field, Path::new("game"));
        assert_eq!((p.line, p.code), (Some(5), "SPK-1004"));
    }

    #[test]
    fn help_flags_print_usage_instead_of_running() {
        for flag in ["--help", "-h"] {
            let a = vec![flag.to_string()];
            assert_eq!(screenshot(a.clone()), EXIT_OK);
            assert_eq!(inspect(a.clone()), EXIT_OK);
            assert_eq!(diagnose(a.clone()), EXIT_OK);
            assert_eq!(diff(a.clone()), EXIT_OK);
            assert_eq!(golden(a), EXIT_OK);
        }
    }

    fn obj(id: i64, node: &str, name: &str, mesh: Option<u64>, visible: bool, in_view: Option<bool>) -> Value {
        json!({
            "id": id, "node_id": node, "name": name, "parent": Value::Null, "mesh": mesh,
            "position": [0.0, 0.0, -5.0], "world_position": [0.0, 0.0, -5.0], "rotation_deg": [0.0, 0.0, 0.0],
            "scale": [1.0, 1.0, 1.0], "visible": visible, "bounds": [[-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]],
            "body": Value::Null, "body2d": Value::Null, "light": false, "in_view": in_view,
            "tags": [], "script": Value::Null,
        })
    }

    fn scene(objects: Vec<Value>) -> Value {
        json!({ "camera": { "position": [0.0, 0.0, 0.0], "forward": [0.0, 0.0, -1.0], "fov": 60.0, "ortho": Value::Null }, "objects": objects })
    }

    fn codes(report: &Value) -> Vec<String> {
        report["issues"].as_array().unwrap().iter().map(|i| i["code"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn diagnose_explains_why_objects_are_missing_or_broken() {
        let mut hidden = obj(2, "n2", "Lamp", Some(1), false, Some(false));
        hidden["light"] = json!(true);
        let mut outside = obj(3, "n3", "Far", Some(1), true, Some(false));
        outside["world_position"] = json!([100.0, 0.0, 0.0]);
        let mut collapsed = obj(4, "n4", "Flat", Some(1), true, Some(true));
        collapsed["scale"] = json!([1.0, 0.0, 1.0]);
        let mut orphan = obj(5, "n5", "Child", Some(1), true, Some(true));
        orphan["parent"] = json!(99);
        let marker = obj(6, "n6", "Marker", None, true, None);

        let report = diagnose_scene(
            &scene(vec![obj(1, "n1", "Player", Some(1), true, Some(true)), hidden, outside, collapsed, orphan, marker]),
            None,
        );
        let got = codes(&report);
        for code in ["SPK-VIS-HIDDEN", "SPK-CAM-OUTSIDE", "SPK-TRS-ZERO-SCALE", "SPK-HIER-ORPHAN", "SPK-DRAW-NOTHING"] {
            assert!(got.contains(&code.to_string()), "{code} missing from {got:?}");
        }
        assert_eq!(report["summary"]["error"], 3, "hidden drawable, collapsed and orphan are errors");
        assert_eq!(report["summary"]["warn"], 1, "only the empty object is a warning; outside the frustum is info");
        assert!(report["issues"].as_array().unwrap().iter().all(|i| ["error", "warn", "info"].contains(&i["severity"].as_str().unwrap())));
    }

    #[test]
    fn diagnose_blames_a_hidden_parent_not_the_frustum() {
        let mut parent = obj(1, "n1", "Rig", Some(1), false, Some(false));
        parent["bounds"] = Value::Null;
        let mut child = obj(2, "n2", "Arm", Some(1), true, Some(false));
        child["parent"] = json!(1);
        child["bounds"] = Value::Null;
        let report = diagnose_scene(&scene(vec![parent, child]), None);
        let got = codes(&report);
        assert!(got.contains(&"SPK-VIS-PARENT-HIDDEN".to_string()), "{got:?}");
        assert!(got.contains(&"SPK-MESH-NO-BOUNDS".to_string()), "{got:?}");
        assert!(!got.contains(&"SPK-CAM-OUTSIDE".to_string()), "a hidden parent is the cause, not geometry");
    }

    #[test]
    fn an_emitter_on_an_empty_group_is_not_nothing_to_draw() {
        let mut fire = obj(1, "n1", "Fire", None, true, None);
        fire["components"] = json!(["particles"]);
        let empty = obj(2, "n2", "Empty", None, true, None);
        let report = diagnose_scene(&scene(vec![fire, empty]), None);
        let nothing: Vec<&str> = report["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["code"] == "SPK-DRAW-NOTHING")
            .map(|i| i["object"].as_str().unwrap())
            .collect();
        assert_eq!(nothing, ["Empty"], "the particle emitter draws; only the truly empty group is flagged");
    }

    #[test]
    fn unnamed_level_geometry_off_camera_is_one_note_not_a_warning_each() {
        let mut objects = vec![obj(1, "n1", "Door", Some(1), true, Some(false))];
        for id in 2..=6 {
            objects.push(obj(id, &format!("n{id}"), "", Some(1), true, Some(false)));
        }
        let report = diagnose_scene(&scene(objects), None);
        let outside: Vec<&Value> = report["issues"].as_array().unwrap().iter().filter(|i| i["code"] == "SPK-CAM-OUTSIDE").collect();
        assert_eq!(outside.len(), 2, "the named door warns, the five unnamed walls are one note: {outside:?}");
        let door = outside.iter().find(|i| i["object"] == "Door").expect("the named object keeps its own entry");
        assert_eq!(door["severity"], "info");
        let walls = outside.iter().find(|i| i["object"] == "").expect("one summary for the unnamed ones");
        assert_eq!(walls["severity"], "info");
        assert_eq!(walls["ids"].as_array().map(Vec::len), Some(5));
        assert_eq!(report["summary"]["warn"], 0);
    }

    #[test]
    fn diagnose_reports_a_healthy_scene_and_filters_one_object() {
        let healthy = scene(vec![obj(1, "n1", "Player", Some(1), true, Some(true))]);
        let report = diagnose_scene(&healthy, None);
        assert_eq!(report["summary"]["error"], 0);
        assert!(report["issues"].as_array().unwrap().is_empty(), "{:?}", report["issues"]);

        let mut bad = obj(2, "n2", "Lamp", Some(1), true, Some(false));
        bad["world_position"] = json!([50.0, 0.0, 0.0]);
        let report = diagnose_scene(&scene(vec![obj(1, "n1", "Player", Some(1), true, Some(true)), bad]), Some("lamp"));
        let got = codes(&report);
        assert_eq!(got, vec!["SPK-CAM-OUTSIDE".to_string()]);
        assert_eq!(report["objects"], 2, "the filter narrows findings, not the scene");
    }

    #[test]
    fn diagnose_rejects_duplicate_node_ids_and_an_impossible_fov() {
        let mut s = scene(vec![obj(1, "same", "A", Some(1), true, Some(true)), obj(2, "same", "B", Some(1), true, Some(true))]);
        s["camera"]["fov"] = json!(0.0);
        let got = codes(&diagnose_scene(&s, None));
        assert!(got.contains(&"SPK-DOC-DUP-NODE".to_string()), "{got:?}");
        assert!(got.contains(&"SPK-CAM-FOV".to_string()), "{got:?}");
    }

    /// One `sim.objects[]` entry: what the runner adds next to the scene dump for `--why`.
    fn sim(id: i64, alpha: f64, gravity_scale: Option<f64>, animator: Value) -> Value {
        json!({
            "id": id,
            "material_alpha": alpha,
            "gravity_scale": gravity_scale.map_or(Value::Null, |g| json!(g)),
            "authored_animator": !animator.is_null(),
            "lod": [],
            "animator": animator,
            "script": Value::Null,
            "script_failures": [],
        })
    }

    /// A whole dump: one camera, the objects, and the members `spark inspect` adds.
    fn why_dump(objects: Vec<Value>, sims: Vec<Value>, physics_enabled: bool, time_scale: f64) -> Value {
        json!({
            "camera": { "position": [0.0, 0.0, 0.0], "forward": [0.0, 0.0, -1.0], "fov": 60.0, "ortho": Value::Null },
            "objects": objects,
            "time": { "frame": 60, "elapsed": 1.0, "scale": time_scale, "fps": 60.0, "fixed_dt": 0.0166 },
            "physics": { "enabled": physics_enabled, "gravity": [0.0, -9.8, 0.0], "bodies": 1, "recent_collisions": [] },
            "physics2d": { "enabled": true, "gravity": [0.0, -9.8], "bodies": 0, "recent_collisions": [] },
            "render": { "instances": 1, "occluded": 0 },
            "sim": { "objects": sims, "script_failures": [] },
        })
    }

    /// The report entry of one system.
    fn system<'a>(report: &'a Value, name: &str) -> &'a Value {
        report["systems"].as_array().unwrap().iter().find(|s| s["system"] == name).unwrap_or_else(|| panic!("no {name} system in {report}"))
    }

    /// `(system, code)` of every verdict at error severity: what may name a cause.
    fn errors(report: &Value) -> Vec<(String, String)> {
        report["systems"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["severity"] == "error")
            .map(|s| (s["system"].as_str().unwrap_or("").to_string(), s["code"].as_str().unwrap_or("").to_string()))
            .collect()
    }

    /// A crate that can move but is not simulated: `physics.enabled` is false.
    #[test]
    fn why_blames_physics_when_the_body_is_never_simulated() {
        let mut crate_obj = obj(1, "n1", "Crate", Some(5), true, Some(true));
        crate_obj["body"] = json!({ "kind": "dynamic", "velocity": [0.0, 0.0, 0.0] });
        let dump = why_dump(vec![crate_obj], vec![sim(1, 1.0, Some(1.0), Value::Null)], false, 1.0);
        let report = why::why(&dump, "Crate").expect("Crate is in the dump");
        assert_eq!(report["cause"], "physics", "{report}");
        assert_eq!(errors(&report), vec![("physics".to_string(), "SPK-PHYS-NO-GRAVITY".to_string())], "{report}");
        let verdict = system(&report, "physics");
        assert!(!verdict["field"].as_str().unwrap_or("").is_empty(), "a verdict names the field it read: {verdict}");
        assert!(!verdict["next"].as_str().unwrap_or("").is_empty(), "a verdict names the next command: {verdict}");
        assert_eq!(system(&report, "render")["ok"], true, "a drawable mesh in view is not a render problem");
    }

    /// A model instance under a paused clock: animation cannot advance.
    #[test]
    fn why_blames_animation_when_the_game_is_paused() {
        let walker = obj(1, "n1", "Walker", Some(9), true, Some(true));
        let animator =
            json!({ "instantiated": true, "speed": 1.0, "clip": "run", "state": "run", "state_speed": 1.0, "state_clip": "run" });
        let dump = why_dump(vec![walker], vec![sim(1, 1.0, None, animator)], true, 0.0);
        let report = why::why(&dump, "walker").expect("the filter is case insensitive");
        assert_eq!(report["cause"], "animation", "{report}");
        assert_eq!(errors(&report), vec![("animation".to_string(), "SPK-ANIM-PAUSED".to_string())], "{report}");
        assert_eq!(system(&report, "physics")["ok"], true, "nothing physical was planted");
    }

    /// An object that would draw, with a fully transparent material: render cannot show it.
    #[test]
    fn why_blames_render_when_the_material_is_transparent() {
        let ghost = obj(1, "n1", "Ghost", Some(5), true, Some(true));
        let dump = why_dump(vec![ghost], vec![sim(1, 0.0, None, Value::Null)], true, 1.0);
        let report = why::why(&dump, "Ghost").expect("Ghost is in the dump");
        assert_eq!(report["cause"], "render", "{report}");
        assert_eq!(errors(&report), vec![("render".to_string(), "SPK-RENDER-ALPHA".to_string())], "{report}");
        assert_eq!(system(&report, "animation")["ok"], true, "a plain mesh is not an animation problem");
    }

    /// Hidden and collapsed objects draw nothing: render must name that, not leave every system ok.
    #[test]
    fn why_blames_render_for_hidden_and_zero_scale_objects() {
        let hidden = obj(1, "n1", "Hero", Some(5), false, Some(true));
        let dump = why_dump(vec![hidden], vec![sim(1, 1.0, None, Value::Null)], true, 1.0);
        let report = why::why(&dump, "Hero").expect("Hero is in the dump");
        assert_eq!(report["cause"], "render", "{report}");
        assert_eq!(errors(&report), vec![("render".to_string(), "SPK-VIS-HIDDEN".to_string())], "{report}");

        let mut flat = obj(1, "n1", "Hero", Some(5), true, Some(true));
        flat["scale"] = json!([1.0, 0.0, 1.0]);
        let dump = why_dump(vec![flat], vec![sim(1, 1.0, None, Value::Null)], true, 1.0);
        let report = why::why(&dump, "Hero").expect("Hero is in the dump");
        assert_eq!(report["cause"], "render", "{report}");
        assert_eq!(errors(&report), vec![("render".to_string(), "SPK-TRS-ZERO-SCALE".to_string())], "{report}");
    }

    /// A script that raised: the answer carries its code, its file:line and the command that reruns it.
    #[test]
    fn why_blames_script_and_keeps_the_code_line_and_next_command() {
        let mut lamp = obj(1, "n1", "Lamp", Some(5), true, Some(true));
        lamp["script"] = json!("scripts/lamp.luau");
        let mut entry = sim(1, 1.0, None, Value::Null);
        entry["script"] = json!("scripts/lamp.luau");
        entry["script_failures"] = json!([{
            "code": "SPK-1000",
            "message": "scripts/lamp.luau:12: attempt to index a nil value (global 'bulb')"
        }]);
        let dump = why_dump(vec![lamp], vec![entry], true, 1.0);
        let report = why::why(&dump, "Lamp").expect("Lamp is in the dump");
        assert_eq!(report["cause"], "script", "{report}");
        assert_eq!(errors(&report), vec![("script".to_string(), "SPK-SCRIPT-ERROR".to_string())], "{report}");
        let verdict = system(&report, "script");
        let problem = verdict["problem"].as_str().unwrap_or("");
        assert!(problem.contains("scripts/lamp.luau:12"), "the verdict keeps the file:line: {problem}");
        assert!(verdict["next"].as_str().unwrap_or("").contains("spark check"), "the next command reruns the script: {verdict}");
    }

    /// The control: every system works, so nothing is blamed and the report says ok.
    #[test]
    fn why_says_ok_when_the_object_works() {
        let mut player = obj(1, "n1", "Player", Some(5), true, Some(true));
        player["body"] = json!({ "kind": "dynamic", "velocity": [0.0, 3.0, 0.0] });
        player["script"] = json!("scripts/player.luau");
        let mut entry = sim(1, 1.0, Some(1.0), Value::Null);
        entry["script"] = json!("scripts/player.luau");
        let dump = why_dump(vec![player], vec![entry], true, 1.0);
        let report = why::why(&dump, "Player").expect("Player is in the dump");
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["cause"], Value::Null, "{report}");
        for name in ["physics", "animation", "render", "script"] {
            assert_eq!(system(&report, name)["ok"], true, "{name} must stay silent: {report}");
        }
        assert_eq!(report["summary"]["ok"], 4);
    }

    /// An unknown (or ambiguous) name is a coded error, never a panic and never an empty report.
    #[test]
    fn why_rejects_an_unknown_object_with_a_code() {
        let dump = why_dump(vec![obj(1, "n1", "Crate", Some(5), true, Some(true))], vec![sim(1, 1.0, None, Value::Null)], true, 1.0);
        for name in ["ghost", ""] {
            let e = why::why(&dump, name).expect_err("an unknown object must not answer");
            assert_eq!(e.code, "SPK-DIAG-UNKNOWN-OBJECT");
            assert!(!e.message.is_empty());
        }
        let two = why_dump(
            vec![obj(1, "n1", "Pipe.A", Some(5), true, Some(true)), obj(2, "n2", "Pipe.B", Some(5), true, Some(true))],
            vec![sim(1, 1.0, None, Value::Null), sim(2, 1.0, None, Value::Null)],
            true,
            1.0,
        );
        assert_eq!(why::why(&two, "pipe").expect_err("an ambiguous name is an error").code, "SPK-DIAG-UNKNOWN-OBJECT");
        assert_eq!(why::why(&two, "Pipe.A").expect("an exact name wins")["object"]["id"], 1);
        assert_eq!(why::why(&json!({}), "Crate").expect_err("a dump with no objects is an error").code, "SPK-DIAG-UNKNOWN-OBJECT");
    }

    /// Every code the four systems emit is in the SPK registry, and the report is bounded and stable.
    #[test]
    fn why_codes_are_registered_and_the_report_is_bounded() {
        let mut seen = 0;
        for src in [include_str!("visual/why.rs"), include_str!("visual/why/phys_anim.rs"), include_str!("visual/why/render_script.rs")] {
            for literal in src.split('"').filter(|s| s.starts_with("SPK-")) {
                seen += 1;
                assert!(spark_api::codes::lookup(literal).is_some(), "{literal} is not in the SPK registry");
            }
        }
        assert!(seen >= 15, "the four systems carry at least 15 codes, found {seen}");

        let mut obj = obj(1, "n1", "Lamp", Some(5), true, Some(true));
        obj["script"] = json!("scripts/lamp.luau");
        let mut entry = sim(1, 1.0, None, Value::Null);
        entry["script"] = json!("scripts/lamp.luau");
        entry["script_failures"] = json!([{ "code": "SPK-1000", "message": "x".repeat(1000) }]);
        let dump = why_dump(vec![obj], vec![entry], true, 1.0);
        let report = why::why(&dump, "Lamp").expect("Lamp is in the dump");
        assert_eq!(report, why::why(&dump, "Lamp").expect("stable"), "the same dump gives the same answer");
        let printed = report.to_string();
        assert!(printed.len() < 4096, "a report is bounded, got {} bytes", printed.len());
        assert_eq!(report["systems"].as_array().unwrap().len(), 4);
        for s in report["systems"].as_array().unwrap().iter().filter(|s| s["ok"] == false) {
            let keys: Vec<&str> = s.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(keys, ["code", "field", "next", "ok", "problem", "severity", "system", "value"], "stable keys: {s}");
            if let Some(v) = s["value"].as_str() {
                assert!(v.chars().count() <= 243, "every string is capped: {s}");
            }
        }
    }
    #[test]
    fn compare_images() {
        let a = RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
        let mut b = a.clone();
        let (d, _) = compare(&a, &b).unwrap();
        assert_eq!((d.mean_error, d.bad_fraction), (0.0, 0.0));
        b.put_pixel(0, 0, image::Rgba([200, 20, 30, 255]));
        let (d, map) = compare(&a, &b).unwrap();
        assert!((d.bad_fraction - 1.0 / 16.0).abs() < 1e-9);
        assert!(d.mean_error > 0.0 && d.mean_error < 0.02);
        assert_eq!(map.get_pixel(0, 0)[0], 255);
        assert!(compare(&a, &RgbaImage::new(2, 2)).is_err());
    }
}

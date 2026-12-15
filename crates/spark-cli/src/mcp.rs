//! `spark mcp`: a Model Context Protocol server over stdio (newline-delimited JSON-RPC 2.0).
//!
//! Lets an AI agent drive the whole loop - create, check, test, look at the game, build - without a shell. Projects
//! run in child processes. Visual tools share the CLI's JSON formatters and directly supervise their headless child.
//!
//! Scene and live-game tools (`scene_read`, `scene_apply`, `attach`, `game_control`, `detach`) run in this process:
//! see `mcp_scene.rs` and docs/dev/adr/0006-module-hot-reload-and-mcp-scene-tools.md.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};

use crate::util::*;

/// The protocol versions this server speaks, newest first (tools over newline-delimited JSON-RPC are the same in all).
const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const CURRENT_PROTOCOL: &str = "2026-07-28";
const PROTOCOL_META: &str = "io.modelcontextprotocol/protocolVersion";
const INSTRUCTIONS: &str = "Spark game engine. Loop: spark_new -> edit main.luau / src/*.luau -> spark_check -> spark_test -> spark_screenshot (look at it) -> fix. Read spark_guide agents first. Use spark_api_search / spark_guide instead of guessing names. Numbers must be finite; asset paths stay inside the game folder.";
const AGENTS: &str = include_str!("../../../docs/AI_GUIDE.md");
const RECIPES: &str = include_str!("../../../docs/GAME_RECIPES.md");
const GUIDE: &str = include_str!("../../../docs/SPARK_API.md");
const REFERENCE: &str = include_str!("../../../docs/API_REFERENCE.md");
const SHADERS: &str = include_str!("../../../docs/SPARK_SHADERS.md");

fn path_prop() -> Value {
    json!({ "type": "string", "description": "Game folder (the one with main.luau)" })
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({ "name": name, "description": description, "inputSchema": { "type": "object", "properties": props, "required": required } })
}

pub fn tools() -> Vec<Value> {
    let mut all = base_tools();
    all.extend(crate::mcp_scene::tools());
    all
}

fn visual_frames(minimum: u64) -> Value {
    json!({
        "type": "integer", "minimum": minimum,
        "description": format!("Clamped to {MAX_FRAMES} frames. A clamped response contains frame_limit.requested and frame_limit.applied.")
    })
}

fn base_tools() -> Vec<Value> {
    vec![
        tool(
            "spark_new",
            "Create a new game folder (main.luau, src/, assets/, game.toml, AGENTS.md, docs/).",
            json!({ "path": path_prop(), "template": { "type": "string", "enum": spark_project::template::Template::NAMES } }),
            &["path"],
        ),
        tool(
            "spark_check",
            "Compile every .luau file and run the game headless for N frames (0 = start() only). Returns {ok, profile, requested_frames, frames, seed, types, errors:[{file,line,message}], notes}. Run after every edit.",
            json!({ "path": path_prop(), "frames": { "type": "integer", "minimum": 0, "maximum": MAX_FRAMES }, "seed": { "type": "integer", "minimum": 0, "description": "math.random seed, default 0" }, "types": { "type": "boolean", "description": "also type-check with luau-lsp (fails if the analyzer is missing)" } }),
            &["path"],
        ),
        tool(
            "spark_lint",
            "Static warnings for the traps an agent falls into, without running the game: an action name passed to a key function, an object used after destroy(), game.toml without `spark =`, SSGI or volumetric light without TAA, a decal without depth, an orbit rig with damping, a joint or vehicle on an object without a body, an asset path with the wrong case. Returns {ok:true, warnings, files, findings:[{code,file,line,message,fix}]}; warnings never fail.",
            json!({ "path": path_prop() }),
            &["path"],
        ),
        tool(
            "spark_test",
            "Run scenario tests (tests/*.luau) headless. Returns per-test pass/fail with file:line and the failing step.",
            json!({ "path": path_prop(), "filter": { "type": "string", "description": "only tests whose path contains this nonempty text; no leading '-'" }, "update": { "type": "boolean", "description": "accept changed snapshots (only for intended changes)" } }),
            &["path"],
        ),
        tool(
            "spark_screenshot",
            "Render the game headless and return the picture (PNG). Use the image content; its temporary path is not retained.",
            json!({ "path": path_prop(), "frames": visual_frames(1), "size": { "type": "string", "description": "WIDTHxHEIGHT, default 1280x720" }, "seed": { "type": "integer", "minimum": 0, "description": "math.random seed, default 0" }, "input": { "type": "string", "description": "scripted input file (one event per line)" } }),
            &["path"],
        ),
        tool(
            "spark_inspect",
            "Read the game state after N frames without a window (0 = startup snapshot): every object (position, bounds, in_view, tags, script, body), time, seed and viewport, the named UI widgets, physics (recent collisions), resource counts and the render counters in scene.render. draw_calls, instances and triangles are the 3D pass; canvas_draw_calls and canvas_quads count the 2D canvas (shapes, sprites, text) separately, so a 2D-only game still shows its work. screenshot=true captures the same frame and returns the PNG with the state.",
            json!({ "path": path_prop(), "frames": visual_frames(0), "seed": { "type": "integer", "minimum": 0, "description": "math.random seed, default 0" }, "input": { "type": "string", "description": "scripted input file (one event per line)" }, "size": { "type": "string", "description": "WIDTHxHEIGHT, default 1280x720" }, "screenshot": { "type": "boolean", "description": "also return the picture of the same run" } }),
            &["path"],
        ),
        tool(
            "spark_diagnose",
            "Explain why the scene is not doing what you expect: runs the game headless and returns stable SPK- codes for invisible, collapsed, detached, outside-frustum, hidden-by-parent and idle objects, each with the cause and a fix. why=true answers for one object across physics, animation, render and script instead: each system is ok or one coded verdict that names the dump field it read, plus the cause and the next command to run. Same run as spark_inspect, so seed/input/frames select the state.",
            json!({ "path": path_prop(), "frames": visual_frames(0), "seed": { "type": "integer", "minimum": 0, "description": "math.random seed, default 0" }, "input": { "type": "string", "description": "scripted input file (one event per line)" }, "size": { "type": "string", "description": "WIDTHxHEIGHT, default 1280x720" }, "object": { "type": "string", "description": "an object name: with why the exact name to explain (or a single partial match); otherwise only names containing it (case-insensitive substring)" }, "why": { "type": "boolean", "description": "answer per system for the named object: physics, animation, render and script, each ok or one verdict with its code, field, value, problem and next command" } }),
            &["path"],
        ),
        tool(
            "spark_bench",
            "Run the game headless, draw every frame and report frame times (p50 / p95 / p99 / max) and render counters. draw_calls, instances and triangles are the 3D pass; canvas_draw_calls and canvas_quads count the 2D canvas separately, so a game drawing only shapes, sprites and text still reports what it drew.",
            json!({ "path": path_prop(), "frames": visual_frames(1), "size": { "type": "string", "description": "WIDTHxHEIGHT, default 1280x720" } }),
            &["path"],
        ),
        tool(
            "spark_profile",
            "Run the game headless with profiling on and return per-system CPU time: {frames, mean_ms, systems:[{name, calls, mean_ms, last_ms, share}]}, ordered by descending mean. Names every phase: input, scripts, fixed_update, update, physics, animation, audio, render_submit, scene, other.",
            json!({ "path": path_prop(), "frames": { "type": "integer", "minimum": 1, "maximum": MAX_FRAMES, "description": "frames to measure (default 60)" } }),
            &["path"],
        ),
        tool(
            "spark_report",
            "One headless run that replaces spark_profile + spark_bench + spark_inspect: per-system CPU time, frame times (p50/p95/p99/max), render counters (draw_calls, culled, occluded, instances, triangles, lights_dropped, cluster_overflow for the 3D pass; canvas_draw_calls and canvas_quads for the 2D canvas), physics counters, resource counts and bytes, the scene and the run identity (seed, viewport, frames, engine version) in one JSON. Prefer it over the three calls when you need the numbers of one run.",
            json!({
                "path": path_prop(),
                "frames": { "type": "integer", "minimum": 0, "maximum": MAX_FRAMES, "description": "frames to run (default 60)" },
                "size": { "type": "string", "description": "WIDTHxHEIGHT, default 1280x720" },
                "seed": { "type": "integer", "minimum": 0, "description": "math.random seed, default 0" },
                "input": { "type": "string", "description": "scripted input file (one event per line, see spark_screenshot)" },
            }),
            &["path"],
        ),
        tool(
            "spark_map",
            "Map the scene for an agent: runs the game headless and groups every object by its role (camera, light, body3d, body2d, script, prefab_root, prefab_member, mesh, group) with node id, parent/children, world position, visibility, the components it really has, attached script props and the prefab it came from. Same bytes for the same game and frames.",
            json!({
                "path": path_prop(),
                "frames": { "type": "integer", "minimum": 0, "maximum": MAX_FRAMES, "description": "frames to run before the map (default 60; 0 = after start only)" },
                "summary": { "type": "boolean", "description": "omit listings; keep loaded scenes, counts by role, summary.ui (widgets) and summary.texts (drawn strings including widget labels)" },
            }),
            &["path"],
        ),
        tool(
            "spark_assets",
            "List the assets of a game with stable ids, SHA-256 and who uses each one; unused assets and broken references (with the file that was probably meant). update=true writes spark.assets.toml; rename_from + rename_to move an asset and rewrite every reference (dry_run=true only lists the edits). validate=true checks the whole corpus (registry rows, spark.import_cache and the references in scenes and scripts) and reports every defect with a stable code (SPK-1601 cache row whose file is gone, SPK-1602 stale cache, SPK-1603 unknown guid, SPK-1604 duplicate guid, SPK-1605 wrong kind, SPK-1103 missing path), its cause and a command or a manual repair, bounded to 100 items with a count of the rest; the call fails while a defect remains.",
            json!({
                "path": path_prop(), "update": { "type": "boolean" }, "validate": { "type": "boolean", "description": "check the corpus and report each defect with a code and a repair" },
                "export_plan": { "type": "boolean", "description": "validate the default shipping set and list selected paths without running the game or writing files; SPK-1606 means a local load would be missing in the player" },
                "rename_from": { "type": "string" }, "rename_to": { "type": "string" },
                "dry_run": { "type": "boolean", "description": "preview a rename without writing files (default false)" }
            }),
            &["path"],
        ),
        tool(
            "spark_import",
            "Check texture and glTF caches for a game folder. Read-only unless write=true. A stale or missing cache returns ok=false. Set asset to one exact game-relative path, lod for mesh simplification, color and bc5 for texture compression, force with write to rebuild. spark.import.toml overrides defaults per asset. Model entries include clip names and durations.",
            json!({
                "path": path_prop(),
                "asset": { "type": "string", "description": "one texture or glTF path, relative to the project root (exact case)" },
                "write": { "type": "boolean", "default": false },
                "force": { "type": "boolean" }, "lod": { "type": "boolean" },
                "color": { "type": "string", "enum": ["bc3", "bc7"] },
                "bc5": { "type": "boolean", "description": "enable or disable normal map compression" }
            }),
            &["path"],
        ),
        tool(
            "spark_golden",
            "Compare a headless render with tests/golden.png (tolerant). update=true writes the golden image.",
            json!({ "path": path_prop(), "update": { "type": "boolean" } }),
            &["path"],
        ),
        tool(
            "spark_doctor",
            "Check the environment (GPU, editor, luau-lsp) and, with path, the game's docs / version.",
            json!({ "path": path_prop() }),
            &[],
        ),
        tool(
            "spark_build",
            "Build a player executable (dist/<Name>) with everything packed inside. Validates the game with `spark check` first, so a syntax error fails the build instead of shipping, and validates the asset corpus with `spark assets --validate` too: an invalid asset (a stale or missing spark.import_cache row, an unknown guid, a missing path, or a known dependency excluded from the build, SPK-1606) refuses the build unless allow_broken is set. path is the game folder; out writes the artifacts to that folder instead of dist/; loose keeps the exe and the game files in a folder instead of one packed exe; no_zip skips the .zip / .tar.gz; app also builds a macOS <Name>.app bundle; skip_check packages without validating (assets included); allow_broken packages even when validation fails (reported as a warning); check_frames runs that many frames to validate (0 = start only). The envelope also carries asset_validation: {ok, findings, errors, shown, truncated, items} with the first 10 findings.",
            json!({
                "path": path_prop(),
                "out": { "type": "string", "description": "output folder (default dist/)" },
                "loose": { "type": "boolean", "description": "exe + game files in a folder instead of one packed exe" },
                "no_zip": { "type": "boolean", "description": "skip the .zip / .tar.gz archive" },
                "app": { "type": "boolean", "description": "macOS: also wrap the build in a <Name>.app bundle" },
                "skip_check": { "type": "boolean", "description": "package without validating" },
                "allow_broken": { "type": "boolean", "description": "package even if validation fails (reported as a warning)" },
                "check_frames": { "type": "integer", "minimum": 0, "maximum": MAX_FRAMES, "description": "validate by running N frames (default 0: start only)" },
            }),
            &["path"],
        ),
        tool(
            "spark_docs_refresh",
            "Refresh docs/ and llms.txt to this engine version. Create AGENTS.md if missing.",
            json!({ "path": path_prop() }),
            &["path"],
        ),
        tool(
            "spark_api_search",
            "Search Luau API names, documentation and gameplay terms such as pathfinding or health bar.",
            json!({ "query": { "type": "string" }, "limit": { "type": "integer", "minimum": 1, "maximum": 50 } }),
            &["query"],
        ),
        tool(
            "spark_api_show",
            "Exact signature and docs of one API name, e.g. spawn, Mesh.cube, Object.rotate_x.",
            json!({ "name": { "type": "string" } }),
            &["name"],
        ),
        tool(
            "spark_diff",
            "Compare two PNG screenshots and report the fraction of different pixels.",
            json!({ "before": path_prop(), "after": path_prop() }),
            &["before", "after"],
        ),
        tool(
            "spark_state_diff",
            "Compare two `spark inspect --json` reports: objects added and removed and the fields whose value changed, with the object name and the field path. Use it to check that a fix changed what you meant to change. Identical states answer with empty lists.",
            json!({
                "before": { "type": "string", "description": "a saved `spark inspect --json` report" },
                "after": { "type": "string", "description": "the report of the run after the change" },
            }),
            &["before", "after"],
        ),
        tool(
            "spark_logs",
            "Read what the last run wrote: error.log next to main.luau and any *.log the game wrote (plus crash logs of a packed game), newest file first, each line with its file and line number. Read this when a run failed without a JSON report (windowed crash, packed build).",
            json!({ "path": path_prop(), "tail": { "type": "integer", "minimum": 1, "maximum": 20000, "description": "the last N lines (default 100)" } }),
            &["path"],
        ),
        tool(
            "spark_schema",
            "The machine-readable contract: every component with its fields (Luau type, unit, default), every event name, and every Luau global with its signature. Plan against this instead of guessing names.",
            json!({}),
            &[],
        ),
        tool(
            "spark_migrate",
            "Check scene and prefab formats. Set apply to true to migrate the files.",
            json!({ "path": path_prop(), "apply": { "type": "boolean" } }),
            &["path"],
        ),
        tool(
            "spark_guide",
            "Read Spark documentation. BEFORE writing a game, read topic recipes: complete working examples to copy (a third-person character with jump, enemies walking to the player, menu/pause/saved settings, pick-ups with effects and a score HUD, a 2D platformer, a scenario test). Use pages to list the API pages, then page with a page id to read one; contents lists the guide sections, then guide with a section title reads one. agents is the short AI guide, reference the index of every name, shaders custom WGSL. For a single name use spark_api_show; to find names by what they do use spark_api_search with a short phrase.",
            json!({
                "topic": { "type": "string", "enum": ["agents", "guide", "contents", "pages", "page", "reference", "shaders", "recipes"] },
                "section": { "type": "string", "description": "guide section title (topic guide only)" },
                "page": { "type": "string", "description": "page id from topic pages (topic page only, case-insensitive)" },
            }),
            &["topic"],
        ),
    ]
}

fn guide_sections() -> impl Iterator<Item = (&'static str, &'static str)> {
    GUIDE
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, line))
        })
        .filter_map(|(start, line)| {
            let heading = line.strip_prefix("## ")?.trim_end();
            let end = GUIDE[start + line.len()..].find("\n## ").map_or(GUIDE.len(), |next| start + line.len() + next + 1);
            Some((heading, &GUIDE[start..end]))
        })
}

fn str_arg<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}

fn safe_path(a: &Value, required: bool) -> Result<Option<String>, String> {
    match str_arg(a, "path") {
        Some(p) if p.starts_with('-') => Err("path must not start with '-'".into()),
        Some("") => Err("path is empty".into()),
        Some(p) => Ok(Some(p.to_string())),
        None if required => Err("missing argument: path".into()),
        None => Ok(None),
    }
}

/// The registered codes every MCP tool error carries (SPK-17xx; see `spark_api::codes`).
pub(crate) const MCP_BAD_ARGS: &str = "SPK-1700";
pub(crate) const MCP_NOT_FOUND: &str = "SPK-1701";
pub(crate) const MCP_RUNTIME: &str = "SPK-1702";

/// A tool error message that starts with its registered code, so a text-only client still sees it.
pub(crate) fn coded(code: &str, message: impl std::fmt::Display) -> String {
    format!("{code}: {message}")
}

/// The code of a tool error: any leading registered `SPK-*` code of the message, or [`MCP_BAD_ARGS`] when it has none.
pub(crate) fn tool_error_code(message: &str) -> &'static str {
    crate::util::extract_registered_code(message).unwrap_or(MCP_BAD_ARGS)
}

/// The arguments of a call checked against the tool's own `inputSchema`, so a value the schema rules out (a string
/// for an integer, a number below its minimum, an unknown key, a `size` that is not WIDTHxHEIGHT) is a [`MCP_BAD_ARGS`]
/// error instead of being dropped for the default: a model that sent it would otherwise trust a result it did not ask for.
fn check_args(name: &str, args: &Value) -> Result<(), String> {
    let Some(tool) = tools().into_iter().find(|t| t["name"] == name) else {
        return Ok(()); // unknown tools are reported by `call`
    };
    let Some(args) = args.as_object() else {
        return Err(coded(MCP_BAD_ARGS, "arguments must be an object"));
    };
    let props = tool["inputSchema"]["properties"].as_object().cloned().unwrap_or_default();
    for (key, value) in args {
        let Some(schema) = props.get(key) else {
            let mut known: Vec<&str> = props.keys().map(String::as_str).collect();
            known.sort_unstable();
            return Err(coded(MCP_BAD_ARGS, format!("unknown argument '{key}' for {name} (allowed: {})", known.join(", "))));
        };
        if let Some(problem) = schema_problem(schema, value) {
            return Err(coded(MCP_BAD_ARGS, format!("argument '{key}' of {name}: {problem}")));
        }
        if name == "spark_test" && key == "filter" && value.as_str().is_some_and(|s| s.trim().is_empty() || s.starts_with('-')) {
            return Err(coded(MCP_BAD_ARGS, "filter must be nonempty and must not start with '-' (omit it to run all tests)"));
        }
        if key == "size" && !value.as_str().is_some_and(is_size) {
            return Err(coded(MCP_BAD_ARGS, format!("argument 'size' of {name}: expected WIDTHxHEIGHT like 1280x720, got {value}")));
        }
    }
    Ok(())
}

/// `WIDTHxHEIGHT` with two positive whole numbers.
fn is_size(text: &str) -> bool {
    let Some((w, h)) = text.split_once(['x', 'X']) else { return false };
    [w, h].iter().all(|n| n.parse::<u32>().is_ok_and(|n| n > 0))
}

/// Why `value` does not fit one property schema (`type`, `minimum`, `maximum`, `enum`), or `None`.
fn schema_problem(schema: &Value, value: &Value) -> Option<String> {
    let fits = match schema["type"].as_str() {
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        _ => true,
    };
    if !fits {
        return Some(format!("expected {}, got {value}", schema["type"].as_str().unwrap_or("a value")));
    }
    if let (Some(n), Some(min)) = (value.as_f64(), schema["minimum"].as_f64())
        && n < min
    {
        return Some(format!("{value} is below the minimum {min}"));
    }
    if let (Some(n), Some(max)) = (value.as_f64(), schema["maximum"].as_f64())
        && n > max
    {
        return Some(format!("{value} is above the maximum {max}"));
    }
    if let Some(options) = schema["enum"].as_array()
        && !options.contains(value)
    {
        return Some(format!("{value} is not one of {}", Value::Array(options.clone())));
    }
    None
}

/// `{"ok":false,"code":..,"error":..}`: the text of every tool error, and its `structuredContent`.
fn tool_error(message: &str) -> Value {
    json!({ "ok": false, "code": tool_error_code(message), "error": message })
}

/// True for a folder with `main.luau`, or a `.luau` file (the two forms `spark check` accepts).
pub(crate) fn is_game_path(path: &Path) -> bool {
    if path.is_dir() {
        path.join("main.luau").is_file()
    } else {
        path.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("luau"))
    }
}

/// A required `path` that must already be a game: [`MCP_NOT_FOUND`] before a child starts, so an agent gets the code
/// instead of a report about a missing game.
fn game_arg(a: &Value) -> Result<String, String> {
    let path = safe_path(a, true)?.unwrap_or_default();
    if !is_game_path(Path::new(&path)) {
        return Err(coded(
            MCP_NOT_FOUND,
            format!("no game at '{path}': no main.luau there (pass the folder that contains main.luau; `spark new NAME` creates a game)"),
        ));
    }
    Ok(path)
}

/// A required path that must already exist but is not a game: a scene/prefab file or a folder of them. Missing paths
/// get [`MCP_NOT_FOUND`] before a child starts, like [`game_arg`].
fn existing_arg(a: &Value) -> Result<String, String> {
    let path = safe_path(a, true)?.unwrap_or_default();
    if !Path::new(&path).exists() {
        return Err(coded(MCP_NOT_FOUND, format!("no file or folder at '{path}'")));
    }
    Ok(path)
}

/// The child argv for `spark build`: every key the tool's schema advertises becomes the matching CLI flag, so a key
/// the tool accepts can never be one it silently drops. `path` is required and `--json` is always on.
fn build_args(a: &Value) -> Result<Vec<String>, String> {
    let mut args = vec!["build".to_string(), safe_path(a, true)?.unwrap_or_default(), "--json".to_string()];
    if let Some(out) = str_arg(a, "out") {
        if out.is_empty() || out.starts_with('-') {
            return Err("out must be a nonempty folder path without a leading '-'".into());
        }
        args.extend(["--out".to_string(), out.to_string()]);
    }
    for (key, flag) in
        [("loose", "--loose"), ("no_zip", "--no-zip"), ("app", "--app"), ("skip_check", "--skip-check"), ("allow_broken", "--allow-broken")]
    {
        if a.get(key).and_then(Value::as_bool) == Some(true) {
            args.push(flag.to_string());
        }
    }
    if let Some(n) = a.get("check_frames").and_then(Value::as_u64) {
        args.extend(["--check-frames".to_string(), n.min(MAX_FRAMES).to_string()]);
    }
    Ok(args)
}

/// One generated `docs/api/<id>.md` page, by id: the bytes `spark docs` writes, so `spark_guide` and the shipped
/// pages cannot say different things. An id that is not a page is an error, never a silent fallback.
fn page_markdown(id: &str) -> Result<String, String> {
    let wanted = id.trim();
    let page = spark_api::pages()
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| format!("unknown page '{wanted}'; call spark_guide with topic 'pages' for the ids"))?;
    let file = format!("docs/api/{}.md", page.id);
    spark_api::generated_pages(&spark_api::api(), engine::VERSION)
        .into_iter()
        .find(|(path, _)| *path == file)
        .map(|(_, markdown)| markdown)
        .ok_or_else(|| format!("page '{}' has no generated file", page.id))
}

/// Result of one tool call: text, plus optional PNG bytes.
struct Out {
    text: String,
    image: Option<Vec<u8>>,
    error: bool,
}

fn text(s: String) -> Out {
    Out { text: s, image: None, error: false }
}

/// Longest a tool's child process may run before being killed. A build gets longer.
const TOOL_LIMIT: Duration = Duration::from_secs(300);
const BUILD_LIMIT: Duration = Duration::from_secs(1800);
const TOOL_WORKERS: usize = 4;
const TOOL_QUEUE: usize = 8;
/// Most frames `spark_check`, `spark_map`, `spark_screenshot`, `spark_inspect` and a build's `--check-frames` run.
const MAX_FRAMES: u64 = 3600;

/// A unique temporary PNG for one tool call. Calls run at the same time, so the process id alone is not enough.
fn temp_shot(kind: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("spark-mcp-{kind}-{}-{n}.png", std::process::id()))
}

/// Runs a lightweight read-only/meta tool in-process (catching panics so a bug cannot crash the MCP server).
fn from_in_process(f: impl FnOnce() -> (String, i32) + std::panic::UnwindSafe) -> Out {
    match std::panic::catch_unwind(f) {
        Ok((body, code)) => Out { text: body, image: None, error: code >= EXIT_USAGE },
        Err(_) => Out {
            text: tool_error(&coded(MCP_RUNTIME, "internal panic while executing tool in-process")).to_string(),
            image: None,
            error: true,
        },
    }
}

fn from_child(command: &[String]) -> Out {
    from_child_within(command, TOOL_LIMIT)
}

fn from_child_within(command: &[String], limit: Duration) -> Out {
    let run = std::env::current_exe().map_err(|e| format!("cannot find the spark executable: {e}")).and_then(|exe| {
        let mut cmd = std::process::Command::new(exe);
        cmd.args(command);
        run_limited(cmd, Some(limit))
    });
    match run {
        Ok(c) => child_out(&c),
        Err(e) => Out { text: tool_error(&coded(MCP_RUNTIME, e)).to_string(), image: None, error: true },
    }
}

/// Map a finished child onto a tool result.
///
/// `isError` reserves itself for calls the model cannot fix by reading the result: bad arguments,
/// a broken environment (exit 2) or a timeout. A check/test/screenshot that legitimately finds a
/// problem (exit 1) is a *result* — its JSON carries the structured errors and an agent must read
/// them, not retry the call.
fn child_out(c: &Child) -> Out {
    let failed = c.timed_out || c.code >= EXIT_USAGE;
    let text = c.stdout.trim();
    let body = if text.is_empty() || c.timed_out {
        json!({
            "ok": false,
            "code": MCP_RUNTIME,
            "status": if c.timed_out { "timeout" } else { "failed" },
            "exit_code": c.code,
            "timed_out": c.timed_out,
            "stderr": tail(&c.stderr, 40),
        })
        .to_string()
    } else if failed && structured_content(text).is_none_or(|v| v.get("code").is_none()) {
        // An error envelope that lost its code (old text, a crash on stdout): wrap it, so every tool error has one.
        tool_error(&coded(MCP_RUNTIME, text)).to_string()
    } else {
        text.to_string()
    };
    Out { text: body, image: None, error: failed }
}

/// Run the CLI's visual command on this worker, not in an extra process that could orphan its headless child.
fn visual_tool(name: &str, a: &Value) -> Result<Out, String> {
    let mut args = vec![game_arg(a)?];
    if let Some(frames) = a.get("frames").and_then(Value::as_u64) {
        args.extend(["--frames".into(), frames.min(MAX_FRAMES).to_string()]);
    }
    if let Some(seed) = a.get("seed").and_then(Value::as_u64) {
        args.extend(["--seed".into(), seed.to_string()]);
    }
    for (key, flag) in [("size", "--size"), ("input", "--input"), ("object", "--object")] {
        if let Some(value) = str_arg(a, key) {
            if key == "object" && value.is_empty() {
                return Err("object must not be empty".into());
            }
            if value.starts_with('-') {
                return Err(format!("{key} must not start with '-'"));
            }
            args.extend([flag.into(), value.into()]);
        }
    }
    for (key, flag) in [("why", "--why"), ("update", "--update")] {
        if a.get(key).and_then(Value::as_bool) == Some(true) {
            args.push(flag.into());
        }
    }
    let shot = match name {
        "spark_screenshot" => Some(("--out", temp_shot("shot"))),
        "spark_inspect" if a.get("screenshot").and_then(Value::as_bool) == Some(true) => Some(("--screenshot", temp_shot("inspect"))),
        _ => None,
    };
    if let Some((flag, path)) = &shot {
        args.extend([(*flag).into(), path.display().to_string()]);
    }
    let mut result = from_in_process(move || crate::visual::json_in_process(name, args));
    // Keep the existing visual-tool clamp, but never let a client mistake the final
    // image for a later game state the child was not asked to simulate.
    if let Some(requested) = a.get("frames").and_then(Value::as_u64).filter(|n| *n > MAX_FRAMES)
        && let Some(mut body) = structured_content(&result.text)
    {
        body["frame_limit"] = json!({"requested": requested, "applied": MAX_FRAMES});
        result.text = body.to_string();
    }
    if let Some((_, path)) = shot {
        if !result.error {
            result.image = std::fs::read(&path).ok();
        }
        let _ = std::fs::remove_file(path);
    }
    Ok(result)
}

fn call(name: &str, a: &Value) -> Result<Out, String> {
    if let Some(r) = crate::mcp_scene::call(name, a) {
        return r.map(|(text, error)| Out { text, image: crate::mcp_scene::take_image(), error });
    }
    let s = |v: &str| v.to_string();
    let path = |req| safe_path(a, req);
    Ok(match name {
        "spark_new" => {
            let p = safe_path(a, true)?.unwrap_or_default();
            let mut args = vec![s("new"), p, s("--json")];
            if let Some(t) = str_arg(a, "template") {
                args.extend([s("--template"), t.to_string()]);
            }
            from_child(&args)
        }
        "spark_check" => {
            let frames = a.get("frames").and_then(Value::as_u64).unwrap_or(60).min(MAX_FRAMES);
            let seed = a.get("seed").and_then(Value::as_u64).unwrap_or(0);
            let mut args = vec![s("check"), game_arg(a)?, s("--json"), s("--frames"), frames.to_string(), s("--seed"), seed.to_string()];
            if a.get("types").and_then(Value::as_bool) == Some(true) {
                args.push(s("--types"));
            }
            from_child(&args)
        }
        "spark_lint" => from_child(&[s("lint"), game_arg(a)?, s("--json")]),
        "spark_test" => {
            let mut args = vec![s("test"), game_arg(a)?, s("--json")];
            if let Some(f) = str_arg(a, "filter") {
                args.push(f.to_string());
            }
            if a.get("update").and_then(Value::as_bool) == Some(true) {
                args.push(s("--update"));
            }
            from_child(&args)
        }
        "spark_screenshot" | "spark_inspect" | "spark_diagnose" | "spark_bench" | "spark_golden" => visual_tool(name, a)?,
        "spark_profile" => {
            let mut args = vec![s("profile"), game_arg(a)?, s("--json")];
            if let Some(n) = a.get("frames").and_then(Value::as_u64) {
                args.extend([s("--frames"), n.clamp(1, MAX_FRAMES).to_string()]);
            }
            from_child(&args)
        }
        "spark_report" => {
            // One run, one document: the counters of the same frames as the CPU profile and the scene.
            let mut args = vec![s("report"), game_arg(a)?, s("--json")];
            if let Some(n) = a.get("frames").and_then(Value::as_u64) {
                args.extend([s("--frames"), n.min(MAX_FRAMES).to_string()]);
            }
            if let Some(sz) = str_arg(a, "size").filter(|z| z.chars().all(|c| c.is_ascii_digit() || c == 'x' || c == 'X')) {
                args.extend([s("--size"), sz.to_string()]);
            }
            if let Some(n) = a.get("seed").and_then(Value::as_u64) {
                args.extend([s("--seed"), n.to_string()]);
            }
            if let Some(f) = str_arg(a, "input") {
                if f.starts_with('-') {
                    return Err("input must not start with '-'".into());
                }
                args.extend([s("--input"), f.to_string()]);
            }
            from_child(&args)
        }
        "spark_map" => {
            let frames = a.get("frames").and_then(Value::as_u64).unwrap_or(60).min(MAX_FRAMES);
            let mut args = vec![s("map"), game_arg(a)?, s("--json"), s("--frames"), frames.to_string()];
            if a.get("summary").and_then(Value::as_bool) == Some(true) {
                args.push(s("--summary"));
            }
            from_child(&args)
        }
        "spark_assets" => {
            // Reject old clients even when dispatch is called without the public schema check.
            if a.get("starter").is_some() {
                return Err("starter kits were removed; import your own assets instead".into());
            }
            let mut args = vec![s("assets"), game_arg(a)?, s("--json")];
            let update = a["update"] == true;
            let export = a["export_plan"] == true;
            let validate = a["validate"] == true || export;
            let rename = match (str_arg(a, "rename_from"), str_arg(a, "rename_to")) {
                (Some(from), Some(to)) if [from, to].iter().all(|p| !p.is_empty() && !p.starts_with('-')) => Some((from, to)),
                (None, None) => None,
                _ => return Err("supply both rename_from and rename_to as nonempty paths without a leading '-'".into()),
            };
            if [update, validate, rename.is_some()].into_iter().filter(|v| *v).count() > 1 {
                return Err("choose one of update, validate/export_plan or rename".into());
            }
            if update {
                args.push(s("--update"));
            }
            if validate {
                args.push(s(if export { "--export-plan" } else { "--validate" }));
            }
            if let Some((from, to)) = rename {
                args.extend([s("--rename"), s(from), s(to)]);
            }
            if a["dry_run"] == true {
                if rename.is_none() {
                    return Err("dry_run needs rename_from and rename_to".into());
                }
                args.push(s("--dry-run"));
            }
            from_child(&args)
        }
        "spark_import" => {
            let mut args = vec![s("import"), game_arg(a)?, s("--json")];
            if let Some(asset) = str_arg(a, "asset") {
                if asset.is_empty() || asset.starts_with('-') {
                    return Err("asset must be a nonempty game-relative path without a leading '-'".into());
                }
                args.extend([s("--asset"), s(asset)]);
            }
            if a["write"] != true {
                if a["force"] == true {
                    return Err("force rebuilds a cache; it requires write=true".into());
                }
                args.push(s("--check"));
            } else if a["force"] == true {
                args.push(s("--force"));
            }
            if a["lod"] == true {
                args.push(s("--lod"));
            }
            if let Some(color) = str_arg(a, "color") {
                args.push(format!("--{color}"));
            }
            if let Some(bc5) = a["bc5"].as_bool() {
                args.push(s(if bc5 { "--bc5" } else { "--no-bc5" }));
            }
            from_child(&args)
        }
        "spark_doctor" => {
            let mut args = vec![s("doctor"), s("--json")];
            args.extend(path(false)?);
            from_child(&args)
        }
        "spark_build" => {
            let args = build_args(a)?;
            game_arg(a)?;
            from_child_within(&args, BUILD_LIMIT)
        }
        "spark_docs_refresh" => from_child(&[s("docs"), game_arg(a)?, s("--json")]),
        "spark_api_search" => {
            let q = str_arg(a, "query").ok_or("missing argument: query")?.to_string();
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(8) as usize;
            from_in_process(move || {
                let (v, code) = crate::api_cmd::search_json(&q, limit);
                (v.to_string(), code)
            })
        }
        "spark_api_show" => {
            let n = str_arg(a, "name").filter(|n| !n.starts_with('-')).ok_or("missing argument: name")?.to_string();
            from_in_process(move || {
                let (v, code) = crate::api_cmd::show_json(&n);
                (v.to_string(), code)
            })
        }
        "spark_diff" => {
            let png = |key| {
                str_arg(a, key)
                    .filter(|p| !p.is_empty() && !p.starts_with('-'))
                    .ok_or_else(|| format!("{key} must be a nonempty PNG path without a leading '-'"))
            };
            from_child(&[s("diff"), s(png("before")?), s(png("after")?), s("--json")])
        }
        "spark_state_diff" => {
            let file = |key| {
                str_arg(a, key)
                    .filter(|p| !p.is_empty() && !p.starts_with('-'))
                    .ok_or_else(|| format!("{key} must be a nonempty inspect report path without a leading '-'"))
            };
            // Exit 1 means "the states differ" - a result an agent reads, not a tool error.
            from_child(&[s("state-diff"), s(file("before")?), s(file("after")?), s("--json")])
        }
        "spark_logs" => {
            let mut args = vec![s("logs"), game_arg(a)?, s("--json")];
            if let Some(n) = a.get("tail").and_then(Value::as_u64) {
                args.extend([s("--tail"), n.clamp(1, 20_000).to_string()]);
            }
            from_child(&args)
        }
        "spark_schema" => from_in_process(|| (crate::schema_cmd::schema().to_string(), EXIT_OK)),
        "spark_migrate" => {
            let mut args = vec![s("migrate"), existing_arg(a)?, s("--json")];
            if a.get("apply").and_then(Value::as_bool) != Some(true) {
                args.push(s("--check"));
            }
            from_child(&args)
        }
        "spark_guide" => match str_arg(a, "topic") {
            Some("agents") => text(AGENTS.to_string()),
            Some("guide") => match str_arg(a, "section") {
                None => text(GUIDE.to_string()),
                Some(title) => {
                    let (_, body) = guide_sections()
                        .find(|(heading, _)| heading.eq_ignore_ascii_case(title.trim()))
                        .ok_or_else(|| format!("unknown guide section '{title}'; call spark_guide with topic 'contents'"))?;
                    text(body.trim_end().to_string())
                }
            },
            Some("contents") => text(guide_sections().map(|(heading, _)| heading).collect::<Vec<_>>().join("\n")),
            Some("pages") => text(
                spark_api::pages()
                    .iter()
                    .map(|page| format!("{} - {} - {}", page.id, page.title, page.summary))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Some("page") => {
                let id = str_arg(a, "page").ok_or("missing argument: page (topic 'pages' lists the ids)")?;
                text(page_markdown(id)?)
            }
            Some("recipes") => text(RECIPES.to_string()),
            Some("reference") => text(REFERENCE.to_string()),
            Some("shaders") => text(SHADERS.to_string()),
            _ => {
                return Err("topic must be agents, guide, contents, pages, page, reference, shaders or recipes".into());
            }
        },
        other => return Err(format!("unknown tool '{other}'")),
    })
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn requested_protocol(req: &Value) -> Option<&Value> {
    req.pointer("/params/_meta").and_then(|meta| meta.get(PROTOCOL_META))
}

fn modern_request(req: &Value) -> bool {
    requested_protocol(req).and_then(Value::as_str) == Some(CURRENT_PROTOCOL)
}

fn supported_protocols() -> Vec<&'static str> {
    std::iter::once(CURRENT_PROTOCOL).chain(PROTOCOLS.iter().copied()).collect()
}

fn protocol_error(req: &Value) -> Option<Value> {
    let version = requested_protocol(req)?;
    let id = req.get("id")?;
    if modern_request(req) {
        return None;
    }
    Some(json!({
        "jsonrpc": "2.0", "id": id, "error": {
            "code": -32022, "message": "Unsupported protocol version",
            "data": {"supported": supported_protocols(), "requested": version},
        },
    }))
}

fn wire_response(mut response: Value, modern: bool) -> Value {
    if modern && let Some(result) = response.get_mut("result") {
        result["resultType"] = json!("complete");
        result["_meta"]["io.modelcontextprotocol/serverInfo"] = json!({"name": "spark", "version": engine::VERSION});
    }
    response
}

/// One request -> at most one response (notifications have none).
pub fn handle(req: &Value) -> Option<Value> {
    if let Some(error) = protocol_error(req) {
        return Some(error);
    }
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = id?; // no id = a notification (e.g. notifications/initialized): no reply
    let modern = modern_request(req);
    let response = match method {
        "server/discover" if modern => json!({ "jsonrpc": "2.0", "id": id, "result": {
            "supportedVersions": supported_protocols(),
            "capabilities": { "tools": {} },
            "instructions": INSTRUCTIONS,
        } }),
        "initialize" if !modern => {
            // A version we know is answered with itself, anything else with ours: the client decides whether it can go on.
            let asked = req.pointer("/params/protocolVersion").and_then(Value::as_str);
            let version = asked.and_then(|a| PROTOCOLS.iter().find(|p| **p == a)).unwrap_or(&PROTOCOLS[0]);
            json!({ "jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "spark", "version": engine::VERSION },
                "instructions": INSTRUCTIONS,
            } })
        }
        "ping" if !modern => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools() } }),
        "tools/call" => {
            let name = req.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
            let args = req.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
            tool_response(&id, name, &args)
        }
        _ => rpc_error(id, -32601, &format!("method not found: {method}")),
    };
    Some(wire_response(response, modern))
}

/// The JSON object a tool's text answer contains, for `structuredContent`. Non-JSON text (a guide
/// section, a log) has none.
fn structured_content(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object)
}

fn tool_error_response(id: &Value, body: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": {
        "content": [{ "type": "text", "text": body.to_string() }],
        "isError": true,
        "structuredContent": body,
    } })
}

/// The `result` of one `tools/call`: text plus, if the tool made a picture, the PNG.
///
/// When the tool's answer is a JSON object it is also returned as `structuredContent`, so a client
/// can read fields without parsing the text blob and a model can rely on the shape.
fn tool_response(id: &Value, name: &str, args: &Value) -> Value {
    // Validate before touching the filesystem or waiting on another call's folder lock. In particular a guide
    // request with an unsupported path must never block the input reader.
    if let Err(e) = check_args(name, args) {
        return tool_error_response(id, tool_error(&e));
    }
    // Two tools that write inside one game (`test` + `screenshot`, `build` + `golden`) must not overlap: the
    // server answers calls on worker threads, so a model will issue them together. Read-only tools skip this.
    let budget = child_budget();
    let _held = crate::mcp_lock::hold(name, args, budget.as_deref());
    if budget.is_some_and(|budget| budget.interrupted()) {
        return timeout_response(id);
    }
    match call(name, args) {
        Ok(o) => {
            let mut content = vec![json!({ "type": "text", "text": o.text })];
            if let Some(png) = o.image {
                content.push(json!({ "type": "image", "data": spark_devtools::base64_encode(&png), "mimeType": "image/png" }));
            }
            let mut result = json!({ "content": content, "isError": o.error });
            if let Some(structured) = structured_content(&o.text) {
                result["structuredContent"] = structured;
            }
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        // Bad arguments are reported to the model as a tool error, so it can correct itself. The JSON (and its
        // `structuredContent` twin) carries the registered code, like every CLI `--json` error.
        Err(e) => tool_error_response(id, tool_error(&e)),
    }
}

/// Only stateless, in-memory lookups may run on the reader. Scene tools share a dedicated serial worker:
/// their session, undo tokens and pending screenshot are thread-local.
fn queued_tool(req: &Value) -> Option<(&str, &Value)> {
    if req.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    let id = req.get("id")?;
    let name = req.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
    (!matches!(name, "spark_guide" | "spark_schema" | "spark_api_search" | "spark_api_show")).then_some((name, id))
}

fn timeout_response(id: &Value) -> Value {
    tool_error_response(
        id,
        json!({
            "ok": false,
            "code": MCP_RUNTIME,
            "status": "timeout",
            "timed_out": true,
            "exit_code": EXIT_FAILED,
            "stderr": "",
        }),
    )
}

/// A batch is an envelope, not a way around dispatch. Its last completion emits all non-cancelled replies
/// in input order. Notifications count as completed entries with no reply.
struct Batch {
    remaining: usize,
    replies: Vec<Option<Value>>,
}

struct BatchPart {
    batch: Arc<Mutex<Batch>>,
    index: usize,
}

struct Ticket {
    id: Value,
    budget: Arc<ChildBudget>,
    modern: bool,
    part: Option<BatchPart>,
}

struct Work {
    name: String,
    args: Value,
    ticket: Arc<Ticket>,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Work>,
    active: HashMap<String, Arc<Ticket>>,
    draining: bool,
}

impl Queue {
    /// Removing the ticket under the queue lock gives exactly one of completion, timeout or cancellation
    /// ownership of the reply. A late worker cannot retire a reused request id.
    fn retire(&mut self, ticket: &Arc<Ticket>) -> bool {
        let key = ticket.id.to_string();
        if !self.active.get(&key).is_some_and(|active| Arc::ptr_eq(active, ticket)) {
            return false;
        }
        self.active.remove(&key);
        self.pending.retain(|job| !Arc::ptr_eq(&job.ticket, ticket));
        true
    }

    fn take(&mut self, scene: bool) -> Option<Work> {
        let index = self.pending.iter().position(|job| crate::mcp_scene::owns(&job.name) == scene)?;
        self.pending.remove(index)
    }
}

struct Dispatcher<W> {
    out: Mutex<W>,
    closed: AtomicBool,
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl<W: Write> Dispatcher<W> {
    fn new(out: W) -> Self {
        Self { out: Mutex::new(out), closed: AtomicBool::new(false), queue: Mutex::new(Queue::default()), changed: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Never hold the queue lock while encoding or writing a result (a screenshot can be large).
    fn reply(&self, part: Option<&BatchPart>, mut response: Option<Value>) {
        if let Some(part) = part {
            let mut batch = part.batch.lock().unwrap_or_else(|e| e.into_inner());
            batch.replies[part.index] = response;
            batch.remaining -= 1;
            if batch.remaining != 0 {
                return;
            }
            let replies: Vec<Value> = batch.replies.drain(..).flatten().collect();
            response = (!replies.is_empty()).then_some(Value::Array(replies));
        }
        let Some(response) = response else { return };
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if writeln!(out, "{response}").and_then(|_| out.flush()).is_err() {
            self.closed.store(true, Ordering::Relaxed);
            self.shutdown();
        }
    }

    fn finish(&self, ticket: &Ticket, response: Value) {
        self.reply(ticket.part.as_ref(), Some(wire_response(response, ticket.modern)));
    }

    fn cancel(&self, id: &Value) {
        let mut queue = self.lock();
        let Some(ticket) = queue.active.get(&id.to_string()).cloned() else { return };
        ticket.budget.cancel();
        queue.retire(&ticket);
        drop(queue);
        self.changed.notify_all();
        self.reply(ticket.part.as_ref(), None);
    }

    fn dispatch(&self, req: &Value, part: Option<BatchPart>) {
        let immediate = |response| self.reply(part.as_ref(), response);
        if let Some(error) = protocol_error(req) {
            return immediate(Some(error));
        }
        if req.get("method").and_then(Value::as_str) == Some("notifications/cancelled") && req.get("id").is_none() {
            if let Some(id) = req.pointer("/params/requestId") {
                self.cancel(id);
            }
            return immediate(None);
        }
        // Only this reader admits requests. The workers and deadline monitor can only remove them.
        if let Some(id) = req.get("id") {
            let duplicate = self.lock().active.contains_key(&id.to_string());
            if duplicate {
                return immediate(Some(rpc_error(id.clone(), -32600, "request id is already in flight")));
            }
        }
        let Some((name, id)) = queued_tool(req) else {
            return immediate(handle(req));
        };
        let modern = modern_request(req);
        let mut queue = self.lock();
        if queue.pending.len() >= TOOL_QUEUE || queue.draining {
            drop(queue);
            let mut body = tool_error(&coded(MCP_RUNTIME, "tool queue is full; retry after a running call finishes"));
            body["status"] = json!("busy");
            return immediate(Some(wire_response(tool_error_response(id, body), modern)));
        }
        let limit = if name == "spark_build" { BUILD_LIMIT } else { TOOL_LIMIT };
        let ticket = Arc::new(Ticket { id: id.clone(), budget: Arc::new(ChildBudget::new(limit)), modern, part });
        let args = req.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
        queue.active.insert(id.to_string(), Arc::clone(&ticket));
        queue.pending.push_back(Work { name: name.into(), args, ticket });
        drop(queue);
        self.changed.notify_all();
    }

    fn receive(&self, req: Value) {
        match req {
            Value::Array(requests) if requests.is_empty() => self.reply(None, Some(rpc_error(Value::Null, -32600, "empty batch"))),
            Value::Array(requests) => {
                let batch = Arc::new(Mutex::new(Batch { remaining: requests.len(), replies: vec![None; requests.len()] }));
                for (index, req) in requests.iter().enumerate() {
                    self.dispatch(req, Some(BatchPart { batch: Arc::clone(&batch), index }));
                }
            }
            req => self.dispatch(&req, None),
        }
    }

    fn next(&self, scene: bool) -> Option<Work> {
        let mut queue = self.lock();
        loop {
            if let Some(job) = queue.take(scene) {
                return Some(job);
            }
            if queue.draining {
                return None;
            }
            queue = self.changed.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn worker(&self, scene: bool) {
        while let Some(Work { name, args, ticket }) = self.next(scene) {
            let response =
                std::panic::catch_unwind(|| with_child_budget(Arc::clone(&ticket.budget), || tool_response(&ticket.id, &name, &args)))
                    .unwrap_or_else(|_| {
                        tool_error_response(&ticket.id, tool_error(&coded(MCP_RUNTIME, "internal panic while executing tool")))
                    });
            let owns_reply = self.lock().retire(&ticket);
            self.changed.notify_all();
            let expired = ticket.budget.expired();
            // The caller must not end up with a live session whose successful attach response was discarded.
            if (!owns_reply || expired) && name == "attach" && response.pointer("/result/structuredContent/ok") == Some(&Value::Bool(true))
            {
                crate::mcp_scene::end();
            }
            if owns_reply {
                self.finish(&ticket, if expired { timeout_response(&ticket.id) } else { response });
            }
        }
        if scene {
            crate::mcp_scene::end();
        }
    }

    /// Deadlines apply even if every project worker is occupied by a longer build. Sleep until the earliest
    /// deadline or a queue change, not until a worker happens to become available.
    fn deadlines(&self) {
        let mut queue = self.lock();
        loop {
            let Some(ticket) = queue.active.values().min_by_key(|ticket| ticket.budget.remaining()).cloned() else {
                if queue.draining {
                    return;
                }
                queue = self.changed.wait(queue).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            let remaining = ticket.budget.remaining();
            if remaining.is_zero() {
                queue.retire(&ticket);
                drop(queue);
                self.finish(&ticket, timeout_response(&ticket.id));
                queue = self.lock();
            } else {
                queue = self.changed.wait_timeout(queue, remaining).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
    }

    fn shutdown(&self) {
        let mut queue = self.lock();
        queue.draining = true;
        // EOF drains accepted requests. A broken output pipe, on the other hand, has no reader left.
        if self.closed.load(Ordering::Relaxed) {
            for ticket in queue.active.values() {
                ticket.budget.cancel();
            }
            queue.active.clear();
            queue.pending.clear();
        }
        drop(queue);
        self.changed.notify_all();
    }
}

pub fn run(args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "usage: spark mcp\n\nModel Context Protocol server on stdin/stdout (JSON-RPC, one message per line).\nAdd it to an agent, e.g. Claude Code: claude mcp add spark -- spark mcp"
        );
        return EXIT_OK;
    }
    let dispatcher = Dispatcher::new(std::io::stdout());
    std::thread::scope(|scope| {
        let server = &dispatcher;
        for index in 0..TOOL_WORKERS + 2 {
            let worker = std::thread::Builder::new().name(format!("spark-mcp-{index}")).spawn_scoped(scope, move || match index {
                TOOL_WORKERS => server.worker(true),
                i if i < TOOL_WORKERS => server.worker(false),
                _ => server.deadlines(),
            });
            if let Err(error) = worker {
                eprintln!("spark mcp: cannot start worker: {error}");
                server.shutdown();
                return EXIT_FAILED;
            }
        }
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if server.closed.load(Ordering::Relaxed) {
                break;
            }
            if !line.trim().is_empty() {
                match serde_json::from_str(&line) {
                    Ok(req) => server.receive(req),
                    Err(e) => server.reply(None, Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}")))),
                }
            }
        }
        server.shutdown();
        EXIT_OK
    })
}

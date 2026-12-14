//! `spark lint path/to/game [--json]`: static warnings for traps an AI agent falls into.
//!
//! The checks are deliberately conservative text checks: a finding names a real piece of code and a fix, and a construct
//! the lint cannot judge (a path built at run time, an action bound from save data) is left alone. Findings are warnings:
//! they never change `spark lint`'s exit code (0), and `spark check` prints them as notes next to its errors.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::util::{EXIT_OK, EXIT_USAGE, json_error, print_json, take_flag};

/// `input.pressed("jump")` where `jump` was bound with `input.bind`.
const KEY_ACTION: &str = "SPK-1105";
/// A destroyed object handle used again.
const USE_AFTER_DESTROY: &str = "SPK-1106";
/// `game.toml` without the `spark = "..."` engine version.
pub const MANIFEST_SPARK: &str = "SPK-1107";
/// SSGI or volumetric light without TAA.
const NOISY_WITHOUT_TAA: &str = "SPK-1108";
/// A decal box with no depth.
const DECAL_DEPTH: &str = "SPK-1109";
/// Damping on an orbit rig (follow only).
const ORBIT_DAMPING: &str = "SPK-1110";
/// A joint or vehicle on an object spawned without a body.
const PHYS_NO_BODY: &str = "SPK-1111";
/// An asset path whose case differs from the file on disk.
const ASSET_CASE: &str = "SPK-1112";

/// Folders whose files are not part of the game (same list as `spark check`).
const SKIP_DIRS: &[&str] = &["dist", "target", "node_modules", "screenshots"];

/// Extensions that name an asset; only a string ending in one is checked for case.
const ASSET_EXTS: &[&str] =
    &["hdr", "exr", "ktx2", "gltf", "glb", "fbx", "obj", "wav", "ogg", "mp3", "flac", "ttf", "otf", "wgsl", "scene", "prefab"];

const USAGE: &str = "usage: spark lint path/to/game [--json]\n\
                     Static warnings for traps: action names passed to key functions, objects used after destroy(),\n\
                     game.toml without `spark =`, SSGI/volumetric light without TAA, decals without depth, orbit rigs\n\
                     with damping, joints/vehicles on objects without a body, and asset paths with the wrong case.";

/// One static warning: the stable code, where it is and what to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub code: &'static str,
    pub file: String,
    pub line: Option<u32>,
    pub message: String,
    pub fix: String,
}

impl Finding {
    fn new(code: &'static str, file: &str, line: usize, message: String, fix: impl Into<String>) -> Self {
        Self { code, file: file.to_string(), line: Some(line as u32), message, fix: fix.into() }
    }
}

/// The result of one `spark lint` run.
#[derive(Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// `.luau` files read.
    pub files: usize,
}

impl Report {
    pub fn to_json(&self) -> String {
        let findings: Vec<Value> = self
            .findings
            .iter()
            .map(|f| {
                json!({
                    "code": f.code,
                    "file": f.file,
                    "line": f.line,
                    "message": f.message,
                    "fix": f.fix,
                })
            })
            .collect();
        json!({
            "command": "lint",
            "ok": true,
            "warnings": findings.len(),
            "files": self.files,
            "findings": findings,
        })
        .to_string()
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut rest = args.to_vec();
    let json = take_flag(&mut rest, "--json");
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return EXIT_OK;
    }
    let mut game = None;
    for a in &rest {
        if a.starts_with("--") {
            return usage(json, &format!("unexpected argument '{a}'"));
        }
        if game.is_some() {
            return usage(json, "pass one game folder");
        }
        game = Some(PathBuf::from(a));
    }
    let game = game.unwrap_or_else(|| PathBuf::from("."));
    let dir = match game_dir(&game) {
        Ok(dir) => dir,
        Err(e) => return usage(json, &e),
    };
    let report = check(&dir);
    if json {
        print_json(&serde_json::from_str(&report.to_json()).unwrap_or_else(|_| json!({ "command": "lint", "ok": true })));
    } else {
        for f in &report.findings {
            match f.line {
                Some(line) => println!("{}:{line}: {} {}", f.file, f.code, f.message),
                None => println!("{}: {} {}", f.file, f.code, f.message),
            }
            println!("  fix: {}", f.fix);
        }
        if report.findings.is_empty() {
            println!("spark lint: no warnings ({} files)", report.files);
        } else {
            println!(
                "spark lint: {} warning(s) in {} files (they do not fail; `spark check` prints them as notes)",
                report.findings.len(),
                report.files
            );
        }
    }
    EXIT_OK
}

fn usage(json: bool, message: &str) -> i32 {
    if json {
        print_json(&json_error("lint", message));
    } else {
        eprintln!("spark lint: {message}\n{USAGE}");
    }
    EXIT_USAGE
}

/// The game folder of `path` (a folder or its `main.luau`); an error names the fix like `spark map` does.
fn game_dir(path: &Path) -> Result<PathBuf, String> {
    let dir = if path.is_dir() { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")) };
    if !dir.join("main.luau").is_file() {
        return Err(format!(
            "SPK-1400: not a game folder: '{}' has no main.luau (pass the game folder, or create one with `spark new NAME`)",
            dir.display()
        ));
    }
    Ok(dir.canonicalize().unwrap_or(dir))
}

/// Every warning of the game at `dir`.
pub fn check(dir: &Path) -> Report {
    let mut report = Report::default();
    let sources = luau_sources(dir);
    report.files = sources.len();
    check_manifest(dir, &mut report);
    check_scripts(&sources, &mut report);
    check_asset_case(dir, &mut report);
    report
}

/// `(relative path with '/', text)` for every `.luau` file of the game, matching `spark check`'s walk.
fn luau_sources(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    crate::util::walk_files(
        dir,
        &|name| !name.starts_with('.') && !SKIP_DIRS.contains(&name),
        &|_, name| !name.starts_with('.') && name.ends_with(".luau") && !name.ends_with(".d.luau"),
        &mut found,
    );
    found
        .into_iter()
        .filter_map(|path| {
            let rel = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let text = std::fs::read_to_string(&path).ok()?;
            Some((rel, text))
        })
        .collect()
}

fn check_manifest(dir: &Path, report: &mut Report) {
    let path = dir.join("game.toml");
    if !path.is_file() {
        return;
    }
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let has_spark = text.lines().any(|line| {
        let line = line.trim_start();
        line.strip_prefix("spark").is_some_and(|rest| rest.trim_start().starts_with('=') && !rest.trim_start().starts_with("=="))
    });
    if !has_spark {
        report.findings.push(Finding::new(
            MANIFEST_SPARK,
            "game.toml",
            1,
            "game.toml has no `spark = \"...\"`: a different engine version cannot warn about API changes".into(),
            format!("add `spark = \"{}\"` (the engine version this game was written for)", spark_project::template::engine_minor()),
        ));
    }
}

fn check_scripts(sources: &[(String, String)], report: &mut Report) {
    let actions = bound_actions(sources);
    let taa_on = sources.iter().any(|(_, src)| {
        let scan = scan(src);
        assignments(&scan, src, "graphics.taa").into_iter().any(|(_, value)| is_true(&value))
    });
    for (file, src) in sources {
        let scan = scan(src);
        check_key_functions(file, src, &scan, &actions, report);
        check_destroyed_uses(file, src, &scan, report);
        check_noisy_lighting(file, src, &scan, taa_on, report);
        check_decal_depth(file, src, &scan, report);
        check_orbit_damping(file, src, &scan, report);
        check_physics_body(file, src, &scan, report);
    }
}

/// Action names bound anywhere in the game: `input.bind("jump", ...)` and the keys of `input.bind({ ... })`.
fn bound_actions(sources: &[(String, String)]) -> BTreeSet<String> {
    let mut actions = BTreeSet::new();
    for (_, src) in sources {
        let scan = scan(src);
        for (_, open, close) in calls(src, &scan, "input.bind") {
            let j = skip_space(src.as_bytes(), open + 1);
            if src.as_bytes().get(j) == Some(&b'{') {
                actions.extend(table_keys(src, &scan, j, close));
            } else if let Some((_, name)) = string_arg(src, j) {
                actions.insert(name);
            }
        }
    }
    actions
}

/// The top-level `key =` names of the table at `open` (its matching `}` is at most `limit`).
fn table_keys(src: &str, scan: &Scan, open: usize, limit: usize) -> Vec<String> {
    let b = src.as_bytes();
    let Some(close) = matching(src, scan, open, b'{', b'}').filter(|c| *c <= limit) else { return Vec::new() };
    let mut out = Vec::new();
    let mut i = open + 1;
    while i < close {
        if !scan.code.get(i).copied().unwrap_or(false) {
            i += 1;
            continue;
        }
        match b[i] {
            b'{' => match matching(src, scan, i, b'{', b'}') {
                Some(end) => i = end + 1,
                None => break,
            },
            b'"' | b'\'' => {
                // `["jump"] = ...`: a quoted key inside brackets.
                if let Some((end, text)) = string_arg(src, i) {
                    let after = skip_space(b, end);
                    if b.get(after) == Some(&b']') {
                        let equals = skip_space(b, after + 1);
                        if b.get(equals) == Some(&b'=') && b.get(equals + 1) != Some(&b'=') {
                            out.push(text);
                        }
                    }
                    i = end;
                } else {
                    i += 1;
                }
            }
            c if is_ident_start(c) => {
                let start = i;
                while i < close && is_ident_byte(b[i]) {
                    i += 1;
                }
                let name = &src[start..i];
                let after = skip_space(b, i);
                if b.get(after) == Some(&b'=') && b.get(after + 1) != Some(&b'=') {
                    out.push(name.to_string());
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn check_key_functions(file: &str, src: &str, scan: &Scan, actions: &BTreeSet<String>, report: &mut Report) {
    // `(key function, action function to use instead)`.
    const KEY_FUNCTIONS: &[(&str, &str)] = &[
        ("input.pressed", "input.action_pressed"),
        ("input.down", "input.action"),
        ("input.released", "input.action_released"),
        ("input.repeated", "input.action"),
    ];
    for (needle, action_fn) in KEY_FUNCTIONS {
        for (start, open, _) in calls(src, scan, needle) {
            let Some((_, name)) = string_arg(src, skip_space(src.as_bytes(), open + 1)) else { continue };
            if !actions.contains(&name) {
                continue;
            }
            report.findings.push(Finding::new(
                KEY_ACTION,
                file,
                line_of(src, start),
                format!("{needle}(\"{name}\"): '{name}' is a bound action, not a key, so this is always false"),
                format!("use `{action_fn}(\"{name}\")` (actions: input.action, action_pressed, action_released, strength)"),
            ));
        }
    }
}

fn check_destroyed_uses(file: &str, src: &str, scan: &Scan, report: &mut Report) {
    let starts = line_starts(src);
    for (start, _, _) in calls(src, scan, ":destroy") {
        let Some(name) = receiver(src, start) else { continue };
        let at = line_of(src, start);
        let indent = indent_of(src, starts[at - 1]);
        let mut found = None;
        for line_index in at..starts.len() {
            let begin = starts[line_index];
            if line_index + 1 == at {
                continue;
            }
            let end = starts.get(line_index + 1).copied().unwrap_or(src.len());
            let text = &src[begin..end];
            if reassigns(text, &name) && indent_of(src, begin) <= indent {
                break;
            }
            // A line back at the left margin leaves the top-level function the destroy() was in: a later function's
            // local of the same name is another handle.
            if indent > 0 && indent_of(src, begin) == 0 && !text.trim().is_empty() {
                break;
            }
            if uses_handle(src, scan, begin, end, &name) && indent_of(src, begin) <= indent {
                found = Some(line_index + 1);
                break;
            }
        }
        if let Some(use_line) = found {
            report.findings.push(Finding::new(
                USE_AFTER_DESTROY,
                file,
                at,
                format!("'{name}' is destroyed here and its handle is used again at line {use_line}"),
                format!("gate the later use with `{name}:exists()`, or clear/reassign `{name}` after destroy()"),
            ));
        }
    }
}

/// The identifier right before `:destroy` (the receiver of the call).
fn receiver(src: &str, colon: usize) -> Option<String> {
    let b = src.as_bytes();
    let mut end = colon;
    while end > 0 && b[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_ident_byte(b[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    let name = &src[start..end];
    // A chain like `self.child:destroy()` uses the last identifier; the check still works on it.
    Some(name.to_string())
}

/// Does the line at `begin..end` read `name.field` or call `name:method()`, other than `exists`/`destroy`?
fn uses_handle(src: &str, scan: &Scan, begin: usize, end: usize, name: &str) -> bool {
    let b = src.as_bytes();
    let wanted = name.as_bytes();
    let mut i = begin;
    while i + wanted.len() <= end {
        if &b[i..i + wanted.len()] == wanted && scan.code.get(i).copied().unwrap_or(false) && (i == begin || !is_ident_byte(b[i - 1])) {
            let after = i + wanted.len();
            match b.get(after) {
                Some(b'.') => return true,
                Some(b':') => {
                    let mut j = after + 1;
                    while j < end && is_ident_byte(b[j]) {
                        j += 1;
                    }
                    let method = &src[after + 1..j];
                    if method != "exists" && method != "destroy" {
                        return true;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// `name = ...` at the start of the line (a new value, not `name == ...`).
fn reassigns(line: &str, name: &str) -> bool {
    let text = line.trim_start();
    // `local name = ...` declares a new handle of the same name.
    let text = text.strip_prefix("local ").map_or(text, str::trim_start);
    let Some(rest) = text.strip_prefix(name) else { return false };
    let rest = rest.trim_start();
    rest.starts_with('=') && !rest.starts_with("==")
}

fn check_noisy_lighting(file: &str, src: &str, scan: &Scan, taa_on: bool, report: &mut Report) {
    if taa_on {
        return;
    }
    for setting in ["graphics.ssgi", "graphics.volumetric_light"] {
        for (start, value) in assignments(scan, src, setting) {
            if is_zero_or_off(&value) {
                continue;
            }
            report.findings.push(Finding::new(
                NOISY_WITHOUT_TAA,
                file,
                line_of(src, start),
                format!("{setting} is on without `graphics.taa`: its rays are noise that TAA smooths away"),
                "set `graphics.taa = true` (and look at a screenshot: the effect is subtle at low values)",
            ));
        }
    }
}

fn check_decal_depth(file: &str, src: &str, scan: &Scan, report: &mut Report) {
    for (start, open, close) in calls(src, scan, "decals.add") {
        let region = &src[open..=close];
        let Some(size_pos) = find_word(region, "size") else { continue };
        let after = skip_space(region.as_bytes(), size_pos + "size".len());
        if region.as_bytes().get(after) != Some(&b'=') {
            continue;
        }
        let value = skip_space(region.as_bytes(), after + 1);
        let rest = &region[value..];
        let depth_zero = if let Some(args) = rest.strip_prefix("vec3").map(|r| r.trim_start()) {
            args.strip_prefix('(').is_some_and(|a| {
                let args: Vec<&str> = a.split(')').next().unwrap_or("").split(',').map(str::trim).collect();
                args.len() >= 3 && args[2].parse::<f64>().is_ok_and(|d| d == 0.0)
            })
        } else {
            rest.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).next() == Some("0")
        };
        if depth_zero {
            let at = line_of(src, start) + region[..size_pos].matches('\n').count();
            report.findings.push(Finding::new(
                DECAL_DEPTH,
                file,
                at,
                "the decal box has no depth, so it contains no surface and nothing is drawn".into(),
                "give `size` depth: `size = vec3(width, height, depth)` with depth above 0 (or one number)",
            ));
        }
    }
}

fn check_orbit_damping(file: &str, src: &str, scan: &Scan, report: &mut Report) {
    for needle in ["camera.rig", ":set"] {
        for (start, open, close) in calls(src, scan, needle) {
            let region = &src[open..=close];
            if !assigns_literal(region, "mode", "orbit") {
                continue;
            }
            let Some(damping) = ["damping", "look_damping", "look_ahead"].into_iter().find(|key| has_assignment(region, key)) else {
                continue;
            };
            report.findings.push(Finding::new(
                ORBIT_DAMPING,
                file,
                line_of(src, start),
                format!("an orbit rig has no {damping}: it turns with its target every frame, so the option is rejected"),
                "smooth the orbit target yourself, or use `mode = \"follow\"` with `damping`",
            ));
        }
    }
}

fn check_physics_body(file: &str, src: &str, scan: &Scan, report: &mut Report) {
    let bodyless = bodyless_spawns(src, scan);
    if bodyless.is_empty() {
        return;
    }
    for (needle, fix) in [
        ("physics.joint", "pass `body = \"static\"` or a dynamic BodySpec to spawn"),
        ("physics2d.joint", "pass `body = \"static\"` or a dynamic BodySpec to spawn"),
        ("vehicle.attach", "give the chassis `body = { type = \"dynamic\" }` (or call `obj:add_body` before attaching)"),
        ("vehicle.of", "give the chassis a dynamic body before reading its vehicle"),
    ] {
        for (start, open, close) in calls(src, scan, needle) {
            let mut reported: HashSet<String> = HashSet::new();
            for name in identifiers(&src[open..=close]) {
                if !bodyless.contains(name.as_str()) || !reported.insert(name.clone()) {
                    continue;
                }
                report.findings.push(Finding::new(
                    PHYS_NO_BODY,
                    file,
                    line_of(src, start),
                    format!("{needle} uses '{name}', which was spawned without a physics body"),
                    fix,
                ));
            }
        }
    }
}

/// Names assigned from `spawn(...)` without a `body` (and never given one with `add_body`).
fn bodyless_spawns(src: &str, scan: &Scan) -> HashSet<String> {
    let mut with_body = HashSet::new();
    let mut without_body = HashSet::new();
    for (start, open, close) in calls(src, scan, "spawn") {
        let Some(name) = assignment_name(src, start) else { continue };
        let region = &src[open..=close];
        if has_body(region) {
            with_body.insert(name);
        } else if !unknown_spawn_props(region) {
            // A props variable could carry a body: the lint cannot judge it, so it stays silent.
            without_body.insert(name);
        }
    }
    for (start, _, _) in calls(src, scan, ":add_body") {
        if let Some(name) = receiver(src, start) {
            with_body.insert(name);
        }
    }
    without_body.retain(|name| !with_body.contains(name));
    without_body
}

/// The local assigned on the left of `= spawn(...)`.
fn assignment_name(src: &str, call: usize) -> Option<String> {
    let b = src.as_bytes();
    let mut i = call;
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if b.get(i.wrapping_sub(1)) != Some(&b'=') || b.get(i.wrapping_sub(2)) == Some(&b'=') {
        return None;
    }
    i -= 1;
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    while i > 0 && is_ident_byte(b[i - 1]) {
        i -= 1;
    }
    if i == end {
        return None;
    }
    Some(src[i..end].to_string())
}

/// Does the third `spawn` argument name a variable instead of a table literal? A `props` table built elsewhere can hold
/// `body`, so the lint cannot call this spawn bodyless.
fn unknown_spawn_props(region: &str) -> bool {
    let b = region.as_bytes();
    let (mut depth, mut commas, mut i) = (0i32, 0u8, 0usize);
    while i < b.len() {
        match b[i] {
            quote @ (b'"' | b'\'' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != quote {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'(' | b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b')' | b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                i += 1;
            }
            b',' if depth == 1 => {
                commas += 1;
                i += 1;
                if commas == 2 {
                    let start = skip_space(b, i);
                    if !is_ident_start(b.get(start).copied().unwrap_or_default()) {
                        return false;
                    }
                    let mut end = start;
                    while end < b.len() && is_ident_byte(b[end]) {
                        end += 1;
                    }
                    return !matches!(&region[start..end], "nil" | "true" | "false");
                }
            }
            _ => i += 1,
        }
    }
    false
}

/// `body = ...` in a spawn's props, where the value is not `nil` / `false`.
fn has_body(region: &str) -> bool {
    let mut from = 0;
    while let Some(at) = find_word(&region[from..], "body") {
        let pos = from + at;
        let b = region.as_bytes();
        let after = skip_space(b, pos + "body".len());
        if b.get(after) == Some(&b'=') && b.get(after + 1) != Some(&b'=') {
            let value = skip_space(b, after + 1);
            let text = &region[value..];
            if !text.starts_with("nil") && !text.starts_with("false") {
                return true;
            }
        }
        from = pos + "body".len();
    }
    false
}

/// Identifiers in a call's arguments (`a`, `b`, `obj`), for matching against spawn names.
fn identifiers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if is_ident_start(b[i]) {
            let start = i;
            while i < b.len() && is_ident_byte(b[i]) {
                i += 1;
            }
            out.push(text[start..i].to_string());
        } else {
            i += 1;
        }
    }
    out
}

fn check_asset_case(dir: &Path, report: &mut Report) {
    let files = all_files(dir);
    let exact: HashSet<String> = files.iter().cloned().collect();
    let mut by_lower: BTreeMap<String, &str> = BTreeMap::new();
    for path in &files {
        by_lower.entry(path.to_lowercase()).or_insert(path);
    }
    let mut texts = Vec::new();
    for (rel, src) in luau_sources(dir) {
        texts.push((rel, src));
    }
    for ext in ["scene", "prefab"] {
        let mut found = Vec::new();
        crate::util::walk_files(
            dir,
            &|name| !name.starts_with('.') && !SKIP_DIRS.contains(&name),
            &|_, name| !name.starts_with('.') && name.ends_with(&format!(".{ext}")),
            &mut found,
        );
        for path in found {
            let rel = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if let Ok(text) = std::fs::read_to_string(&path) {
                texts.push((rel, text));
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("game.toml")) {
        texts.push(("game.toml".into(), text));
    }
    for (file, text) in texts {
        let scan = scan(&text);
        for (line, literal) in &scan.strings {
            let path = literal.trim_start_matches("./").replace('\\', "/");
            if !asset_path(&path) || exact.contains(&path) {
                continue;
            }
            let Some(actual) = by_lower.get(&path.to_lowercase()).copied() else { continue };
            if actual == path {
                continue;
            }
            report.findings.push(Finding::new(
                ASSET_CASE,
                &file,
                *line as usize,
                format!("asset '{path}' exists as '{actual}': the path differs only in letter case"),
                format!(
                    "write the path exactly as the file is named (`{actual}`); on a case-sensitive filesystem the current one is missing"
                ),
            ));
        }
    }
}

/// A relative path that ends in an asset extension (not a URL, not a format string).
fn asset_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains("..") || path.contains(':') {
        return false;
    }
    if path.chars().any(|c| c.is_whitespace() || matches!(c, '%' | '*' | '?' | '{' | '}')) {
        return false;
    }
    let lower = path.to_lowercase();
    let Some(ext) = lower.rsplit_once('.').map(|(_, e)| e) else { return false };
    engine::ImageData::SOURCE_EXTENSIONS.contains(&ext) || ASSET_EXTS.contains(&ext)
}

/// Every file below `dir` as a '/'-separated relative path, sorted.
fn all_files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    crate::util::walk_files(
        dir,
        &|name| !name.starts_with('.') && !SKIP_DIRS.contains(&name),
        &|_, name| !name.starts_with('.'),
        &mut found,
    );
    let mut out: Vec<String> = found.iter().map(|p| p.strip_prefix(dir).unwrap_or(p).to_string_lossy().replace('\\', "/")).collect();
    out.sort();
    out
}

/// A source with a mask of code bytes and the quoted string literals.
struct Scan {
    code: Vec<bool>,
    /// `(line, text)` of every quoted literal, in source order.
    strings: Vec<(u32, String)>,
}

fn scan(src: &str) -> Scan {
    use spark_project::luau::{Kind, fragments};
    let mut code = vec![true; src.len()];
    let mut strings = Vec::new();
    for token in fragments(src) {
        code[token.range].fill(false);
        if let Kind::Quoted(value) = token.kind {
            strings.push((token.line, value));
        }
    }
    Scan { code, strings }
}

/// Every call of `needle(...)`: `(start of needle, byte of `(`, byte of the matching `)`)`.
fn calls(src: &str, scan: &Scan, needle: &str) -> Vec<(usize, usize, usize)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = src[from..].find(needle) {
        let start = from + at;
        from = start + needle.len();
        if !scan.code.get(start).copied().unwrap_or(false) {
            continue;
        }
        // A needle that starts with a name (`spawn`, `input.bind`) must not be the tail of a longer name; `:set` and
        // `:destroy` start with a colon and are found on a receiver.
        if is_ident_start(*needle.as_bytes().first().unwrap_or(&b' ')) && start > 0 && is_ident_byte(b[start - 1]) {
            continue;
        }
        if b.get(start + needle.len()).is_some_and(|c| is_ident_byte(*c)) {
            continue;
        }
        let open = skip_space(b, start + needle.len());
        if b.get(open) != Some(&b'(') || !scan.code.get(open).copied().unwrap_or(false) {
            continue;
        }
        if let Some(close) = matching(src, scan, open, b'(', b')') {
            out.push((start, open, close));
        }
    }
    out
}

/// The byte of the closer matching the opener at `open`, counting only code bytes.
fn matching(src: &str, scan: &Scan, open: usize, left: u8, right: u8) -> Option<usize> {
    let b = src.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        if scan.code.get(i).copied().unwrap_or(false) {
            if b[i] == left {
                depth += 1;
            } else if b[i] == right {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// A quoted literal at `at` (after optional spaces): `(byte after the closing quote, text)`.
fn string_arg(src: &str, at: usize) -> Option<(usize, String)> {
    let b = src.as_bytes();
    let mut i = skip_space(b, at);
    let quote = *b.get(i)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let start = i + 1;
    i = start;
    while i < b.len() && b[i] != quote {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    if i > b.len() {
        return None;
    }
    Some((i + 1, src[start..i.min(src.len())].to_string()))
}

/// Every `setting = value` in code: `(start of the setting, the value text)`.
fn assignments(scan: &Scan, src: &str, setting: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = find_word(&src[from..], setting) {
        let start = from + at;
        from = start + setting.len();
        if !scan.code.get(start).copied().unwrap_or(false) {
            continue;
        }
        let b = src.as_bytes();
        let after = skip_space(b, start + setting.len());
        if b.get(after) != Some(&b'=') || b.get(after + 1) == Some(&b'=') {
            continue;
        }
        let value_start = skip_space(b, after + 1);
        let value_end = src[value_start..].find(['\n', ';']).map_or(src.len(), |e| value_start + e);
        out.push((start, src[value_start..value_end].trim().to_string()));
    }
    out
}

/// `key` appears as a word in `text` (a table key or a bare option).
fn find_word(text: &str, word: &str) -> Option<usize> {
    let b = text.as_bytes();
    let mut from = 0;
    while let Some(at) = text[from..].find(word) {
        let pos = from + at;
        let before = pos.checked_sub(1).and_then(|i| b.get(i));
        let after = b.get(pos + word.len());
        if before.is_none_or(|c| !is_ident_byte(*c)) && after.is_none_or(|c| !is_ident_byte(*c)) {
            return Some(pos);
        }
        from = pos + word.len();
    }
    None
}

/// `key =` in a table/call region.
fn has_assignment(region: &str, key: &str) -> bool {
    let mut from = 0;
    while let Some(at) = find_word(&region[from..], key) {
        let pos = from + at;
        let after = skip_space(region.as_bytes(), pos + key.len());
        if region.as_bytes().get(after) == Some(&b'=') && region.as_bytes().get(after + 1) != Some(&b'=') {
            return true;
        }
        from = pos + key.len();
    }
    false
}

/// `key = "value"` in a table/call region (single or double quotes).
fn assigns_literal(region: &str, key: &str, value: &str) -> bool {
    let mut from = 0;
    while let Some(at) = find_word(&region[from..], key) {
        let pos = from + at;
        let after = skip_space(region.as_bytes(), pos + key.len());
        if region.as_bytes().get(after) == Some(&b'=') {
            let value_start = skip_space(region.as_bytes(), after + 1);
            if let Some((_, text)) = string_arg(region, value_start)
                && text == value
            {
                return true;
            }
        }
        from = pos + key.len();
    }
    false
}

fn is_zero_or_off(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v == "nil" || v == "false" {
        return true;
    }
    let number: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    number.parse::<f64>().is_ok_and(|n| n == 0.0)
}

fn is_true(value: &str) -> bool {
    let v = value.trim();
    v == "true" || v == "1" || v == "1.0"
}

fn skip_space(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(src.bytes().enumerate().filter_map(|(i, b)| (b == b'\n').then_some(i + 1)));
    starts
}

fn line_of(src: &str, at: usize) -> usize {
    src.as_bytes()[..at.min(src.len())].iter().filter(|&&b| b == b'\n').count() + 1
}

fn indent_of(src: &str, line_start: usize) -> usize {
    src[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(files: &[(&str, &str)]) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("spark-lint-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        for (rel, text) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        dir
    }

    fn codes(dir: &Path) -> Vec<(&'static str, u32, String)> {
        check(dir).findings.into_iter().map(|f| (f.code, f.line.unwrap_or(0), f.message)).collect()
    }

    fn one(files: &[(&str, &str)], code: &str) -> Vec<(u32, String)> {
        codes(&game(files)).into_iter().filter(|(c, _, _)| *c == code).map(|(_, line, message)| (line, message)).collect()
    }

    /// Every finding of `code`, with its fix.
    fn found(files: &[(&str, &str)], code: &str) -> Vec<Finding> {
        check(&game(files)).findings.into_iter().filter(|f| f.code == code).collect()
    }

    const MAIN: &str = "function start() end\n";

    #[test]
    fn an_action_passed_to_a_key_function_is_a_warning() {
        let found = found(
            &[
                (
                    "main.luau",
                    "function start()\n  input.bind({ jump = \"space\" })\n  if input.pressed(\"jump\") then end\n  if input.pressed(\"space\") then end\nend\n",
                ),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            KEY_ACTION,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].line, Some(3), "the line of the call");
        assert!(found[0].fix.contains("input.action_pressed"), "{}", found[0].fix);
    }

    #[test]
    fn an_action_bound_in_another_module_counts_too() {
        let found = found(
            &[
                ("main.luau", "require(\"src/controls\")\nfunction update(dt)\n  if input.down(\"fire\") then end\nend\n"),
                ("src/controls.luau", "input.bind(\"fire\", { \"mouse:left\", \"pad:a\" })\n"),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            KEY_ACTION,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].fix.contains("input.action("), "{}", found[0].fix);
    }

    #[test]
    fn a_handle_used_after_destroy_is_a_warning_but_a_guarded_use_is_not() {
        let found = one(
            &[
                ("main.luau", "local e = spawn(Mesh.cube(), \"red\")\ne:destroy()\ne.position = vec3(0, 1, 0)\n"),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            USE_AFTER_DESTROY,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 2, "{found:?}");
        let guarded = one(
            &[
                (
                    "main.luau",
                    "local e = spawn(Mesh.cube(), \"red\")\ne:destroy()\nif e:exists() then\n  e.position = vec3(0, 1, 0)\nend\n",
                ),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            USE_AFTER_DESTROY,
        );
        assert!(guarded.is_empty(), "{guarded:?}");
    }

    #[test]
    fn a_local_of_the_same_name_in_another_function_is_another_handle() {
        // tests/fixtures/games/graphics/playground: shoot() destroys its ball in a timer, start() spawns its own `ball` later.
        let src = "local function shoot()
    local ball = spawn(Mesh.sphere(0.25), \"white\")
    after(10, function()
        ball:destroy()
    end, ball)
end

function start()
    local ball = spawn(Mesh.sphere(0.8), \"pink\")
    ball:place_on(nil)
end
";
        let found = one(
            &[
                ("main.luau", src),
                (
                    "game.toml",
                    "spark = \"1.0\"
",
                ),
            ],
            USE_AFTER_DESTROY,
        );
        assert!(found.is_empty(), "{found:?}");
        let redeclared = "function start()
  local e = spawn(Mesh.cube(), \"red\")
  e:destroy()
  local e = spawn(Mesh.cube(), \"blue\")
  e.position = vec3(0, 1, 0)
end
";
        let found = one(
            &[
                ("main.luau", redeclared),
                (
                    "game.toml",
                    "spark = \"1.0\"
",
                ),
            ],
            USE_AFTER_DESTROY,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn game_toml_without_spark_is_a_warning() {
        let found = one(&[("main.luau", MAIN), ("game.toml", "title = \"x\"\n")], MANIFEST_SPARK);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(one(&[("main.luau", MAIN), ("game.toml", "spark = \"1.0\"\n")], MANIFEST_SPARK).is_empty());
    }

    #[test]
    fn ssgi_and_volumetric_light_need_taa() {
        let no_taa = one(
            &[
                ("main.luau", "function start()\n  graphics.ssgi = 1\n  graphics.volumetric_light = 0.4\nend\n"),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            NOISY_WITHOUT_TAA,
        );
        assert_eq!(no_taa.len(), 2, "{no_taa:?}");
        let with_taa = one(
            &[
                ("main.luau", "function start()\n  graphics.taa = true\n  graphics.ssgi = 1\n  graphics.volumetric_light = 0.4\nend\n"),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            NOISY_WITHOUT_TAA,
        );
        assert!(with_taa.is_empty(), "{with_taa:?}");
        let off = one(
            &[
                ("main.luau", "function start()\n  graphics.ssgi = 0\n  graphics.volumetric_light = nil\nend\n"),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            NOISY_WITHOUT_TAA,
        );
        assert!(off.is_empty(), "{off:?}");
    }

    #[test]
    fn a_decal_box_without_depth_is_a_warning() {
        let found = one(
            &[
                (
                    "main.luau",
                    "function start()\n  decals.add({ position = vec3(0, 0, 0), size = vec3(1, 1, 0) })\n  decals.add({ position = vec3(0, 0, 0), size = vec3(1, 1, 0.2) })\nend\n",
                ),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            DECAL_DEPTH,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 2);
    }

    #[test]
    fn damping_on_an_orbit_rig_is_a_warning() {
        let found = one(
            &[
                (
                    "main.luau",
                    "function start()\n  local t = spawn(Mesh.cube(), \"red\")\n  camera.rig({ mode = \"orbit\", target = t, distance = 5, damping = 0.2 })\n  camera.rig({ mode = \"follow\", target = t, damping = 0.2 })\nend\n",
                ),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            ORBIT_DAMPING,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 3);
    }

    #[test]
    fn a_joint_on_an_object_without_a_body_is_a_warning() {
        let found = one(
            &[
                (
                    "main.luau",
                    "function start()\n  local a = spawn(Mesh.cube(), \"red\", { position = vec3(0, 0, 0) })\n  local b = spawn(Mesh.cube(), \"blue\", { position = vec3(0, 1, 0), body = { type = \"dynamic\" } })\n  local c = spawn(Mesh.cube(), \"green\")\n  physics.joint(a, b, { type = \"fixed\" })\n  physics.joint(b, c, { type = \"fixed\" })\nend\n",
                ),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            PHYS_NO_BODY,
        );
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().any(|(_, m)| m.contains("'a'")), "{found:?}");
        assert!(found.iter().any(|(_, m)| m.contains("'c'")), "{found:?}");
    }

    #[test]
    fn a_body_added_later_or_passed_in_a_spawn_prop_is_a_body() {
        let found = one(
            &[
                (
                    "main.luau",
                    "function start()\n  local a = spawn(Mesh.cube(), \"red\")\n  a:add_body(\"dynamic\")\n  local b = spawn(Mesh.cube(), \"blue\")\n  local props = { body = \"dynamic\" }\n  local c = spawn(Mesh.cube(), \"green\", props)\n  physics.joint(a, c, { type = \"fixed\" })\nend\n",
                ),
                ("game.toml", "spark = \"1.0\"\n"),
            ],
            PHYS_NO_BODY,
        );
        // `a` got a body with add_body; `c` was spawned with a table that does not show `body` in the call, so the lint
        // cannot judge it and stays silent.
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn an_asset_path_with_the_wrong_case_is_a_warning() {
        let dir = game(&[
            ("main.luau", "function start()\n  spawn(Mesh.cube(), Material.texture(\"assets/tex.png\"))\nend\n"),
            ("game.toml", "spark = \"1.0\"\n"),
            ("assets/Tex.png", "not really a png; lint only reads names"),
        ]);
        let found: Vec<_> = codes(&dir).into_iter().filter(|(c, _, _)| *c == ASSET_CASE).collect();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, 2);
        assert!(found[0].2.contains("assets/Tex.png"), "{}", found[0].2);
        let exact = game(&[
            ("main.luau", "function start()\n  spawn(Mesh.cube(), Material.texture(\"assets/Tex.png\"))\nend\n"),
            ("game.toml", "spark = \"1.0\"\n"),
            ("assets/Tex.png", "not really a png"),
        ]);
        assert!(codes(&exact).iter().all(|(c, _, _)| *c != ASSET_CASE));
    }

    #[test]
    fn clean_code_produces_no_warnings() {
        let dir = game(&[
            (
                "main.luau",
                "function start()\n  input.bind({ jump = \"space\" })\n  if input.action_pressed(\"jump\") then end\n  local p = spawn(Mesh.cube(), \"red\", { body = { type = \"dynamic\" } })\n  p.velocity = vec3(0, 1, 0)\nend\n",
            ),
            ("game.toml", "spark = \"1.0\"\n"),
        ]);
        assert!(codes(&dir).is_empty(), "{:?}", codes(&dir));
    }

    #[test]
    fn a_folder_without_main_luau_is_a_usage_error() {
        let dir = game(&[("game.toml", "spark = \"1.0\"\n")]);
        assert_eq!(run(&[dir.display().to_string(), "--json".into()]), EXIT_USAGE);
    }

    #[test]
    fn json_has_one_finding_object_per_warning() {
        let dir = game(&[("main.luau", "function start()\n  graphics.ssgi = 1\nend\n"), ("game.toml", "spark = \"1.0\"\n")]);
        let report = check(&dir);
        let value: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["warnings"], 1);
        assert_eq!(value["findings"][0]["code"], NOISY_WITHOUT_TAA);
        assert_eq!(value["findings"][0]["file"], "main.luau");
        assert_eq!(value["findings"][0]["line"], 2);
        assert!(value["findings"][0]["fix"].as_str().is_some_and(|f| !f.is_empty()));
    }
}

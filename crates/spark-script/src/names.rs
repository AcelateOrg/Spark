//! "Zero silent errors": typo detection (did-you-mean), error classification and traceback cleanup.

use std::collections::HashSet;

use mlua::{Lua, Table, Value};

/// Functions the engine calls by global name.
pub const CALLBACKS: &[&str] = &["start", "update", "fixed_update", "late_update", "render"];

/// Events the engine emits itself (`on` / `once` / `obj:on`). Anything far from these is a custom event.
pub const BUILTIN_EVENTS: &[&str] = &[
    "key_pressed",
    "key_released",
    "mouse_pressed",
    "mouse_released",
    "wheel",
    "collision",
    "collision_end",
    "water_enter",
    "water_exit",
    "joint_broken",
    "collision2d",
    "collision2d_end",
    "animation_event",
    "sequence_finished",
    "broken",
    "video_ended",
    "cell_loaded",
    "cell_unloaded",
    "origin_shifted",
];

/// Other spellings of a callback that other engines use.
const CALLBACK_ALIASES: &[(&str, &str)] = &[
    ("draw2d", "render"),
    ("draw_2d", "render"),
    ("ondraw", "render"),
    ("onrender", "render"),
    ("onupdate", "update"),
    ("onstart", "start"),
    ("physicsupdate", "fixed_update"),
];

pub use spark_core::names::distance;

/// Closest of `candidates` to `name` (the engine's one rule, [`spark_core::names::closest`]).
pub fn suggest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    spark_core::names::closest(name, candidates)
}

/// ` (did you mean 'size'?)` when `name` is a near miss of a candidate, otherwise nothing. For errors that already
/// list the valid names: `unknown key 'siz' (did you mean 'size'?) (allowed: ...)`.
pub fn suggestion<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    match suggest(name, candidates) {
        Some(right) => format!(" (did you mean '{right}'?)"),
        None => String::new(),
    }
}

/// The callback `name` was probably meant to be, if it is a function that looks like a misspelled callback
/// (`Update`, `fixedUpdate`, `draw2d`, `updaet`). Helpers like `updateScore` are not near enough.
pub fn misspelled_callback(name: &str) -> Option<&'static str> {
    misspelled_in(name, CALLBACKS, true)
}

/// Same for the callbacks of an object script (`on_colision`, `Update`, `onDestroy`).
pub fn misspelled_object_callback(name: &str) -> Option<&'static str> {
    misspelled_in(name, crate::object_scripts::OBJECT_CALLBACKS, false)
}

/// What is wrong with a function named `name` in an object script module, if it looks like a mistake.
pub(crate) fn object_callback_problem(name: &str) -> Option<String> {
    let list = crate::object_scripts::OBJECT_CALLBACKS.join(", ");
    if name == "render" {
        return Some(format!(
            "'render' is not an object script callback: 2D drawing belongs in the global render() of main.luau. Object script callbacks: {list}"
        ));
    }
    if crate::object_scripts::OBJECT_CALLBACKS.contains(&name) {
        return None;
    }
    misspelled_object_callback(name).map(|right| {
        format!("'{name}' is not a Spark callback (did you mean '{right}'?) - object script callbacks are lowercase snake_case: {list}")
    })
}

fn misspelled_in(name: &str, set: &[&'static str], aliases: bool) -> Option<&'static str> {
    if set.contains(&name) {
        return None;
    }
    let n = name.to_lowercase().replace('_', "");
    if aliases && let Some((_, right)) = CALLBACK_ALIASES.iter().find(|(a, _)| *a == n) {
        return Some(right);
    }
    for c in set.iter().copied() {
        let cn = c.replace('_', "");
        if n == cn {
            return Some(c);
        }
        // One typo: same length (substitution / swap) or one letter missing; long names only ("star" or "stars" are fine helper names).
        if cn.len() >= 6 {
            let d = distance(&n, &cn);
            if d == 1 && n.len() <= cn.len() {
                return Some(c);
            }
        } else if n.len() == cn.len()
            && distance(&n, &cn) == 1
            && n.chars().next() == cn.chars().next()
            && n.chars().last() == cn.chars().last()
        {
            // "strat" for "start": same ends, swapped / wrong letters inside
            return Some(c);
        }
    }
    None
}

pub fn callback_error(name: &str, right: &str) -> String {
    format!(
        "'{name}' is not a Spark callback (did you mean '{right}'?) - callbacks are lowercase snake_case: \
         start, update, fixed_update, late_update, render"
    )
}

/// Error for `on("colision", ...)` when `name` is a near miss of a built-in event.
pub fn event_error(what: &str, name: &str) -> Option<String> {
    if BUILTIN_EVENTS.contains(&name) {
        return None;
    }
    let max = |c: &&str| if c.len() <= 5 { 1 } else { 2 };
    let right =
        BUILTIN_EVENTS.iter().filter(|c| distance(&name.to_lowercase(), c) <= max(c)).min_by_key(|c| distance(&name.to_lowercase(), c))?;
    Some(format!(
        "{what}: '{name}' is not a built-in event (did you mean '{right}'?). Built-in events: {}. \
         Custom events may have any other name",
        BUILTIN_EVENTS.join(", ")
    ))
}

/// Message for reading / writing a field that does not exist on a Spark object.
pub fn field_error(write: bool, ty: &str, name: &str, known: &[&str]) -> String {
    let verb = if write { "attempt to set an unknown field" } else { "attempt to read an unknown field" };
    match suggest(name, known.iter().copied()) {
        Some(s) => format!("{verb} '{name}' on {ty} (did you mean '{s}'?)"),
        None => format!("{verb} '{name}' on {ty}"),
    }
}

/// Natural guesses that are not globals at all. A near-miss suggestion is useless here: `timer` is one edit from
/// `time` (a number), so the old message pointed at the wrong kind of value instead of the functions that exist.
fn global_hint(name: &str) -> Option<&'static str> {
    match name {
        "timer" => Some(
            "unknown global 'timer': there is no timer global - call after(seconds, fn) for a one-shot delay or every(seconds, fn) \
             to repeat; both return a Timer with pause() / cancel()",
        ),
        _ => None,
    }
}

/// Makes reading a global that was never assigned an error ("unknown global 'mth' (did you mean 'math'?)").
/// Writing new globals stays allowed, `rawget(_G, name)` still returns nil. Engine code must use `raw_get`.
///
/// Call it on the BASE globals (Spark's libraries) before `lua.sandbox(true)`: the sandbox's per-script
/// environment falls back to the base table, and a miss there lands in this `__index`. The suggestions
/// are taken from the base table and from the script's own globals (`lua.globals()` after the sandbox).
pub(crate) fn strict_globals(lua: &Lua) -> mlua::Result<()> {
    let mt = lua.create_table()?;
    mt.set(
        "__index",
        lua.create_function(|lua, (globals, key): (Table, Value)| -> mlua::Result<Value> {
            let Value::String(name) = key else { return Ok(Value::Nil) };
            let name = name.to_string_lossy().to_string();
            if let Some(hint) = global_hint(&name) {
                return Err(mlua::Error::runtime(hint));
            }
            let mut keys: Vec<String> = globals.pairs::<String, Value>().filter_map(|p| p.ok().map(|(k, _)| k)).collect();
            keys.extend(lua.globals().pairs::<String, Value>().filter_map(|p| p.ok().map(|(k, _)| k)));
            Err(mlua::Error::runtime(match suggest(&name, keys.iter().map(String::as_str)) {
                Some(s) => format!("unknown global '{name}' (did you mean '{s}'?)"),
                None => format!("unknown global '{name}' (never assigned: declare it with `local {name}` or assign it before reading)"),
            }))
        })?,
    )?;
    lua.globals().set_metatable(Some(mt))?;
    Ok(())
}

/// After `main.luau` ran: a new global function that is a near miss of a callback is a typo, not a helper.
pub(crate) fn check_callback_names(lua: &Lua, before: &HashSet<String>) -> mlua::Result<()> {
    let mut found: Vec<(String, String)> = Vec::new();
    for pair in lua.globals().pairs::<String, Value>() {
        let Ok((name, Value::Function(f))) = pair else { continue };
        if before.contains(&name) {
            continue;
        }
        if let Some(right) = misspelled_callback(&name) {
            let info = f.info();
            let at = match (info.short_src, info.line_defined) {
                (Some(src), Some(line)) => format!("{src}:{line}: "),
                _ => String::new(),
            };
            found.push((name.clone(), format!("{at}{}", callback_error(&name, right))));
        }
    }
    found.sort();
    if found.is_empty() {
        return Ok(());
    }
    Err(mlua::Error::runtime(found.into_iter().map(|(_, m)| m).collect::<Vec<_>>().join("\n")))
}

/// Removes engine-internal lines from an error / traceback: `__mlua_*` chunks and bare `[C]: in ?` frames.
/// The user's `file:line` frames stay.
pub fn clean_error(msg: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in msg.lines() {
        let t = line.trim();
        if t == "[C]: in ?" || t.contains("__mlua_") || t.trim_start_matches('>').starts_with("spark.pcall:") {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.trim() == "stack traceback:" || l.trim().is_empty()) {
        out.pop();
    }
    let mut message =
        plain_types(&user_arguments(out.join("\n"))).replace(READONLY, READONLY_EXPLAINED).replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
    if let Some(tip) = receiver_hint(&message)
        && !message.contains(&tip)
        && let Some(start) = message.find(BAD_SELF)
    {
        let end = message[start..].find('\n').map_or(message.len(), |i| start + i);
        message.insert_str(end, &format!(" ({tip})"));
    }
    message
}

/// mlua words a wrong argument with Rust types ("error converting Lua string to Vec<Value> (expected table)"); a game
/// author reads "expected a list, got string".
fn plain_types(msg: &str) -> String {
    const CONVERT: &str = "error converting Lua ";
    msg.lines()
        .map(|line| {
            let line = line.replace(": runtime error: argument: expected", ": expected").replace(OTHER_TYPE, "a value of another type");
            let line = line.replace("to `Obj.", "to `Object.").replace("to `Lua", "to `").replace("' of Lua", "' of ");
            let Some((before, rest)) = line.split_once(CONVERT) else { return line };
            let Some((got, target)) = rest.split_once(" to ") else { return line };
            let (rust, note) = match target.strip_suffix(')').and_then(|t| t.split_once(" (")) {
                Some((rust, note)) => (rust, note),
                None => (target, ""),
            };
            let class = note.split_once("of type ").map(|(_, name)| script_type(name.trim_matches('\'')));
            let want = match (class, rust) {
                (Some(class), _) => format!("{} {class}", if class.starts_with(['A', 'E', 'I', 'O']) { "an" } else { "a" }),
                (_, "String" | "string") => "a string".to_owned(),
                (_, "bool" | "boolean") => "true or false".to_owned(),
                (_, "f32" | "f64" | "number") => "a number".to_owned(),
                (_, "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "usize" | "isize" | "integer") => {
                    // The same type with another complaint: a number that does not fit.
                    if !note.is_empty() && matches!(got, "number" | "integer") {
                        return format!("{before}expected a whole number, got one that is {note}");
                    }
                    "a whole number".to_owned()
                }
                (_, rust) if rust.starts_with("Vec<") => "a list".to_owned(),
                (_, "table" | "function" | "thread" | "buffer" | "vector") => format!("a {rust}"),
                (_, rust) if note.is_empty() => rust.to_owned(),
                _ => note.trim_start_matches("expected ").to_owned(),
            };
            format!("{before}expected {want}, got {got}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The name of a binding's Rust type in scripts.
fn script_type(rust: &str) -> &str {
    match rust.rsplit("::").next().unwrap_or(rust) {
        "Obj" => "Object",
        name => name.strip_prefix("Lua").unwrap_or(name),
    }
}

const OTHER_TYPE: &str = "userdata is not expected type";

// mlua reports the binding's Rust name and an invalid implicit argument, not the call syntax.
// Only suggest a colon for a missing receiver, never for a plain namespace function like Model.load.
const BAD_SELF: &str = "bad argument `self` to `";

fn receiver_hint(message: &str) -> Option<String> {
    let member = message.split_once(BAD_SELF)?.1.split_once("`:")?.0;
    let (owner, method) = member.rsplit_once('.')?;
    if method.is_empty() || !method.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let receiver = if owner == "Cam" { "camera" } else { "value" };
    Some(format!("call the method with ':' so it receives self, e.g. `{receiver}:{method}(...)`"))
}

/// mlua counts the `self` of a userdata method or property setter as the first argument, so `t:set_height(x)` reports
/// `bad argument #2` for the first value the script wrote. The `to` field is only set for userdata bindings (a plain
/// callback converts with no name), so a numbered argument that names a `Type.member` loses the hidden `self`.
fn user_arguments(msg: String) -> String {
    const HEAD: &str = "bad argument #";
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg.as_str();
    while let Some(at) = rest.find(HEAD) {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        let after_hash = &tail[HEAD.len()..];
        let digits: String = after_hash.chars().take_while(char::is_ascii_digit).collect();
        let after_digits = &after_hash[digits.len()..];
        if let Some(named) = after_digits.strip_prefix(" to `")
            && let Some((member, _)) = named.split_once('`')
            && member.contains('.')
            && let Ok(n) = digits.parse::<u32>()
            && n > 1
        {
            out.push_str(&format!("{HEAD}{}", n - 1));
            rest = after_digits;
            continue;
        }
        out.push_str(HEAD);
        rest = after_hash;
    }
    out.push_str(rest);
    out
}

/// Luau's message for a write into a table that `lua.sandbox` made read-only.
const READONLY: &str = "attempt to modify a readonly table";
const READONLY_EXPLAINED: &str = "cannot modify a built-in library (Spark's libraries and API tables - math, string, table, Mesh, \
     input, ... - are read-only; keep your own data in your own table or local variable, e.g. `local M = {}`)";

/// Stable error code of a script error message (see "Error codes" in docs/SPARK_API.md).
pub fn classify(message: &str) -> &'static str {
    let m = message;
    if m.contains("unknown global") {
        "SPK-1001"
    } else if m.contains("is not a Spark callback") {
        "SPK-1002"
    } else if m.contains("is not a built-in event") {
        "SPK-1003"
    } else if m.contains("unknown field") {
        "SPK-1004"
    } else if m.contains("without returning (infinite loop") {
        "SPK-1005"
    } else if m.contains("was destroyed") || m.contains("destroyed object") {
        "SPK-1006"
    } else if m.contains("cannot modify a built-in library") || m.contains(READONLY) {
        "SPK-1007"
    } else if m.contains("script prop '") {
        "SPK-1008"
    } else if message.contains("SPK-1009") || message.contains("0 walkable cells") {
        "SPK-1009"
    } else {
        "SPK-1000"
    }
}

/// A suggested correction from the error as a standalone hint.
pub fn hint(message: &str) -> Option<String> {
    if let Some(tip) = receiver_hint(message) {
        return Some(tip);
    }
    let at = message.find("did you mean '")?;
    let rest = &message[at + "did you mean '".len()..];
    let end = rest.find('\'')?;
    Some(format!("use '{}'", &rest[..end]))
}

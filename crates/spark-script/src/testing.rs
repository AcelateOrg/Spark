//! Scenario tests (`spark test`): a test file runs as a task next to the game and drives it like a
//! player (keys, mouse, waiting), checks the state and records snapshots of the world.
//!
//! ```lua
//! -- tests/bridge.luau
//! test.step("pull the lever")
//! test.wait_until(function() return find("lever") ~= nil end, 5, "lever spawned")
//! test.tap("e")
//! test.wait(2)
//! test.eq(save.get("bridge_down"), true, "bridge is down")
//! test.snapshot("after_bridge", { flags = save.get("flags") })
//! ```
//!
//! The `test` global only exists in test runs. Input is queued here and fed to the engine by the
//! runner before the next frame, exactly like real input.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;

use mlua::{Lua, Table, Value};
use spark_core::{Key, MouseButton, PadAxis, PadButton, Vec3, World};

use crate::convert::*;

/// Input requested by a test, applied by the runner before the next frame.
#[derive(Clone, Debug, PartialEq)]
pub enum TestInput {
    Key(Key, bool),
    Button(MouseButton, bool),
    PadButton(PadButton, bool),
    PadAxis(PadAxis, f32),
    PadMotion(spark_core::pad_motion::Motion),
    Move(f32, f32),
    Text(String),
    /// Something the player does to another window of the game.
    Window(u64, crate::windows::WindowInput),
}

impl TestInput {
    pub fn apply(&self, world: &mut World) {
        let i = &mut world.input;
        const TEST_PAD: usize = 0;
        match self {
            TestInput::Key(k, d) => i.key_event(*k, *d),
            TestInput::Button(b, d) => i.mouse_button_event(*b, *d),
            TestInput::PadButton(button, down) => {
                i.pad_connected(TEST_PAD, "Spark scenario gamepad");
                i.pad_button_event(TEST_PAD, *button, *down);
            }
            TestInput::PadAxis(axis, value) => {
                i.pad_connected(TEST_PAD, "Spark scenario gamepad");
                i.pad_axis_event(TEST_PAD, *axis, *value);
            }
            TestInput::PadMotion(motion) => {
                i.pad_connected(TEST_PAD, "Spark scenario gamepad");
                i.pad_motion_event(TEST_PAD, *motion);
            }
            TestInput::Move(x, y) => i.mouse_moved(spark_core::Vec2::new(*x, *y)),
            TestInput::Text(t) => i.text_event(t),
            TestInput::Window(id, input) => input.apply(world, *id),
        }
    }
}

/// State shared between the `test` global and [`crate::ScriptGame`].
#[derive(Default)]
pub struct TestState {
    pub input: Vec<TestInput>,
    /// File-backed Play requests from the last completed frame, including a muted/headless run.
    pub played_sounds: Vec<String>,
    /// `(name, snapshot text)` in the order they were taken.
    pub snapshots: Vec<(String, String)>,
    /// Name given with `test.step(...)`, shown when the test fails.
    pub step: Option<String>,
    /// Object script failures the test announced with `test.expect_script_error(text)` (parts of their messages).
    pub expected_failures: Vec<String>,
    /// This instance's number (1 for a test with one player) and how many instances run the test together.
    pub player: u32,
    pub players: u32,
    /// Meeting points of `test.sync`, shared by the instances of one multiplayer test.
    pub sync: SyncPoints,
}

impl TestState {
    pub(crate) fn record_sounds(&mut self, world: &World) {
        self.played_sounds.clear();
        use spark_core::audio::AudioCommand;
        let all = world.audio().pending().iter().flat_map(|command| match command {
            AudioCommand::Sync { commands, .. } => commands.as_slice(),
            one => std::slice::from_ref(one),
        });
        for command in all {
            if let AudioCommand::Play { path, .. } = command {
                let relative = path.strip_prefix(&world.assets.root).unwrap_or(path);
                if relative.is_relative() {
                    self.played_sounds.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
}

/// `test.sync(name)`: who arrived at which meeting point.
pub type SyncPoints = Rc<RefCell<std::collections::BTreeMap<String, std::collections::BTreeSet<u32>>>>;

pub(crate) type SharedTest = Rc<RefCell<TestState>>;

/// Marks failures of `test.*` checks (the runner tells them apart from game errors).
pub const FAIL_PREFIX: &str = "test failed: ";

const PRELUDE: &str = r#"
local t = test
local arrive, arrived = ...
local yield = coroutine.yield
local function fail(msg, level) error("test failed: " .. msg, (level or 1) + 1) end
local function show(v)
    if type(v) == "string" then return string.format("%q", v) end
    return tostring(v)
end
function t.fail(msg) fail(tostring(msg or "failed"), 2) end
function t.expect(cond, msg)
    if not cond then fail(tostring(msg or "expectation failed"), 2) end
    return cond
end
function t.eq(actual, expected, msg)
    if actual ~= expected then
        fail((msg and (msg .. ": ") or "") .. "expected " .. show(expected) .. ", got " .. show(actual), 2)
    end
end
function t.near(actual, expected, eps, msg)
    eps = eps or 0.01
    local d
    if typeof(actual) == "vector" then
        d = length(actual - expected)
    else
        d = math.abs(actual - expected)
    end
    if d > eps then
        fail((msg and (msg .. ": ") or "") .. "expected " .. show(expected) .. " +- " .. eps .. ", got " .. show(actual), 2)
    end
end
function t.wait(s) return yield("test_time", s or 0) end
function t.frames(n) return wait_frames(n) end
function t.wait_until(cond, timeout, msg)
    local ok = yield("test_until", cond, timeout or 10)
    if not ok then fail("timed out after " .. (timeout or 10) .. " s waiting for " .. tostring(msg or "condition"), 2) end
end
function t.wait_event(name, timeout)
    local r = table.pack(yield("test_event", name, timeout or 10))
    if r[1] == nil and r.n <= 1 then fail("timed out after " .. (timeout or 10) .. " s waiting for event '" .. name .. "'", 2) end
    return table.unpack(r, 1, r.n)
end
function t.tap(key) t.press(key) wait_frames(1) t.release(key) wait_frames(1) end
function t.tap_pad(button) t.pad_button(button, true) wait_frames(1) t.pad_button(button, false) wait_frames(1) end
function t.hold(key, seconds) t.press(key) t.wait(seconds or 0.5) t.release(key) wait_frames(1) end
function t.click(x, y, button)
    button = button or "left"
    if x then t.mouse(x, y) wait_frames(1) end
    t.button(button, true) wait_frames(1) t.button(button, false) wait_frames(1)
end
-- The interactive widgets of the last frame by the id the game gave them: `test.widget("save")`, `test.click_widget("save")`.
function t.widget(id)
    id = tostring(id)
    for _, w in ipairs(t.widgets()) do
        if w.id == id then return w end
    end
    local names = {}
    for _, w in ipairs(t.widgets()) do table.insert(names, w.kind .. " " .. w.id) end
    fail("no widget with id " .. show(id) .. " on screen (widgets: " .. (#names > 0 and table.concat(names, ", ") or "none") .. ")", 2)
end
function t.click_widget(id)
    local w = t.widget(id)
    t.click(w.x + w.w / 2, w.y + w.h / 2)
end
function t.type(text) t.text(text) wait_frames(1) end
function t.sees(s)
    for _, x in ipairs(t.texts()) do
        if string.find(x, s, 1, true) then return true end
    end
    return false
end
function t.sees_exact(s)
    for _, x in ipairs(t.texts()) do
        if x == s then return true end
    end
    return false
end
function t.expect_text(s, msg)
    if not t.sees(s) then fail((msg and (msg .. ": ") or "") .. "text " .. show(s) .. " is not on screen (drawn: " .. table.concat(t.texts(), " | ") .. ")", 2) end
end
function t.wait_text(s, timeout)
    local ok = yield("test_until", function() return t.sees(s) end, timeout or 5)
    if not ok then
        local drawn = string.sub(table.concat(t.texts(), " | "), 1, 1500)
        fail("timed out after " .. (timeout or 5) .. " s waiting for text " .. show(s)
            .. " on screen (drawn: " .. (drawn ~= "" and drawn or "none") .. ")", 2)
    end
end
function t.sync(name, timeout)
    arrive(name)
    local ok = yield("test_until", function() return arrived(name) end, timeout or 10)
    if not ok then fail("timed out after " .. (timeout or 10) .. " s at test.sync('" .. name .. "'): not every player got there", 2) end
end
function t.find(name, timeout)
    local o
    t.wait_until(function() o = find(name) return o ~= nil end, timeout or 5, "object '" .. name .. "'")
    return o
end
"#;

fn key(name: &str, what: &str) -> LuaResult<Key> {
    Key::resolve(name)
        .and_then(|keys| keys.into_iter().next())
        .ok_or_else(|| rt(format!("{what}: unknown key '{name}' (names like \"e\", \"space\", \"left\", \"f1\")")))
}

fn state(lua: &Lua) -> LuaResult<SharedTest> {
    Ok(lua.app_data_ref::<SharedTest>().ok_or_else(|| rt("test: not a test run"))?.clone())
}

pub(crate) fn push(lua: &Lua, i: TestInput) -> LuaResult<()> {
    crate::convert::try_mut(&*state(lua)?, "test harness")?.input.push(i);
    Ok(())
}

/// Installs the `test` global (test runs only).
pub(crate) fn install(lua: &Lua, shared: SharedTest) -> LuaResult<()> {
    lua.set_app_data(shared);
    let t = lua.create_table()?;
    t.set(
        "speak",
        lua.create_function(|lua, data: Value| {
            let said = crate::synth::samples(&data, "test.speak")?;
            with(lua, |w| {
                w.audio_mut().hearing.say(&said);
                Ok(())
            })
        })?,
    )?;
    t.set("press", lua.create_function(|lua, k: String| push(lua, TestInput::Key(key(&k, "test.press")?, true)))?)?;
    t.set("release", lua.create_function(|lua, k: String| push(lua, TestInput::Key(key(&k, "test.release")?, false)))?)?;
    t.set(
        "button",
        lua.create_function(|lua, (b, down): (String, bool)| {
            let btn =
                MouseButton::from_name(&b).ok_or_else(|| rt(format!("test.button: unknown mouse button '{b}' (left, right, middle)")))?;
            push(lua, TestInput::Button(btn, down))
        })?,
    )?;
    t.set("mouse", lua.create_function(|lua, (Num(x), Num(y)): (Num, Num)| push(lua, TestInput::Move(x, y)))?)?;
    t.set(
        "pad_button",
        lua.create_function(|lua, (name, down): (String, bool)| {
            let button = PadButton::from_name(&name).ok_or_else(|| rt(format!("test.pad_button: unknown gamepad button '{name}'")))?;
            push(lua, TestInput::PadButton(button, down))
        })?,
    )?;
    t.set(
        "pad_axis",
        lua.create_function(|lua, (name, Num(value)): (String, Num)| {
            let axis = PadAxis::from_name(&name).ok_or_else(|| rt(format!("test.pad_axis: unknown gamepad axis '{name}'")))?;
            let min = if matches!(axis, PadAxis::LT | PadAxis::RT) { 0.0 } else { -1.0 };
            if !(min..=1.0).contains(&value) {
                return Err(rt(format!("test.pad_axis: {name} must be between {min} and 1")));
            }
            push(lua, TestInput::PadAxis(axis, value))
        })?,
    )?;
    t.set(
        "pad_motion",
        lua.create_function(|lua, (gyro, acceleration): (mlua::Vector, Option<mlua::Vector>)| {
            let v = |v: mlua::Vector| spark_core::Vec3::new(v.x(), v.y(), v.z());
            let acceleration = acceleration.map_or(spark_core::Vec3::Y, v);
            let down = -acceleration.try_normalize().unwrap_or(spark_core::Vec3::Y);
            push(lua, TestInput::PadMotion(spark_core::pad_motion::Motion { gyro: v(gyro), acceleration, down }))
        })?,
    )?;
    t.set("text", lua.create_function(|lua, s: String| push(lua, TestInput::Text(s)))?)?;
    crate::windows::add_test_functions(lua, &t)?;
    // The named widgets of the last frame: { id, kind, x, y, w, h, text }.
    t.set(
        "widgets",
        lua.create_function(|lua, ()| {
            let list = with(lua, |w| Ok(w.ui.last_widgets().to_vec()))?;
            let out = lua.create_table()?;
            for info in list {
                let e = lua.create_table()?;
                e.set("id", info.name)?;
                e.set("kind", info.kind)?;
                e.set("x", info.rect.x)?;
                e.set("y", info.rect.y)?;
                e.set("w", info.rect.w)?;
                e.set("h", info.rect.h)?;
                e.set("text", info.text)?;
                out.push(e)?;
            }
            Ok(out)
        })?,
    )?;
    // Strings the game drew (draw.text, ui.label, ...) in the last frame, in draw order.
    t.set("texts", lua.create_function(|lua, ()| with(lua, |w| Ok(w.canvas.drawn_texts().to_vec())))?)?;
    t.set(
        "played_sounds",
        lua.create_function(|lua, ()| {
            let state = state(lua)?;
            let frame = state.try_borrow().map_err(|_| rt("test.played_sounds: test harness is busy"))?;
            lua.create_sequence_from(frame.played_sounds.iter().map(String::as_str))
        })?,
    )?;
    t.set(
        "step",
        lua.create_function(|lua, name: String| {
            log::info!("test step: {name}");
            crate::convert::try_mut(&*state(lua)?, "test harness")?.step = Some(name);
            Ok(())
        })?,
    )?;
    t.set(
        "expect_script_error",
        lua.create_function(|lua, text: String| {
            if text.trim().is_empty() {
                return Err(rt("test.expect_script_error: give a part of the error message, e.g. \"boom\""));
            }
            crate::convert::try_mut(&*state(lua)?, "test harness")?.expected_failures.push(text);
            Ok(())
        })?,
    )?;
    t.set(
        "snapshot",
        lua.create_function(|lua, (name, extra): (String, Value)| {
            let mut text = with(lua, |w| Ok(world_snapshot(w)))?;
            if !extra.is_nil() {
                flatten(&mut text, "state", &extra, 0)?;
            }
            let st = state(lua)?;
            let mut st = crate::convert::try_mut(&st, "test harness")?;
            if st.snapshots.iter().any(|(n, _)| *n == name) {
                return Err(rt(format!("test.snapshot: name '{name}' is used twice in this test")));
            }
            let filename = snapshot_file_name(&name).to_lowercase();
            if let Some((other, _)) = st.snapshots.iter().find(|(n, _)| snapshot_file_name(n).to_lowercase() == filename) {
                return Err(rt(format!("test.snapshot: names '{other}' and '{name}' share a snapshot filename; rename one")));
            }
            st.snapshots.push((name, text));
            Ok(())
        })?,
    )?;
    {
        let st = state(lua)?;
        let st = st.borrow();
        t.set("player", st.player.max(1))?;
        t.set("players", st.players.max(1))?;
    }
    let arrive = lua.create_function(|lua, name: String| {
        let st = state(lua)?;
        let st = st.borrow();
        crate::convert::try_mut(&st.sync, "test sync")?.entry(name).or_default().insert(st.player.max(1));
        Ok(())
    })?;
    let arrived = lua.create_function(|lua, name: String| {
        let st = state(lua)?;
        let st = st.borrow();
        Ok(st.sync.borrow().get(&name).map_or(0, |s| s.len()) >= st.players.max(1) as usize)
    })?;
    lua.globals().set("test", t)?;
    lua.load(PRELUDE).set_name("=test").call::<()>((arrive, arrived))?;
    Ok(())
}

fn num(n: f32) -> String {
    let s = format!("{n:.2}");
    if s == "-0.00" { "0.00".into() } else { s }
}

fn vec3(v: Vec3) -> String {
    format!("({}, {}, {})", num(v.x), num(v.y), num(v.z))
}

/// Safe filename segment for a scenario snapshot; the CLI and runtime use the same mapping.
pub fn snapshot_file_name(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// The world as `key = value` lines (sorted, rounded): named objects in full, unnamed ones counted.
pub fn world_snapshot(w: &World) -> String {
    let mut lines = Vec::new();
    let c = &w.scene.camera;
    lines.push(format!("camera = pos {} forward {}", vec3(c.position), vec3(c.forward())));
    let mut unnamed = 0usize;
    let mut named: Vec<(String, String)> = Vec::new();
    for (_, o) in w.scene.objects() {
        if o.name.is_empty() {
            unnamed += 1;
            continue;
        }
        let e = o.euler();
        let mut v = format!(
            "pos {} rot {} scale {}",
            vec3(o.transform.position),
            vec3(Vec3::new(e.x.to_degrees(), e.y.to_degrees(), e.z.to_degrees())),
            vec3(o.transform.scale)
        );
        if let Some(p) = o.parent().and_then(|p| w.scene.get(p)) {
            let _ = write!(v, " parent {:?}", p.name);
        }
        if let Some(b) = &o.body {
            let _ = write!(v, " body {}", b.kind.name());
        }
        if !o.visible {
            v.push_str(" hidden");
        }
        named.push((o.name.clone(), v));
    }
    named.sort();
    let mut prev: Option<(String, usize)> = None;
    for (name, v) in named {
        // Same name several times: obj "coin", obj "coin"[2], ...
        let n = match &prev {
            Some((p, n)) if *p == name => n + 1,
            _ => 1,
        };
        let key = if n == 1 { format!("obj {name:?}") } else { format!("obj {name:?}[{n}]") };
        lines.push(format!("{key} = {v}"));
        prev = Some((name, n));
    }
    lines.push(format!("objects.unnamed = {unnamed}"));
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Appends `prefix.key = value` lines for a Lua value (tables recursively, keys sorted).
fn flatten(out: &mut String, prefix: &str, v: &Value, depth: usize) -> LuaResult<()> {
    if depth > 12 {
        return Err(rt(format!("test.snapshot: '{prefix}' is nested too deep (a cycle?)")));
    }
    match v {
        Value::Table(t) => flatten_table(out, prefix, t, depth),
        Value::Nil => Ok(()),
        Value::Boolean(b) => {
            writeln!(out, "{prefix} = {b}").unwrap_or(());
            Ok(())
        }
        Value::Integer(i) => {
            writeln!(out, "{prefix} = {i}").unwrap_or(());
            Ok(())
        }
        Value::Number(n) => {
            let s = if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", *n as i64) } else { num(*n as f32) };
            writeln!(out, "{prefix} = {s}").unwrap_or(());
            Ok(())
        }
        Value::String(s) => {
            writeln!(out, "{prefix} = {:?}", s.to_string_lossy()).unwrap_or(());
            Ok(())
        }
        Value::Vector(x) => {
            writeln!(out, "{prefix} = {}", vec3(Vec3::new(x.x(), x.y(), x.z()))).unwrap_or(());
            Ok(())
        }
        other => {
            // Objects and other userdata: their tostring() (e.g. the object name).
            let s = match other {
                Value::UserData(_) => other.to_string().unwrap_or_else(|_| "<userdata>".into()),
                _ => format!("<{}>", other.type_name()),
            };
            writeln!(out, "{prefix} = {s}").unwrap_or(());
            Ok(())
        }
    }
}

fn flatten_table(out: &mut String, prefix: &str, t: &Table, depth: usize) -> LuaResult<()> {
    let mut entries: Vec<(String, Value)> = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        let key = match &k {
            Value::String(s) => s.to_string_lossy(),
            Value::Integer(i) => format!("{i:08}"),
            Value::Number(n) => format!("{n}"),
            other => format!("<{}>", other.type_name()),
        };
        entries.push((key, v));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if entries.is_empty() {
        let _ = writeln!(out, "{prefix} = {{}}");
    }
    for (k, v) in entries {
        // Integer keys were zero-padded for sorting only.
        let shown = if k.len() == 8 && k.bytes().all(|b| b.is_ascii_digit()) { k.trim_start_matches('0').to_string() } else { k };
        let shown = if shown.is_empty() { "0".into() } else { shown };
        flatten(out, &format!("{prefix}.{shown}"), &v, depth + 1)?;
    }
    Ok(())
}

/// One line of a snapshot diff.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Added(String, String),
    Removed(String, String),
    Changed(String, String, String),
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Change::Added(k, v) => write!(f, "+ {k} = {v}   (new)"),
            Change::Removed(k, v) => write!(f, "- {k} = {v}   (gone)"),
            Change::Changed(k, a, b) => {
                // Objects: only the fields that changed (`pos (0, 1, 0) -> (0, 3, 0)`).
                let (fa, fb) = (fields(a), fields(b));
                let same_names = fa.len() == fb.len() && fa.iter().zip(&fb).all(|(x, y)| x.0 == y.0);
                if same_names && fa.len() > 1 {
                    let parts: Vec<String> = fa
                        .iter()
                        .zip(&fb)
                        .filter(|(x, y)| x.1 != y.1)
                        .map(|(x, y)| if x.0.is_empty() { format!("{} -> {}", x.1, y.1) } else { format!("{} {} -> {}", x.0, x.1, y.1) })
                        .collect();
                    write!(f, "~ {k}: {}", parts.join(", "))
                } else {
                    write!(f, "~ {k}: {a}  ->  {b}")
                }
            }
        }
    }
}

/// Fields without a value in object lines.
const FLAGS: &[&str] = &["hidden"];

/// `pos (1, 2, 3) rot (0, 0, 0) hidden` -> [("pos", "(1, 2, 3)"), ("rot", "(0, 0, 0)"), ("hidden", "")].
fn fields(v: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut depth = 0i32;
    let mut word = String::new();
    let mut words: Vec<String> = Vec::new();
    for c in v.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if c == ' ' && depth == 0 {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    for w in words {
        let is_name = w.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        match out.last_mut() {
            // `body dynamic`: a word right after a field name is its value (flags like `hidden` stand alone).
            Some(last) if last.1.is_empty() && !last.0.is_empty() && (!is_name || !FLAGS.contains(&last.0.as_str())) => last.1 = w,
            Some(last) if !is_name => {
                last.1.push(' ');
                last.1.push_str(&w);
            }
            _ if is_name => out.push((w, String::new())),
            _ => out.push((String::new(), w)),
        }
    }
    out
}

fn parse_lines(s: &str) -> Vec<(String, String)> {
    s.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match l.split_once(" = ") {
            Some((k, v)) => (k.trim().to_string(), v.trim().to_string()),
            None => (l.trim().to_string(), String::new()),
        })
        .collect()
}

/// Differences between an expected snapshot and the actual one, by key.
pub fn diff(expected: &str, actual: &str) -> Vec<Change> {
    let old = parse_lines(expected);
    let new = parse_lines(actual);
    let old_map: std::collections::HashMap<&str, &str> = old.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let new_map: std::collections::HashMap<&str, &str> = new.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut out = Vec::new();
    for (k, v) in &old {
        match new_map.get(k.as_str()) {
            None => out.push(Change::Removed(k.clone(), v.clone())),
            Some(nv) if nv != v => out.push(Change::Changed(k.clone(), v.clone(), nv.to_string())),
            _ => {}
        }
    }
    for (k, v) in &new {
        if !old_map.contains_key(k.as_str()) {
            out.push(Change::Added(k.clone(), v.clone()));
        }
    }
    out
}

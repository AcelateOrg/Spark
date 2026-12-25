//! The script debugger: breakpoints, stepping, errors and values of a paused game, for a client on the other side of a
//! [`DebugHost`] (the editor, or `spark debug` for VS Code and others). The messages are `spark_devtools::debug`; the VM
//! side is the crate `spark-luau-debug`.
//!
//! # How a pause works
//!
//! The game is paused by *not returning* from the hook of the VM: [`Debugger::stop`] runs a small loop that answers the
//! client and lets the host keep its window alive. Leaving the script (`lua_break`) and coming back later would be nicer to
//! the rest of the frame, but Luau can only do that when nothing but Luau is on the stack, and nearly every script of a
//! game is called from Rust in the middle of a frame (`update`, an event, a UI callback). While the loop runs, the world
//! is where a script always finds it, so expressions can use the whole API.
//!
//! # What it costs
//!
//! Without a host nothing here runs: the call sites test one thread local flag. With a host and no client the scripts are
//! compiled with the names of their locals (needed in case a client comes) and are otherwise the same. With a client they
//! run in the interpreter, and those loaded meanwhile are not optimized, so that every line and local can be seen.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use mlua::{AnyUserData, FromLuaMulti, Function, IntoLuaMulti, Lua, MultiValue, Table, Thread, Value};
use spark_core::World;
use spark_core::clock::Instant;
use spark_devtools::debug::{
    Breakpoint, BreakpointState, DebugCommand, DebugMessage, DebugReply, DebugScope, DebugThread, DebugVariable, ErrorPause, MAIN_THREAD,
    StackFrame, StopReason,
};
use spark_luau_debug::{self as vm, Event, StepMode};

use crate::convert::{LuaResult, rt, with};

/// The way to the client, and what the window needs during a pause. Everything is called on the thread of the game.
pub trait DebugHost {
    /// The next command with its request number, if one has arrived.
    fn receive(&self) -> Option<(u64, DebugCommand)>;
    fn send(&self, message: DebugMessage);
    /// `false` = the client is gone and nobody could continue a paused game.
    fn alive(&self) -> bool;
    /// The game stops now / runs on.
    fn pause(&self, _world: &mut World, _paused: bool) {}
    /// Called over and over during a pause: handle the window, then sleep for a moment.
    fn idle(&self) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

thread_local! {
    /// A client is attached to the game whose script runs now.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Longest run of an expression, a condition or a log text.
const EVALUATE_LIMIT: Duration = Duration::from_secs(2);
/// The interrupt of the VM (every loop round and call) looks for commands once in so many times.
const POLL_EVERY: u32 = 512;
/// Most frames of one call stack that are sent.
const MAX_FRAMES: usize = 200;
/// Children sent for one request without a count.
const PAGE: usize = 200;
/// Entries of a table that are looked at.
const MAX_ENTRIES: usize = 100_000;
/// Length of a value in the lists.
const MAX_TEXT: usize = 160;
/// Thread numbers of tasks start here ([`MAIN_THREAD`] is the paused code).
const FIRST_TASK: u64 = 1000;

/// Chunk names of the debugger's own Luau code.
const GUARD: &str = "=spark.debug";

struct Point {
    spec: Breakpoint,
    /// The line it landed on.
    at: Option<u32>,
    hits: u32,
    condition: Option<Result<Function, String>>,
    log: Option<Vec<LogPart>>,
}

#[derive(Clone)]
enum LogPart {
    Text(String),
    Value(Result<Function, String>),
}

struct Chunk {
    main: Function,
    /// Lines with a breakpoint in the bytecode.
    lines: BTreeSet<u32>,
}

#[derive(Clone)]
struct FrameRef {
    thread: Thread,
    index: i32,
}

/// Something with children.
#[derive(Clone)]
struct Node {
    /// Position in `Debugger::frames`: expressions for its children are evaluated there.
    frame: Option<usize>,
    kind: NodeKind,
}

#[derive(Clone)]
enum NodeKind {
    Locals,
    Upvalues,
    Globals,
    Varargs,
    Value(Value),
}

/// How a child is written back.
#[derive(Clone)]
enum Slot {
    Local(i32),
    Upvalue(i32),
    Key(Value),
    Field(String),
    Fixed,
}

struct Child {
    name: String,
    value: Value,
    slot: Slot,
}

struct RunTo {
    file: String,
    line: u32,
    at: Option<u32>,
}

pub(crate) struct Debugger {
    host: Rc<dyn DebugHost>,
    deadline: Rc<Cell<Option<Instant>>>,
    /// The first load waits until a client attached.
    wait: Cell<bool>,
    attached: Cell<bool>,
    errors: Cell<ErrorPause>,
    entry: Cell<bool>,
    points: RefCell<Vec<Point>>,
    chunks: RefCell<HashMap<String, Chunk>>,
    run_to: RefCell<Option<RunTo>>,
    /// Why the game stops when the step that is under way ends.
    reason: Cell<StopReason>,
    paused: Cell<bool>,
    /// Code of the debugger runs (an expression): no breakpoints in it.
    quiet: Cell<bool>,
    /// Void after the pause.
    frames: RefCell<Vec<FrameRef>>,
    nodes: RefCell<Vec<Node>>,
    /// Where names of the running expression are looked up.
    scope: RefCell<Option<FrameRef>>,
    /// The error the game stopped at last: it passes through other calls on its way up.
    reported: RefCell<Option<String>>,
    /// The call with an error that the wrapped `pcall` told about: the VM reports the same one again.
    told: Cell<Option<(usize, usize)>>,
    polls: Cell<u32>,
}

/// The guard around functions that are called from Rust, see [`call`].
struct Guard(Function);

const ENVIRONMENT: &str = "spark.debug.environment";

/// The debugger of this VM, while a client is attached.
fn active(lua: &Lua) -> Option<Rc<Debugger>> {
    if !ACTIVE.get() {
        return None;
    }
    lua.app_data_ref::<Rc<Debugger>>().map(|d| Rc::clone(&d))
}

/// Calls a function of the game from Rust. Like `f.call`, but an error in it can pause the game where it happens.
pub(crate) fn call<R: FromLuaMulti>(lua: &Lua, f: &Function, args: impl IntoLuaMulti) -> LuaResult<R> {
    let guard = active(lua)
        .filter(|d| d.errors.get() != ErrorPause::Never && !d.quiet.get())
        .and_then(|_| lua.app_data_ref::<Guard>().map(|g| g.0.clone()));
    let Some(guard) = guard else { return f.call(args) };
    let mut all = args.into_lua_multi(lua)?;
    all.push_front(Value::Function(f.clone()));
    let mut out = guard.call::<MultiValue>(all)?;
    if out.pop_front() == Some(Value::Boolean(true)) {
        return R::from_lua_multi(out, lua);
    }
    Err(match out.pop_front().unwrap_or(Value::Nil) {
        Value::Error(e) => *e,
        other => rt(text_of(&other)),
    })
}

/// A task ended with an error; its stack is still there.
pub(crate) fn task_failed(lua: &Lua, thread: &Thread, error: &mlua::Error) {
    if let Some(d) = active(lua) {
        d.failed(lua, thread, &error.to_string(), true);
    }
}

/// From the interrupt of the VM: a script that runs for long still hears "pause".
pub(crate) fn poll(lua: &Lua) {
    if !ACTIVE.get() {
        return;
    }
    let Some(d) = active(lua) else { return };
    let n = d.polls.get().wrapping_add(1);
    d.polls.set(n);
    if n % POLL_EVERY == 0 && !d.quiet.get() && !d.paused.get() {
        d.receive(Some(lua));
    }
}

/// The function of a file that is about to run for the first time (or again, after a hot reload).
pub(crate) fn loaded(lua: &Lua, file: &str, main: &Function) {
    let debugger = lua.app_data_ref::<Rc<Debugger>>().map(|d| Rc::clone(&d));
    if let Some(d) = debugger {
        d.loaded(lua, file, main);
    }
}

/// Settings of the compiler for scripts of this VM.
pub(crate) fn compiler(lua: &Lua, compiler: mlua::chunk::Compiler) -> mlua::chunk::Compiler {
    match lua.app_data_ref::<Rc<Debugger>>() {
        None => compiler,
        Some(d) if d.attached.get() => compiler.set_debug_level(2).set_optimization_level(0),
        Some(_) => compiler.set_debug_level(2),
    }
}

/// Before the script of the game runs: installs the hooks in a new VM.
pub(crate) fn install(lua: &Lua, debugger: Option<&Rc<Debugger>>) -> LuaResult<()> {
    let Some(debugger) = debugger else { return Ok(()) };
    debugger.install(lua)
}

/// Around every call into the script. `Entered` ends it.
pub(crate) fn enter(lua: &Lua, debugger: Option<&Rc<Debugger>>) -> Option<Entered> {
    let Some(d) = debugger else {
        if ACTIVE.get() {
            ACTIVE.set(false);
        }
        return None;
    };
    d.reported.take();
    d.receive(Some(lua));
    ACTIVE.set(d.attached.get());
    d.attached.get().then(|| Entered(lua.clone()))
}

pub(crate) struct Entered(Lua);

impl Drop for Entered {
    fn drop(&mut self) {
        let _ = vm::left(&self.0);
    }
}

fn same_file(a: &str, b: &str) -> bool {
    // Editors differ in the case of a Windows path, and a drive has no two files that differ in case only.
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn tidy(file: &str) -> String {
    let file = file.replace('\\', "/");
    file.strip_prefix("./").unwrap_or(&file).to_string()
}

/// `>= 5`, `% 3`, `5`, ... of a breakpoint.
fn hits_match(rule: &str, hits: u32) -> Result<bool, String> {
    let rule = rule.trim();
    let digits = rule.trim_start_matches(|c: char| !c.is_ascii_digit());
    let n: u32 = digits.trim().parse().map_err(|_| format!("hit count '{rule}' is not a number, like 5 or >= 5"))?;
    Ok(match rule[..rule.len() - digits.len()].trim() {
        "" | "=" | "==" => hits == n,
        ">" => hits > n,
        ">=" => hits >= n,
        "<" => hits < n,
        "<=" => hits <= n,
        "%" => n != 0 && hits.is_multiple_of(n),
        op => return Err(format!("hit count: unknown operator '{op}' (allowed: ==, >, >=, <, <=, %)")),
    })
}

impl Debugger {
    pub(crate) fn new(host: Rc<dyn DebugHost>, deadline: Rc<Cell<Option<Instant>>>, wait: bool) -> Rc<Self> {
        Rc::new(Self {
            host,
            deadline,
            wait: Cell::new(wait),
            attached: Cell::new(false),
            errors: Cell::default(),
            entry: Cell::new(false),
            points: RefCell::default(),
            chunks: RefCell::default(),
            run_to: RefCell::default(),
            reason: Cell::new(StopReason::Step),
            paused: Cell::new(false),
            quiet: Cell::new(false),
            frames: RefCell::default(),
            nodes: RefCell::default(),
            scope: RefCell::default(),
            reported: RefCell::default(),
            told: Cell::new(None),
            polls: Cell::new(0),
        })
    }

    pub(crate) fn attached(&self) -> bool {
        self.attached.get()
    }

    /// Commands that arrived between two frames.
    pub(crate) fn pump(&self, lua: Option<&Lua>) {
        self.receive(lua);
    }

    /// Before the first load: until the client has sent its breakpoints.
    pub(crate) fn wait_for_client(&self) {
        if !self.wait.get() {
            return;
        }
        log::info!("waiting for the debugger");
        // A client that leaves again before the scripts are loaded clears `wait`.
        while self.wait.get() && !self.attached.get() && self.host.alive() {
            self.receive(None);
            self.host.idle();
        }
        self.wait.set(false);
    }

    /// The VM goes away: nothing of it may stay.
    pub(crate) fn forget(&self) {
        self.chunks.borrow_mut().clear();
        self.frames.borrow_mut().clear();
        self.nodes.borrow_mut().clear();
        self.scope.take();
        if let Some(run) = &mut *self.run_to.borrow_mut() {
            run.at = None;
        }
        for p in &mut *self.points.borrow_mut() {
            (p.at, p.condition, p.log) = (None, None, None);
        }
    }

    fn install(self: &Rc<Self>, lua: &Lua) -> LuaResult<()> {
        lua.set_app_data(Rc::clone(self));
        let d = Rc::clone(self);
        vm::install(lua, move |lua, event| {
            d.event(lua, event);
            Ok(())
        })?;
        lua.set_named_registry_value(ENVIRONMENT, self.environment(lua)?)?;
        let failed = |d: &Rc<Self>, uncaught: bool| {
            let d = Rc::clone(d);
            lua.create_function(move |lua, error: Value| {
                d.failed(lua, &lua.current_thread(), &text_of(&error), uncaught);
                Ok(error)
            })
        };
        let globals = lua.globals();
        let xpcall: Function = globals.raw_get("xpcall")?;
        let guard: Function = lua
            .load("local xpcall, failed = ...\nreturn function(f, ...) return xpcall(f, failed, ...) end")
            .set_name(GUARD)
            .call((xpcall.clone(), failed(self, true)?))?;
        lua.set_app_data(Guard(guard));
        if self.attached.get() {
            // The VM tells about an error in a `pcall` only from coroutines, so "pause on all errors" needs these two.
            let (pcall, xpcall): (Function, Function) = lua
                .load(
                    "local xpcall, failed = ...\n\
                     local function pcall(f, ...) return xpcall(f, failed, ...) end\n\
                     local function wrapped(f, handler, ...)\n\
                         return xpcall(f, function(e) failed(e) return handler(e) end, ...)\n\
                     end\n\
                     return pcall, wrapped",
                )
                .set_name(crate::PCALL)
                .call((xpcall, failed(self, false)?))?;
            globals.raw_set("pcall", pcall)?;
            globals.raw_set("xpcall", xpcall)?;
            self.engage(lua);
            if self.entry.replace(false) {
                self.request_stop(lua, StopReason::Entry);
            }
        }
        Ok(())
    }

    /// A VM operation that fails (out of memory) must not hurt the game.
    fn report<T>(result: LuaResult<T>) -> Option<T> {
        result.map_err(|e| log::warn!("debugger: {e}")).ok()
    }

    fn engage(&self, lua: &Lua) {
        Self::report(vm::attach(lua, true));
        Self::report(vm::watch_errors(lua, self.errors.get() == ErrorPause::All));
        ACTIVE.set(true);
    }

    fn detach(&self, lua: Option<&Lua>) {
        if !self.attached.replace(false) {
            return;
        }
        self.points.borrow_mut().clear();
        self.run_to.take();
        self.errors.set(ErrorPause::Never);
        ACTIVE.set(false);
        if let Some(lua) = lua {
            self.place(lua);
            Self::report(vm::attach(lua, false));
        }
        log::info!("debugger detached");
    }

    fn receive(&self, lua: Option<&Lua>) {
        while let Some((request, command)) = self.host.receive() {
            self.command(lua, request, command);
        }
        if self.attached.get() && !self.host.alive() {
            self.detach(lua);
        }
    }

    /// Pauses at the next line of any script.
    fn request_stop(&self, lua: &Lua, reason: StopReason) {
        self.reason.set(reason);
        Self::report(vm::arm(lua, &lua.current_thread(), 0, 0, StepMode::Next));
    }

    // ------------------------------------------------------------ breakpoints

    fn loaded(&self, lua: &Lua, file: &str, main: &Function) {
        {
            let mut chunks = self.chunks.borrow_mut();
            if let Some(old) = chunks.insert(file.to_string(), Chunk { main: main.clone(), lines: BTreeSet::new() }) {
                // Functions of the old version may still run (a waiting task), at lines that mean nothing any more.
                for line in old.lines {
                    let _ = vm::set_breakpoint(lua, &old.main, line, false);
                }
            }
        }
        if self.attached.get() && self.place(lua) {
            self.send_points();
        }
    }

    /// Brings the breakpoints of the VM in line with the list. `true` = one of them has moved.
    fn place(&self, lua: &Lua) -> bool {
        let mut moved = false;
        let mut points = self.points.borrow_mut();
        let mut run_to = self.run_to.borrow_mut();
        let mut chunks = self.chunks.borrow_mut();
        let found = |chunks: &mut HashMap<String, Chunk>, file: &str, line: u32, wanted: &mut HashMap<String, BTreeSet<u32>>| {
            let (name, chunk) = chunks.iter_mut().find(|(name, _)| same_file(name, file))?;
            let at = Self::report(vm::set_breakpoint(lua, &chunk.main, line, true)).flatten()?;
            wanted.entry(name.clone()).or_default().insert(at);
            Some(at)
        };
        let mut wanted: HashMap<String, BTreeSet<u32>> = HashMap::new();
        for p in points.iter_mut() {
            let at = found(&mut chunks, &p.spec.file, p.spec.line, &mut wanted);
            moved |= at != p.at;
            p.at = at;
        }
        if let Some(run) = &mut *run_to {
            run.at = found(&mut chunks, &run.file, run.line, &mut wanted);
        }
        for (name, chunk) in chunks.iter_mut() {
            let wanted = wanted.remove(name).unwrap_or_default();
            for &line in chunk.lines.difference(&wanted) {
                Self::report(vm::set_breakpoint(lua, &chunk.main, line, false));
            }
            chunk.lines = wanted;
        }
        moved
    }

    fn send_points(&self) {
        let chunks = self.chunks.borrow();
        let states = self
            .points
            .borrow()
            .iter()
            .map(|p| {
                let known = chunks.keys().any(|name| same_file(name, &p.spec.file));
                let message = match (p.at, known) {
                    (Some(_), _) => None,
                    (None, true) => Some("no code at or below this line".to_string()),
                    (None, false) => Some("the game has not loaded this file yet".to_string()),
                };
                BreakpointState { id: p.spec.id, line: p.at, message }
            })
            .collect();
        self.host.send(DebugMessage::Breakpoints { states });
    }

    fn set_points(&self, lua: Option<&Lua>, list: Vec<Breakpoint>) {
        {
            let mut points = self.points.borrow_mut();
            let mut old = std::mem::take(&mut *points);
            *points = list
                .into_iter()
                .map(|mut spec| {
                    spec.file = tidy(&spec.file);
                    // Hits are counted on while other breakpoints change.
                    let at = old.iter().position(|p| p.spec == spec);
                    at.map(|i| old.swap_remove(i)).unwrap_or(Point { spec, at: None, hits: 0, condition: None, log: None })
                })
                .collect();
        }
        if let Some(lua) = lua {
            self.place(lua);
        }
        self.send_points();
    }

    // ------------------------------------------------------------ events of the VM

    fn event(&self, lua: &Lua, event: Event) {
        if self.quiet.get() || self.paused.get() || !self.attached.get() {
            return;
        }
        match event {
            Event::Step => self.stop(lua, &lua.current_thread(), self.reason.get(), None, Vec::new()),
            Event::Break { step } => self.hit(lua, step),
            Event::Error(value) => {
                let thread = lua.current_thread();
                if self.told.take() != self.place_of(lua, &thread) {
                    self.failed(lua, &thread, &text_of(&value), false);
                }
            }
        }
    }

    fn hit(&self, lua: &Lua, step: bool) {
        let thread = lua.current_thread();
        let Some(top) = Self::report(self.script_frames(lua, &thread, 1)).and_then(|f| f.into_iter().next()) else { return };
        let (file, line) = (top.1.source[1..].to_string(), top.1.line.unwrap_or(0));
        let here = FrameRef { thread: thread.clone(), index: top.0 };
        let mut reason = step.then(|| self.reason.get());
        let (mut ids, mut text) = (Vec::new(), None);
        let count = self.points.borrow().len();
        for i in 0..count {
            {
                let points = self.points.borrow();
                let p = &points[i];
                if p.at != Some(line) || !same_file(&p.spec.file, &file) {
                    continue;
                }
            }
            match self.counts(lua, i, &here) {
                Ok(false) => {}
                Ok(true) => {
                    let id = self.points.borrow()[i].spec.id;
                    if self.points.borrow()[i].spec.log.is_some() {
                        let text = self.log_text(lua, i, &here);
                        log::info!("[{file}:{line}] {text}");
                        self.host.send(DebugMessage::Log { text, file: file.clone(), line });
                    } else {
                        ids.push(id);
                        reason = Some(StopReason::Breakpoint);
                    }
                }
                // A condition that cannot be evaluated is a mistake to fix, not a breakpoint that never stops.
                Err(e) => {
                    ids.push(self.points.borrow()[i].spec.id);
                    reason = Some(StopReason::Breakpoint);
                    text = Some(e);
                }
            }
        }
        let arrived = self.run_to.borrow().as_ref().is_some_and(|r| r.at == Some(line) && same_file(&r.file, &file));
        if arrived && ids.is_empty() {
            reason = Some(StopReason::Goto);
        }
        if let Some(reason) = reason {
            self.stop(lua, &thread, reason, text, ids);
        }
    }

    /// Whether this hit of breakpoint `i` counts.
    fn counts(&self, lua: &Lua, i: usize, here: &FrameRef) -> Result<bool, String> {
        let condition = {
            let mut points = self.points.borrow_mut();
            let p = &mut points[i];
            let spec = p.spec.condition.as_deref().map(str::trim).filter(|c| !c.is_empty());
            // Compiled once: a condition in a hot loop runs thousands of times.
            spec.map(|text| p.condition.get_or_insert_with(|| self.compile(lua, text)).clone())
        };
        if let Some(condition) = condition {
            let value = condition.and_then(|f| self.run(lua, &f, Some(here))).map_err(|e| format!("condition: {e}"))?;
            if matches!(value.front(), None | Some(Value::Nil | Value::Boolean(false))) {
                return Ok(false);
            }
        }
        let mut points = self.points.borrow_mut();
        let p = &mut points[i];
        p.hits += 1;
        p.spec.hits.as_deref().filter(|h| !h.trim().is_empty()).map_or(Ok(true), |rule| hits_match(rule, p.hits))
    }

    fn log_text(&self, lua: &Lua, i: usize, here: &FrameRef) -> String {
        let parts = {
            let mut points = self.points.borrow_mut();
            let p = &mut points[i];
            let template = p.spec.log.clone().unwrap_or_default();
            p.log.get_or_insert_with(|| self.log_parts(lua, &template)).clone()
        };
        parts
            .into_iter()
            .map(|part| match part {
                LogPart::Text(text) => text,
                LogPart::Value(f) => match f.and_then(|f| self.run(lua, &f, Some(here))) {
                    Ok(values) => values.iter().map(|v| self.quietly(|| plain(v))).collect::<Vec<_>>().join(", "),
                    Err(e) => format!("<{e}>"),
                },
            })
            .collect()
    }

    /// `hp {self.hp} of {max}`; a brace that is not closed is text.
    fn log_parts(&self, lua: &Lua, template: &str) -> Vec<LogPart> {
        let mut parts = Vec::new();
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            let mut depth = 0;
            let close = rest[open..].char_indices().find_map(|(i, c)| {
                depth += i32::from(c == '{') - i32::from(c == '}');
                (depth == 0).then_some(open + i)
            });
            let Some(close) = close else { break };
            parts.push(LogPart::Text(rest[..open].to_string()));
            parts.push(LogPart::Value(self.compile(lua, &rest[open + 1..close])));
            rest = &rest[close + 1..];
        }
        parts.push(LogPart::Text(rest.to_string()));
        parts
    }

    /// An error on its way up. `uncaught`: seen by a call from Rust or a task, not by a `pcall`.
    fn failed(&self, lua: &Lua, thread: &Thread, text: &str, uncaught: bool) {
        if self.quiet.get() || self.paused.get() || !self.attached.get() {
            return;
        }
        let text = crate::clean_error(text);
        if self.reported.borrow().as_ref().is_some_and(|old| text.contains(old.as_str())) {
            return;
        }
        let wanted = match self.errors.get() {
            ErrorPause::Never => false,
            ErrorPause::All => true,
            ErrorPause::Uncaught => uncaught && !self.caught(lua, thread),
        };
        if !wanted {
            return;
        }
        if !uncaught {
            self.told.set(self.place_of(lua, thread));
        }
        // The next error with the same text from a `pcall` in a loop is a new one; an uncaught one only passes by again.
        if uncaught {
            *self.reported.borrow_mut() = Some(text.clone());
        }
        self.stop(lua, thread, StopReason::Error, Some(text), Vec::new());
    }

    /// Identifies the call a thread is in.
    fn place_of(&self, lua: &Lua, thread: &Thread) -> Option<(usize, usize)> {
        let index = self.script_frames(lua, thread, 1).ok()?.first()?.0;
        Some((thread.to_pointer() as usize, usize::try_from(index).ok()?))
    }

    /// Whether a `pcall` of the game waits further up.
    fn caught(&self, lua: &Lua, thread: &Thread) -> bool {
        self.threads(lua, thread).iter().any(|t| {
            let frames = vm::frames(lua, t, MAX_FRAMES).unwrap_or_default();
            frames.windows(2).enumerate().any(|(i, pair)| {
                let protected = pair[0].source == "=[C]" && matches!(pair[0].name.as_deref(), Some("pcall" | "xpcall" | "resume"));
                // Around the original there are Spark's own functions of that name.
                let by = frames[i + 1..].iter().find(|f| f.source != crate::PCALL);
                protected && by.is_some_and(|f| f.source.starts_with('@'))
            })
        })
    }

    // ------------------------------------------------------------ the pause

    /// The game stands still in here.
    fn stop(&self, lua: &Lua, thread: &Thread, reason: StopReason, text: Option<String>, breakpoints: Vec<u32>) {
        if !self.host.alive() {
            return self.detach(Some(lua));
        }
        let started = Instant::now();
        self.paused.set(true);
        self.polls.set(0);
        Self::report(vm::disarm(lua));
        if self.run_to.take().is_some() {
            self.place(lua);
        }
        self.frames.borrow_mut().clear();
        self.nodes.borrow_mut().clear();
        let frames = Self::report(self.stack(lua, thread)).unwrap_or_default();
        let failed = reason == StopReason::Error;
        let suspended = with(lua, |w| {
            let suspended = w.input.suspended();
            // Nobody sees the key go up during the pause: everything that is held is let go now.
            w.input.set_suspended(true);
            w.audio.set_halted(true);
            self.host.pause(w, true);
            Ok(suspended)
        });
        self.host.send(DebugMessage::Stopped { reason, text, breakpoints, frames });
        let step = loop {
            let mut go = None;
            while go.is_none()
                && let Some((request, command)) = self.host.receive()
            {
                go = self.command(Some(lua), request, command);
            }
            if let Some(step) = go {
                break step;
            }
            if !self.host.alive() {
                self.detach(Some(lua));
                break None;
            }
            self.host.idle();
        };
        self.frames.borrow_mut().clear();
        self.nodes.borrow_mut().clear();
        if let Some(mode) = step {
            // The call that failed does not go on: the next line is wherever the error is handled.
            let top = Self::report(vm::frames(lua, thread, MAX_FRAMES)).and_then(|f| f.into_iter().find(|f| f.source.starts_with('@')));
            self.reason.set(StopReason::Step);
            match top.filter(|_| !failed) {
                Some(f) => Self::report(vm::arm(lua, thread, f.index, f.line.unwrap_or(0), mode)),
                None => Self::report(vm::arm(lua, thread, 0, 0, StepMode::Next)),
            };
        }
        if let Ok(suspended) = suspended {
            Self::report(with(lua, |w| {
                self.host.pause(w, false);
                w.audio.set_halted(false);
                w.input.set_suspended(suspended);
                Ok(())
            }));
        }
        if self.attached.get() {
            self.host.send(DebugMessage::Continued);
        }
        // The time limit of the script does not run while somebody reads its variables.
        crate::LOAD_TIME.with(|c| c.set(c.get() + started.elapsed()));
        self.paused.set(false);
    }

    /// Handles one command. `Some` = the pause ends (with a step).
    fn command(&self, lua: Option<&Lua>, request: u64, command: DebugCommand) -> Option<Option<StepMode>> {
        let paused = self.paused.get();
        let mut go = None;
        let reply = match command {
            DebugCommand::Attach { breakpoints, errors, stop_on_entry } => {
                self.attached.set(true);
                self.errors.set(errors);
                self.entry.set(stop_on_entry && lua.is_none());
                if let Some(lua) = lua {
                    self.engage(lua);
                    if stop_on_entry && !paused {
                        self.request_stop(lua, StopReason::Entry);
                    }
                }
                self.set_points(lua, breakpoints);
                log::info!("debugger attached");
                Ok(DebugReply::Done)
            }
            DebugCommand::Detach => {
                self.wait.set(false);
                self.detach(lua);
                go = Some(None);
                Ok(DebugReply::Done)
            }
            DebugCommand::SetBreakpoints { breakpoints } => {
                self.set_points(lua, breakpoints);
                Ok(DebugReply::Done)
            }
            DebugCommand::SetErrorPause { errors } => {
                self.errors.set(errors);
                if let Some(lua) = lua {
                    Self::report(vm::watch_errors(lua, errors == ErrorPause::All));
                }
                Ok(DebugReply::Done)
            }
            DebugCommand::Pause => {
                match lua {
                    Some(lua) if !paused && self.attached.get() => self.request_stop(lua, StopReason::Pause),
                    None => self.entry.set(true),
                    Some(_) => {}
                }
                Ok(DebugReply::Done)
            }
            DebugCommand::Continue
            | DebugCommand::StepOver
            | DebugCommand::StepInto
            | DebugCommand::StepOut
            | DebugCommand::RunTo { .. }
                if !paused =>
            {
                Err("the game is not paused".to_string())
            }
            DebugCommand::Continue => {
                go = Some(None);
                Ok(DebugReply::Done)
            }
            DebugCommand::StepOver => {
                go = Some(Some(StepMode::Over));
                Ok(DebugReply::Done)
            }
            DebugCommand::StepInto => {
                go = Some(Some(StepMode::Into));
                Ok(DebugReply::Done)
            }
            DebugCommand::StepOut => {
                go = Some(Some(StepMode::Out));
                Ok(DebugReply::Done)
            }
            DebugCommand::RunTo { file, line } => {
                let file = tidy(&file);
                *self.run_to.borrow_mut() = Some(RunTo { file, line, at: None });
                if let Some(lua) = lua {
                    self.place(lua);
                }
                if self.run_to.borrow().as_ref().is_some_and(|r| r.at.is_none()) {
                    self.run_to.take();
                    Err("there is no code at or below this line".to_string())
                } else {
                    go = Some(None);
                    Ok(DebugReply::Done)
                }
            }
            DebugCommand::Threads => Ok(DebugReply::Threads { threads: lua.map(|lua| self.thread_list(lua)).unwrap_or_default() }),
            _ if !paused => Err("the game is not paused".to_string()),
            asked => lua.map_or_else(|| Err("no script is loaded".to_string()), |lua| self.answer(lua, asked)),
        };
        let reply = reply.unwrap_or_else(|text| DebugReply::Error { text });
        self.host.send(DebugMessage::Reply { request, reply });
        go
    }

    /// Questions about the paused script.
    fn answer(&self, lua: &Lua, command: DebugCommand) -> Result<DebugReply, String> {
        match command {
            DebugCommand::Stack { thread } => {
                let frames = if thread == MAIN_THREAD {
                    // The frames of the pause are the first ones, and stay the same.
                    let thread = self.frames.borrow().first().map(|f| f.thread.clone());
                    thread.map(|t| self.stack(lua, &t))
                } else {
                    let tasks = crate::runtime::waiting_tasks(lua);
                    tasks.into_iter().find(|(id, _)| id + FIRST_TASK == thread).map(|(_, t)| self.stack_of(lua, &[t]))
                };
                let frames = frames.ok_or("this task is gone")?.map_err(|e| e.to_string())?;
                Ok(DebugReply::Stack { frames })
            }
            DebugCommand::Scopes { frame } => Ok(DebugReply::Scopes { scopes: self.scopes(lua, frame)? }),
            DebugCommand::Variables { reference, start, count } => {
                let node = self.node(reference)?;
                let children = self.children(lua, &node).map_err(|e| e.to_string())?;
                let total = children.len();
                let count = if count == 0 { PAGE } else { count.min(MAX_ENTRIES) };
                let variables = children.into_iter().skip(start).take(count).map(|c| self.variable(lua, c, node.frame)).collect();
                Ok(DebugReply::Variables { variables, total })
            }
            DebugCommand::Evaluate { frame, text, hover } => {
                let text = text.trim();
                if hover && !is_path(text) {
                    return Err("not a name".to_string());
                }
                let at = match frame {
                    Some(id) => Some(usize::try_from(id).ok().and_then(|id| id.checked_sub(1)).ok_or("unknown frame")?),
                    None => (!self.frames.borrow().is_empty()).then_some(0),
                };
                let values = self.evaluate(lua, text, at)?;
                Ok(DebugReply::Value { value: self.result(lua, values, at) })
            }
            DebugCommand::SetVariable { reference, name, value } => {
                let node = self.node(reference)?;
                let values = self.evaluate(lua, value.trim(), node.frame)?;
                let new = values.into_iter().next().unwrap_or(Value::Nil);
                self.assign(lua, &node, &name, new.clone())?;
                let child = Child { name: String::new(), value: new, slot: Slot::Fixed };
                Ok(DebugReply::Value { value: self.variable(lua, child, node.frame) })
            }
            _ => Err("unknown command".to_string()),
        }
    }

    // ------------------------------------------------------------ stacks

    /// `(index, frame)` of the game's own functions, innermost first.
    fn script_frames(&self, lua: &Lua, thread: &Thread, limit: usize) -> LuaResult<Vec<(i32, vm::Frame)>> {
        // A few calls of the debugger and of Rust functions lie on top.
        let all = vm::frames(lua, thread, MAX_FRAMES + limit)?;
        Ok(all.into_iter().filter(|f| f.source.starts_with('@')).take(limit).map(|f| (f.index, f)).collect())
    }

    /// `first` and the coroutines that wait for it to return, the main thread last.
    fn threads(&self, lua: &Lua, first: &Thread) -> Vec<Thread> {
        let mut out = vec![first.clone()];
        for t in vm::resumed(lua).unwrap_or_default().into_iter().rev().chain(vm::main_thread(lua)) {
            if !out.iter().any(|o| o.to_pointer() == t.to_pointer()) {
                out.push(t);
            }
        }
        out
    }

    fn stack(&self, lua: &Lua, first: &Thread) -> LuaResult<Vec<StackFrame>> {
        self.stack_of(lua, &self.threads(lua, first))
    }

    fn stack_of(&self, lua: &Lua, threads: &[Thread]) -> LuaResult<Vec<StackFrame>> {
        let main = vm::main_thread(lua)?.to_pointer();
        let mut out = Vec::new();
        let mut known = self.frames.borrow_mut();
        for thread in threads {
            let mut coroutine = if thread.to_pointer() == main { String::new() } else { crate::runtime::task_name(lua, thread) };
            for (index, frame) in self.script_frames(lua, thread, MAX_FRAMES)? {
                let file = frame.source[1..].to_string();
                let name = match (frame.name, frame.defined) {
                    (Some(name), _) => name,
                    (None, None) => "(file)".to_string(),
                    (None, Some(line)) => format!("function at line {line}"),
                };
                let old = known.iter().position(|f| f.index == index && f.thread.to_pointer() == thread.to_pointer());
                let at = old.unwrap_or_else(|| {
                    known.push(FrameRef { thread: thread.clone(), index });
                    known.len() - 1
                });
                let line = frame.line.unwrap_or(0);
                out.push(StackFrame { id: at as u64 + 1, name, file, line, coroutine: std::mem::take(&mut coroutine) });
            }
        }
        Ok(out)
    }

    fn thread_list(&self, lua: &Lua) -> Vec<DebugThread> {
        let mut out = vec![DebugThread { id: MAIN_THREAD, name: "Game".to_string(), place: String::new() }];
        for (id, thread) in crate::runtime::waiting_tasks(lua) {
            let top = self.script_frames(lua, &thread, 1).ok().and_then(|f| f.into_iter().next());
            let place = top.map(|(_, f)| format!("{}:{}", &f.source[1..], f.line.unwrap_or(0))).unwrap_or_default();
            out.push(DebugThread { id: FIRST_TASK + id, name: format!("task {id}"), place });
        }
        out
    }

    fn frame(&self, at: usize) -> Result<FrameRef, String> {
        self.frames.borrow().get(at).cloned().ok_or_else(|| "unknown frame (the game has run on)".to_string())
    }

    // ------------------------------------------------------------ expressions

    /// The globals of an expression: names are looked up in the frame it runs in.
    fn environment(self: &Rc<Self>, lua: &Lua) -> LuaResult<Table> {
        let meta = lua.create_table()?;
        let d = Rc::clone(self);
        meta.raw_set("__index", lua.create_function(move |lua, (_, key): (Table, Value)| d.look_up(lua, &key))?)?;
        let d = Rc::clone(self);
        meta.raw_set(
            "__newindex",
            lua.create_function(move |lua, (_, key, value): (Table, Value, Value)| {
                let scope = d.scope.borrow().clone();
                if let (Some(f), Value::String(name)) = (&scope, &key) {
                    let name = name.to_string_lossy();
                    if let Some(v) = vm::locals(lua, &f.thread, f.index)?.into_iter().rev().find(|v| v.name == name) {
                        return vm::set_local(lua, &f.thread, f.index, v.slot, value).map(drop);
                    }
                    if let Some(v) = vm::upvalues(lua, &f.thread, f.index)?.into_iter().find(|v| v.name == name) {
                        return vm::set_upvalue(lua, &f.thread, f.index, v.slot, value).map(drop);
                    }
                }
                lua.globals().set(key, value)
            })?,
        )?;
        let env = lua.create_table()?;
        env.set_metatable(Some(meta))?;
        Ok(env)
    }

    fn look_up(&self, lua: &Lua, key: &Value) -> LuaResult<Value> {
        // Taken after the expression has ended by a function it created: then only the globals are left.
        let scope = self.scope.borrow().clone();
        if let (Some(f), Value::String(name)) = (&scope, key) {
            let name = name.to_string_lossy();
            if let Some(v) = vm::locals(lua, &f.thread, f.index)?.into_iter().rev().find(|v| v.name == name) {
                return Ok(v.value);
            }
            if let Some(v) = vm::upvalues(lua, &f.thread, f.index)?.into_iter().find(|v| v.name == name) {
                return Ok(v.value);
            }
            if let Some(globals) = vm::globals(lua, &f.thread, f.index)? {
                return globals.get(key.clone());
            }
        }
        lua.globals().get(key.clone())
    }

    /// An expression, or else statements.
    fn compile(&self, lua: &Lua, text: &str) -> Result<Function, String> {
        let load = |code: String| {
            let env: Table = lua.named_registry_value(ENVIRONMENT)?;
            lua.load(code).set_name("=expression").set_environment(env).into_function()
        };
        load(format!("return {text}\n")).or_else(|e| load(format!("{text}\n")).map_err(|_| e)).map_err(|e| short_error(&e.to_string()))
    }

    fn run(&self, lua: &Lua, f: &Function, at: Option<&FrameRef>) -> Result<MultiValue, String> {
        let rest = at.map(|f| vm::varargs(lua, &f.thread, f.index).unwrap_or_default()).unwrap_or_default();
        let before = self.scope.replace(at.cloned());
        let load_time = crate::LOAD_TIME.with(|c| c.replace(Duration::ZERO));
        let deadline = self.deadline.replace(Some(Instant::now() + EVALUATE_LIMIT));
        let started = Instant::now();
        let result = self.quietly(|| f.call::<MultiValue>(MultiValue::from_vec(rest)));
        self.deadline.set(deadline);
        crate::LOAD_TIME.with(|c| c.set(load_time + started.elapsed()));
        self.scope.replace(before);
        result.map_err(|e| {
            let text = short_error(&e.to_string());
            if started.elapsed() >= EVALUATE_LIMIT && text.contains("without returning") {
                return format!("stopped: it ran for more than {} s", EVALUATE_LIMIT.as_secs());
            }
            match text.strip_prefix("unknown global '").and_then(|r| r.split_once('\'')) {
                Some((name, _)) if at.is_some() => {
                    format!("'{name}' is not known here: a function only sees the outer locals that it uses itself")
                }
                _ => text,
            }
        })
    }

    fn quietly<R>(&self, f: impl FnOnce() -> R) -> R {
        let before = self.quiet.replace(true);
        let result = f();
        self.quiet.set(before);
        result
    }

    fn evaluate(&self, lua: &Lua, text: &str, at: Option<usize>) -> Result<MultiValue, String> {
        let frame = at.map(|at| self.frame(at)).transpose()?;
        let f = self.compile(lua, text)?;
        self.run(lua, &f, frame.as_ref())
    }

    fn result(&self, lua: &Lua, values: MultiValue, at: Option<usize>) -> DebugVariable {
        let mut values: Vec<Value> = values.into_iter().collect();
        if values.len() > 1 {
            let texts: Vec<String> = values.iter().map(|v| self.preview(lua, v, true)).collect();
            return DebugVariable { value: texts.join(", "), kind: "values".to_string(), ..Default::default() };
        }
        match values.pop() {
            None => DebugVariable { kind: "nothing".to_string(), ..Default::default() },
            Some(value) => self.variable(lua, Child { name: String::new(), value, slot: Slot::Fixed }, at),
        }
    }

    // ------------------------------------------------------------ values

    fn node(&self, reference: u64) -> Result<Node, String> {
        let at = usize::try_from(reference).ok().and_then(|r| r.checked_sub(1));
        at.and_then(|at| self.nodes.borrow().get(at).cloned()).ok_or_else(|| "this value is gone (the game has run on)".to_string())
    }

    fn reference(&self, node: Node) -> u64 {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(node);
        nodes.len() as u64
    }

    fn scopes(&self, lua: &Lua, frame: u64) -> Result<Vec<DebugScope>, String> {
        let at = usize::try_from(frame).ok().and_then(|f| f.checked_sub(1)).ok_or("unknown frame")?;
        self.frame(at)?;
        let mut out = Vec::new();
        for (kind, name) in [(NodeKind::Locals, "locals"), (NodeKind::Upvalues, "upvalues"), (NodeKind::Globals, "globals")] {
            let node = Node { frame: Some(at), kind };
            let count = self.children(lua, &node).map_err(|e| e.to_string())?.len();
            out.push(DebugScope { kind: name.to_string(), reference: self.reference(node), count });
        }
        Ok(out)
    }

    fn children(&self, lua: &Lua, node: &Node) -> LuaResult<Vec<Child>> {
        let frame = node.frame.and_then(|at| self.frame(at).ok());
        let mut out: Vec<Child> = Vec::new();
        match (&node.kind, frame) {
            (NodeKind::Locals, Some(f)) => {
                for v in vm::locals(lua, &f.thread, f.index)? {
                    // An inner local hides an outer one of the same name, for the script and for expressions.
                    out.retain(|c| c.name != v.name);
                    out.push(Child { name: v.name, value: v.value, slot: Slot::Local(v.slot) });
                }
                if !vm::varargs(lua, &f.thread, f.index)?.is_empty() {
                    out.push(Child { name: "...".to_string(), value: Value::Nil, slot: Slot::Fixed });
                }
            }
            (NodeKind::Varargs, Some(f)) => {
                let values = vm::varargs(lua, &f.thread, f.index)?;
                out.extend(values.into_iter().enumerate().map(|(i, value)| Child {
                    name: format!("[{}]", i + 1),
                    value,
                    slot: Slot::Fixed,
                }));
            }
            (NodeKind::Upvalues, Some(f)) => {
                let list = vm::upvalues(lua, &f.thread, f.index)?;
                out.extend(list.into_iter().map(|v| Child { name: v.name, value: v.value, slot: Slot::Upvalue(v.slot) }));
            }
            (NodeKind::Globals, Some(f)) => {
                if let Some(globals) = vm::globals(lua, &f.thread, f.index)? {
                    out = entries(&globals)?;
                    out.retain(|c| c.name != "_G");
                    // The variables of the game first, then its functions.
                    out.sort_by_key(|c| c.value.is_function());
                }
            }
            (NodeKind::Value(Value::Table(t)), _) => {
                out = entries(t)?;
                let known = self.fields_of(lua, &Value::Table(t.clone()));
                for name in known {
                    if !out.iter().any(|c| c.name == *name)
                        && let Ok(value) = self.quietly(|| t.get::<Value>(name.as_str()))
                        && !matches!(value, Value::Nil | Value::Function(_))
                    {
                        out.push(Child { name: name.clone(), value, slot: Slot::Field(name.clone()) });
                    }
                }
                if let Some(meta) = t.metatable() {
                    out.push(Child { name: "(metatable)".to_string(), value: Value::Table(meta), slot: Slot::Fixed });
                }
            }
            (NodeKind::Value(value @ Value::UserData(u)), _) => {
                use mlua::ObjectLike;
                for name in self.fields_of(lua, value) {
                    // Many fields exist only on some objects (`body` things without a body): those are left out.
                    if let Ok(value) = self.quietly(|| u.get::<Value>(name.as_str()))
                        && !matches!(value, Value::Nil | Value::Function(_))
                    {
                        out.push(Child { name: name.clone(), value, slot: Slot::Field(name.clone()) });
                    }
                }
            }
            (NodeKind::Value(Value::Vector(v)), _) => {
                for (name, x) in [("x", v.x()), ("y", v.y()), ("z", v.z())] {
                    out.push(Child { name: name.to_string(), value: Value::Number(f64::from(x)), slot: Slot::Fixed });
                }
            }
            _ => {}
        }
        Ok(out)
    }

    /// Names of the fields that the API documents for a value of the engine.
    fn fields_of(&self, lua: &Lua, value: &Value) -> &'static [String] {
        let shapes = shapes();
        match value {
            Value::UserData(u) => {
                let class = class_of(u);
                let global = || shapes.globals.iter().find(|(name, _)| is_global(lua, name, value)).map(|(_, fields)| fields);
                shapes.classes.get(class.as_str()).or_else(global).map_or(&[], Vec::as_slice)
            }
            Value::Table(t) if t.metatable().is_some() => {
                shapes.globals.iter().find(|(name, _)| is_global(lua, name, value)).map_or(&[], |(_, fields)| fields.as_slice())
            }
            _ => &[],
        }
    }

    fn variable(&self, lua: &Lua, child: Child, frame: Option<usize>) -> DebugVariable {
        let Child { name, value, slot } = child;
        let writable = !matches!(slot, Slot::Fixed);
        if name == "..." && !writable {
            let reference = self.reference(Node { frame, kind: NodeKind::Varargs });
            return DebugVariable { name, kind: "arguments".to_string(), reference, ..Default::default() };
        }
        let (mut count, expandable) = match &value {
            Value::Table(t) => {
                let empty = t.is_empty() && t.metatable().is_none();
                (None, !empty)
            }
            Value::Vector(_) => (Some(3), true),
            Value::UserData(_) => (None, !self.fields_of(lua, &value).is_empty()),
            _ => (None, false),
        };
        if let Value::Table(t) = &value
            && t.metatable().is_none()
        {
            let n = t.raw_len();
            // Exact only for a plain list, and only that is worth paging.
            count = (n > PAGE && t.pairs::<Value, Value>().take(n + 1).count() == n).then_some(n);
        }
        let kind = match &value {
            Value::UserData(u) => class_of(u),
            Value::Vector(_) => "vector".to_string(),
            Value::Integer(_) => "number".to_string(),
            v => v.type_name().to_string(),
        };
        let text = self.preview(lua, &value, true);
        let reference = if expandable { self.reference(Node { frame, kind: NodeKind::Value(value) }) } else { 0 };
        DebugVariable { name, value: text, kind, reference, count, writable }
    }

    /// One line of text; `deep`: a table shows its first entries.
    fn preview(&self, lua: &Lua, value: &Value, deep: bool) -> String {
        let text = match value {
            Value::String(s) => format!("{:?}", shorten(&s.to_string_lossy(), MAX_TEXT)),
            Value::Table(t) if !deep => (if t.is_empty() { "{}" } else { "{...}" }).to_string(),
            Value::Table(t) => {
                let shapes = shapes();
                if t.metatable().is_some()
                    && let Some((name, _)) = shapes.globals.iter().find(|(name, _)| is_global(lua, name, value))
                {
                    return name.clone();
                }
                let n = t.raw_len();
                let mut parts = Vec::new();
                let mut length = 0;
                for (k, v) in t.pairs::<Value, Value>().filter_map(Result::ok) {
                    if length > MAX_TEXT / 2 || parts.len() >= 12 {
                        parts.push("...".to_string());
                        break;
                    }
                    let shown = self.preview(lua, &v, false);
                    let listed = matches!(index_of(&k), Some(i) if i >= 1 && i <= n as i64);
                    let part = if listed { shown } else { format!("{} = {shown}", key_name(&k)) };
                    length += part.len() + 2;
                    parts.push(part);
                }
                if parts.is_empty() { "{}".to_string() } else { format!("{{ {} }}", parts.join(", ")) }
            }
            Value::Function(f) => {
                let info = f.info();
                let name = info.name.as_deref().unwrap_or("function");
                match (info.source.as_deref().and_then(|s| s.strip_prefix('@')), info.line_defined) {
                    (Some(file), Some(line)) => format!("{name}() {file}:{line}"),
                    _ => format!("{name}()"),
                }
            }
            Value::Thread(t) => {
                let status = format!("{:?}", t.status()).to_lowercase();
                format!("coroutine ({status})")
            }
            other => self.quietly(|| plain(other)),
        };
        shorten(&text, MAX_TEXT)
    }

    fn assign(&self, lua: &Lua, node: &Node, name: &str, value: Value) -> Result<(), String> {
        use mlua::ObjectLike;
        let children = self.children(lua, node).map_err(|e| e.to_string())?;
        let child = children.into_iter().find(|c| c.name == name).ok_or_else(|| format!("there is no '{name}' here"))?;
        let frame = node.frame.and_then(|at| self.frame(at).ok());
        let done = self.quietly(|| match (child.slot, &node.kind, frame) {
            (Slot::Local(slot), _, Some(f)) => vm::set_local(lua, &f.thread, f.index, slot, value),
            (Slot::Upvalue(slot), _, Some(f)) => vm::set_upvalue(lua, &f.thread, f.index, slot, value),
            (Slot::Key(key), NodeKind::Globals, Some(f)) => match vm::globals(lua, &f.thread, f.index)? {
                Some(globals) => globals.set(key, value).map(|()| true),
                None => Ok(false),
            },
            (Slot::Key(key), NodeKind::Value(Value::Table(t)), _) => t.set(key, value).map(|()| true),
            (Slot::Field(field), NodeKind::Value(Value::Table(t)), _) => t.set(field, value).map(|()| true),
            (Slot::Field(field), NodeKind::Value(Value::UserData(u)), _) => u.set(field, value).map(|()| true),
            _ => Ok(false),
        });
        match done {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("'{name}' cannot be changed here")),
            Err(e) => Err(short_error(&e.to_string())),
        }
    }
}

/// Field names by class and by global (`time`, `camera`, ...), from the API declarations.
struct Shapes {
    classes: HashMap<String, Vec<String>>,
    globals: Vec<(String, Vec<String>)>,
}

fn shapes() -> &'static Shapes {
    static SHAPES: OnceLock<Shapes> = OnceLock::new();
    SHAPES.get_or_init(|| {
        let api = spark_api::api();
        let classes: HashMap<String, Vec<String>> =
            api.classes.iter().map(|c| (c.name.clone(), c.fields.iter().map(|f| f.name.clone()).collect())).collect();
        let mut globals: Vec<(String, Vec<String>)> = Vec::new();
        for n in &api.namespaces {
            let fields = n.members.iter().filter_map(|m| match m {
                spark_api::Member::Field(f) => Some(f.name.clone()),
                spark_api::Member::Function(_) => None,
            });
            globals.push((n.name.clone(), fields.collect()));
        }
        for v in &api.values {
            if let Some(fields) = classes.get(v.ty.trim()) {
                globals.push((v.name.clone(), fields.clone()));
            }
        }
        globals.retain(|(_, fields)| !fields.is_empty());
        Shapes { classes, globals }
    })
}

fn is_global(lua: &Lua, name: &str, value: &Value) -> bool {
    lua.globals().get::<Value>(name).is_ok_and(|v| v.to_pointer() == value.to_pointer())
}

/// The name the API uses for the type of a userdata. The Rust types are called `LuaColor`, `Obj`, ...
fn class_of(u: &AnyUserData) -> String {
    let name = u.type_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    match name.as_str() {
        "Obj" => "Object".to_string(),
        "Cam" => "Camera".to_string(),
        "LuaSkeleton" => "Skeleton2d".to_string(),
        "LuaSequence" => "SequencePlayer".to_string(),
        "LuaEmitter" => "SoundEmitter".to_string(),
        other => other.strip_prefix("Lua").unwrap_or(other).to_string(),
    }
}

/// What a table holds: its list, then the named entries by name, then everything else.
fn entries(t: &Table) -> LuaResult<Vec<Child>> {
    let n = t.raw_len() as i64;
    let mut all = Vec::new();
    for pair in t.pairs::<Value, Value>().take(MAX_ENTRIES) {
        let (key, value) = pair?;
        let rank = match index_of(&key) {
            Some(i) if i >= 1 && i <= n => (0, i),
            Some(i) => (2, i),
            None if key.is_string() => (1, 0),
            None => (3, 0),
        };
        all.push((rank, Child { name: key_name(&key), value, slot: Slot::Key(key) }));
    }
    all.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    Ok(all.into_iter().map(|(_, c)| c).collect())
}

fn index_of(key: &Value) -> Option<i64> {
    match key {
        Value::Integer(i) => Some(*i),
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => Some(*n as i64),
        _ => None,
    }
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn key_name(key: &Value) -> String {
    match key {
        Value::String(s) => {
            let s = s.to_string_lossy();
            if is_name(&s) { s } else { format!("[{:?}]", shorten(&s, 60)) }
        }
        other => format!("[{}]", plain(other)),
    }
}

/// Something that only reads: `name`, `a.b`, `list[3]`, `map["x"]`, `map[key]`.
fn is_path(text: &str) -> bool {
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(text.len());
    if !is_name(&text[..end]) {
        return false;
    }
    let mut rest = &text[end..];
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(r.len());
            if !is_name(&r[..end]) {
                return false;
            }
            rest = &r[end..];
        } else if let Some((inner, r)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let quoted =
                inner.len() >= 2 && inner.starts_with('"') && inner.ends_with('"') && !inner[1..inner.len() - 1].contains(['"', '\\']);
            if !(quoted || is_name(inner) || inner.parse::<f64>().is_ok()) {
                return false;
            }
            rest = r;
        } else {
            return false;
        }
    }
    true
}

fn plain(value: &Value) -> String {
    match value {
        Value::Nil => "nil".to_string(),
        v => v.to_string().unwrap_or_else(|_| v.type_name().to_string()),
    }
}

/// Text of an error value.
fn text_of(value: &Value) -> String {
    match value {
        Value::Error(e) => e.to_string(),
        v => plain(v),
    }
}

/// Without the name of the chunk that only the debugger knows.
fn short_error(text: &str) -> String {
    let text = crate::clean_error(text);
    // The traceback names the frames of the debugger itself.
    let text = text.split("\nstack traceback:").next().unwrap_or_default();
    let text = text.strip_prefix("runtime error: ").or_else(|| text.strip_prefix("syntax error: ")).unwrap_or(text);
    text.strip_prefix("expression:")
        .and_then(|r| r.split_once(": ").filter(|(line, _)| line.parse::<u32>().is_ok()))
        .map_or(text, |(_, rest)| rest)
        .to_string()
}

fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

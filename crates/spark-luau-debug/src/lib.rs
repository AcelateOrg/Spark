//! The debugging side of the Luau VM: breakpoints, single steps, errors, and what is on the stack of a paused script.
//!
//! mlua has no safe interface for these, so they live here on top of its raw bindings, in one small crate: `spark-script`
//! stays `#![forbid(unsafe_code)]`. This crate knows nothing about files, protocols or editors. It reports an [`Event`] to
//! one Rust handler and answers questions about stack frames.
//!
//! How the pieces of the VM are used:
//!
//! - `lua_breakpoint` patches one instruction of a function; the VM then calls `debugbreak` in front of it.
//! - `lua_singlestep` makes the interpreter run a variant that calls `debugstep` in front of every instruction, but only
//!   from the next entry into the interpreter. A script paused in the middle of a frame has to step from exactly there.
//!   So an [attached](attach) VM always runs this variant, with `debugstep` empty (one null check per instruction and no
//!   native code), and a step only fills the callback in.
//! - The handler runs *inside* the callback, on the stack of the paused thread, and may take as long as it likes: it is
//!   free to block until a person presses "continue". Yielding out of the script with `lua_break` is no option here, most
//!   scripts of a game are called from Rust in the middle of a frame and cannot yield.
//!
//! # Soundness
//!
//! The raw callbacks find their state through the registry of the VM they were called for. The state is owned by a
//! userdata in the same registry that nothing removes, so it lives as long as the VM can call them. The handler is an
//! ordinary mlua callback run by `lua_pcall`: mlua stops Rust panics and turns errors into Lua errors, `lua_pcall` stops
//! those, and nothing unwinds into the interpreter. Functions that take a [`Thread`] check that it belongs to the same VM.
#![deny(unsafe_op_in_unsafe_fn)]

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Result, Table, Thread, Value, ffi};

/// Why the handler was called. The paused thread is `lua.current_thread()`.
#[derive(Debug)]
pub enum Event {
    /// An instruction with a breakpoint is about to run. `step`: the current step ends here as well.
    Break { step: bool },
    /// The [`Rule`] of the current step is met: this instruction is the first of the next line.
    Step,
    /// A protected call is about to handle this error; the stack still is as it was when the error was raised. Only from
    /// coroutines, and only while [`watch_errors`] is on.
    Error(Value),
}

/// What a step runs to. "Here" is the instruction the script is paused at when the step is armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepMode {
    /// The next line that runs anywhere, also inside of a called function or in another coroutine.
    Into,
    /// The next line of this function or, when it returns, of the one that called it.
    Over,
    /// Back in the caller.
    Out,
    /// The very next line of a script, whatever runs it.
    Next,
}

#[derive(Clone, Copy)]
struct Rule {
    mode: StepMode,
    thread: *mut ffi::lua_State,
    /// Frames below and including the one that is stepped.
    depth: c_int,
    line: c_int,
}

#[derive(Default)]
struct Vm {
    attached: Cell<bool>,
    errors: Cell<bool>,
    rule: Cell<Option<Rule>>,
    /// Coroutines that run now, outermost first. Each is kept alive by whoever resumed it until `postresume` takes it out.
    resumed: RefCell<Vec<*mut ffi::lua_State>>,
}

// Addresses of these statics are the registry keys. Their types have a size, so that the addresses differ.
static HANDLER: u8 = 1;
static STATE: u8 = 2;
static OWNER: u8 = 3;

fn key(of: &'static u8) -> *const c_void {
    ptr::from_ref(of).cast()
}

const BREAK: c_int = 0;
const STEP: c_int = 1;
const ERROR: c_int = 2;
const BREAK_AND_STEP: c_int = 3;

/// Makes `handler` the debugger of this VM. Nothing is reported, and nothing costs time, before [`attach`].
pub fn install(lua: &Lua, handler: impl Fn(&Lua, Event) -> Result<()> + 'static) -> Result<()> {
    let run = lua.create_function(move |lua, (kind, value): (c_int, Value)| {
        let event = match kind {
            BREAK => Event::Break { step: false },
            BREAK_AND_STEP => Event::Break { step: true },
            STEP => Event::Step,
            _ => Event::Error(value),
        };
        handler(lua, event)
    })?;
    let vm = Rc::new(Vm::default());
    let state = Rc::as_ptr(&vm).cast_mut().cast::<c_void>();
    let owner = lua.create_any_userdata(vm)?;
    // SAFETY: the closure only moves its two arguments and a light userdata into the registry. `lua_rawsetptagged` pops
    // the value on top, so the order below leaves an empty stack. The pointer stays valid: the owner is in the registry
    // too and no code removes it, a second `install` replaces both together.
    unsafe {
        lua.exec_raw::<()>((run, owner), |l| {
            ffi::lua_checkstack(l, 2);
            ffi::lua_pushlightuserdata(l, state);
            ffi::lua_rawsetptagged(l, ffi::LUA_REGISTRYINDEX, key(&STATE), 0);
            ffi::lua_rawsetptagged(l, ffi::LUA_REGISTRYINDEX, key(&OWNER), 0);
            ffi::lua_rawsetptagged(l, ffi::LUA_REGISTRYINDEX, key(&HANDLER), 0);
        })
    }
}

/// The state of the VM `l` belongs to.
///
/// # Safety
/// `l` is a live thread and the caller runs inside a Lua callback or a protected call. The reference must not outlive it.
unsafe fn vm_of<'a>(l: *mut ffi::lua_State) -> Option<&'a Vm> {
    // SAFETY: one free slot is made sure of first; the value is popped again. See `install` for the pointer.
    unsafe {
        ffi::lua_rawcheckstack(l, 1);
        ffi::lua_rawgetptagged(l, ffi::LUA_REGISTRYINDEX, key(&STATE), 0);
        let vm = ffi::lua_tolightuserdata(l, -1).cast::<Vm>();
        ffi::lua_pop(l, 1);
        vm.as_ref()
    }
}

/// Runs `f` with the state of this VM, protected; `None` when nothing is installed.
fn with_vm<R: Copy>(lua: &Lua, f: impl FnOnce(*mut ffi::lua_State, &Vm) -> R) -> Result<Option<R>> {
    let mut out = None;
    // SAFETY: `exec_raw` calls the closure in a protected call with a live state; the reference ends with the closure.
    unsafe {
        lua.exec_raw::<()>((), |l| {
            if let Some(vm) = vm_of(l) {
                out = Some(f(l, vm));
            }
        })?;
    }
    Ok(out)
}

/// Starts or stops debugging this VM. Call it between frames: a function that runs at this moment goes on in the mode it
/// was entered in. Attached, scripts run in the interpreter only.
pub fn attach(lua: &Lua, on: bool) -> Result<()> {
    with_vm(lua, |l, vm| {
        vm.attached.set(on);
        if !on {
            vm.rule.set(None);
        }
        // SAFETY: `l` is live; the callback table belongs to its VM and is only written from the VM's own thread. Every
        // function has the signature the field asks for.
        unsafe {
            let cb = ffi::lua_callbacks(l);
            // Coroutines take the mode over when they are resumed, see `on_resume`. That callback stays after the first
            // attach, or they would keep the slow mode.
            (*cb).preresume = Some(on_resume);
            (*cb).postresume = Some(on_suspend);
            (*cb).debugbreak = on.then_some(on_break as _);
            (*cb).debugprotectederror = on.then_some(on_error as _);
            (*cb).debugstep = None;
            ffi::lua_singlestep(ffi::lua_mainthread(l), c_int::from(on));
            ffi::lua_singlestep(l, c_int::from(on));
        }
    })
    .map(drop)
}

/// Whether [`Event::Error`] is reported.
pub fn watch_errors(lua: &Lua, on: bool) -> Result<()> {
    with_vm(lua, |_, vm| vm.errors.set(on)).map(drop)
}

/// Arms a step that starts at the frame `frame` of `thread` (see [`Frame::index`]). It lasts until [`disarm`]: disarm it as
/// soon as the script is paused.
pub fn arm(lua: &Lua, thread: &Thread, frame: i32, line: u32, mode: StepMode) -> Result<()> {
    let thread = thread.state();
    with_vm(lua, |l, vm| {
        vm.rule.set(Some(Rule { mode, thread, depth: frame, line: c_int::try_from(line).unwrap_or(0) }));
        // SAFETY: as in `attach`.
        unsafe { (*ffi::lua_callbacks(l)).debugstep = Some(on_step) };
    })
    .map(drop)
}

pub fn disarm(lua: &Lua) -> Result<()> {
    with_vm(lua, |l, vm| {
        vm.rule.set(None);
        // SAFETY: as in `attach`.
        unsafe { (*ffi::lua_callbacks(l)).debugstep = None };
    })
    .map(drop)
}

/// Whether a step is under way.
pub fn armed(lua: &Lua) -> bool {
    with_vm(lua, |_, vm| vm.rule.get().is_some()).ok().flatten().unwrap_or(false)
}

/// The host's outermost call into the VM has returned. A step that started in it has nowhere to return to: "out" is over
/// and the script runs on, the others stop at the next line a script runs.
pub fn left(lua: &Lua) -> Result<()> {
    with_vm(lua, |l, vm| {
        let Some(rule) = vm.rule.get() else { return };
        // SAFETY: `l` is live, see `with_vm`.
        if rule.mode != StepMode::Next && rule.thread == unsafe { ffi::lua_mainthread(l) } {
            finish(l, vm, rule, false);
        }
    })
    .map(drop)
}

/// The function a step belongs to is gone.
fn finish(l: *mut ffi::lua_State, vm: &Vm, rule: Rule, has_caller: bool) {
    let next = rule.mode != StepMode::Out || has_caller;
    vm.rule.set(next.then_some(Rule { mode: StepMode::Next, ..rule }));
    // SAFETY: `l` is live (callers pass the state they were called with); see `attach` for the table.
    unsafe { (*ffi::lua_callbacks(l)).debugstep = next.then_some(on_step as _) };
}

/// Sets or removes the breakpoint of `line` in a loaded chunk (its main function, the functions inside are covered).
/// Returns the line that was found: `line` or the next one with code. `None` = there is none.
pub fn set_breakpoint(lua: &Lua, chunk: &Function, line: u32, on: bool) -> Result<Option<u32>> {
    let Ok(line) = c_int::try_from(line) else { return Ok(None) };
    let mut found = -1;
    // SAFETY: argument 1 is a function (mlua checked the VM when it pushed it); `lua_breakpoint` wants a Lua function, a
    // C function is left alone.
    unsafe {
        lua.exec_raw::<()>(chunk, |l| {
            if ffi::lua_isLfunction(l, 1) != 0 {
                found = ffi::lua_breakpoint(l, 1, line, c_int::from(on));
            }
            ffi::lua_settop(l, 0);
        })?;
    }
    Ok(u32::try_from(found).ok())
}

/// One function call on the stack of a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Position from the bottom of the stack (1 = the first call). Unlike a level from the top it stays the same while the
    /// debugger itself calls functions.
    pub index: i32,
    /// Chunk name as given to the compiler (`@main.luau`), `=[C]` for a function written in Rust or C.
    pub source: String,
    /// The line that runs (or that called the next frame).
    pub line: Option<u32>,
    pub name: Option<String>,
    /// The line the function starts at; `None` for the main function of a chunk and for Rust functions.
    pub defined: Option<u32>,
}

/// Runs `f(state, thread state, level of frame `index`)` with an empty stack; what `f` leaves on it is returned.
fn on_frame(lua: &Lua, thread: &Thread, index: i32, f: impl FnOnce(*mut ffi::lua_State, *mut ffi::lua_State, c_int)) -> Result<MultiValue> {
    // SAFETY: mlua pushes the thread and refuses one of another VM, so `t` is a live thread of this VM; `thread` keeps it
    // alive during the call. `f` gets a level that exists or is not called.
    unsafe {
        lua.exec_raw::<MultiValue>(thread, |l| {
            let t = ffi::lua_tothread(l, 1);
            ffi::lua_settop(l, 0);
            if t.is_null() {
                return;
            }
            // Counted here: with `t == l` this call is on the stack too.
            let level = ffi::lua_stackdepth(t) - index;
            if index >= 1 && level >= 0 {
                f(l, t, level);
            }
        })
    }
}

fn text(p: *const c_char) -> Option<String> {
    // SAFETY: callers pass strings of `lua_getinfo` & co.: null or NUL-terminated and owned by the function on the stack.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

/// The calls on the stack of `thread`, innermost first, at most `limit` (endless recursion fills the stack with thousands).
pub fn frames(lua: &Lua, thread: &Thread, limit: usize) -> Result<Vec<Frame>> {
    let mut out = Vec::new();
    // SAFETY: `t` is live, see `on_frame`. `lua_getinfo` fills the fields it is asked for (`s`, `l`, `n`) when it returns
    // non-zero; all-zero is a valid `lua_Debug` (null pointers and numbers).
    unsafe {
        lua.exec_raw::<()>(thread, |l| {
            let t = ffi::lua_tothread(l, 1);
            ffi::lua_settop(l, 0);
            if t.is_null() {
                return;
            }
            let depth = ffi::lua_stackdepth(t);
            for level in 0..depth.min(c_int::try_from(limit).unwrap_or(c_int::MAX)) {
                let mut ar = std::mem::zeroed::<ffi::lua_Debug>();
                if ffi::lua_getinfo(t, level, c"sln".as_ptr(), &mut ar) == 0 {
                    break;
                }
                let source = text(ar.source).unwrap_or_default();
                out.push(Frame {
                    index: depth - level,
                    source,
                    line: u32::try_from(ar.currentline).ok().filter(|l| *l > 0),
                    name: text(ar.name),
                    defined: u32::try_from(ar.linedefined).ok().filter(|l| *l > 0),
                });
            }
        })?;
    }
    Ok(out)
}

/// A named slot of a frame.
#[derive(Clone, Debug)]
pub struct Variable {
    /// Number to give back to [`set_local`] / [`set_upvalue`].
    pub slot: i32,
    pub name: String,
    pub value: Value,
}

fn named(names: Vec<(c_int, String)>, values: MultiValue) -> Vec<Variable> {
    names.into_iter().zip(values).map(|((slot, name), value)| Variable { slot, name, value }).collect()
}

/// Most variables of one frame (Luau itself allows 200 locals and 200 upvalues).
const MAX_VARIABLES: c_int = 256;

/// Parameters and locals that are in scope, in the order of declaration (a later one shadows an earlier one of the same
/// name). Empty for Rust functions and chunks compiled without full debug information.
pub fn locals(lua: &Lua, thread: &Thread, frame: i32) -> Result<Vec<Variable>> {
    let mut names = Vec::new();
    // SAFETY: the level exists (`on_frame`). `lua_getlocal` pushes one value on `t` for which there is a slot, or returns
    // null and pushes nothing; the value moves to `l`, which has room for all of them.
    let values = on_frame(lua, thread, frame, |l, t, level| unsafe {
        ffi::lua_rawcheckstack(l, MAX_VARIABLES + 1);
        ffi::lua_rawcheckstack(t, 1);
        for n in 1..=MAX_VARIABLES {
            let name = ffi::lua_getlocal(t, level, n);
            let Some(name) = text(name) else { break };
            if t != l {
                ffi::lua_xmove(t, l, 1);
            }
            names.push((n, name));
        }
    })?;
    Ok(named(names, values))
}

/// The arguments behind the named parameters (`...`).
pub fn varargs(lua: &Lua, thread: &Thread, frame: i32) -> Result<Vec<Value>> {
    // SAFETY: as in `locals`; `lua_getargument` pushes one value when it returns non-zero.
    let values = on_frame(lua, thread, frame, |l, t, level| unsafe {
        let mut ar = std::mem::zeroed::<ffi::lua_Debug>();
        if ffi::lua_getinfo(t, level, c"a".as_ptr(), &mut ar) == 0 || ar.isvararg == 0 {
            return;
        }
        ffi::lua_rawcheckstack(l, MAX_VARIABLES + 1);
        ffi::lua_rawcheckstack(t, 1);
        for n in 1..=MAX_VARIABLES {
            if ffi::lua_getargument(t, level, c_int::from(ar.nparams) + n) == 0 {
                break;
            }
            if t != l {
                ffi::lua_xmove(t, l, 1);
            }
        }
    })?;
    Ok(values.into_iter().collect())
}

/// Puts the function of a frame on top of `l`.
///
/// # Safety
/// As for the closure of [`on_frame`].
unsafe fn push_function(l: *mut ffi::lua_State, t: *mut ffi::lua_State, level: c_int) -> bool {
    // SAFETY: `f` pushes the function when the call succeeds; both stacks have a free slot.
    unsafe {
        let mut ar = std::mem::zeroed::<ffi::lua_Debug>();
        ffi::lua_rawcheckstack(l, 2);
        ffi::lua_rawcheckstack(t, 1);
        if ffi::lua_getinfo(t, level, c"f".as_ptr(), &mut ar) == 0 {
            return false;
        }
        if t != l {
            ffi::lua_xmove(t, l, 1);
        }
        true
    }
}

/// Variables of outer functions that the function of this frame uses.
pub fn upvalues(lua: &Lua, thread: &Thread, frame: i32) -> Result<Vec<Variable>> {
    let mut names = Vec::new();
    // SAFETY: slot 1 holds the function; `lua_getupvalue` pushes one value or returns null.
    let values = on_frame(lua, thread, frame, |l, t, level| unsafe {
        if !push_function(l, t, level) {
            return;
        }
        ffi::lua_rawcheckstack(l, MAX_VARIABLES + 1);
        if ffi::lua_isLfunction(l, 1) != 0 {
            for n in 1..=MAX_VARIABLES {
                let Some(name) = text(ffi::lua_getupvalue(l, 1, n)) else { break };
                names.push((n, name));
            }
        }
        ffi::lua_remove(l, 1);
    })?;
    Ok(named(names, values))
}

/// The globals the function of this frame sees.
pub fn globals(lua: &Lua, thread: &Thread, frame: i32) -> Result<Option<Table>> {
    // SAFETY: slot 1 holds the function; `lua_getfenv` pushes a table (or nil).
    let values = on_frame(lua, thread, frame, |l, t, level| unsafe {
        if push_function(l, t, level) {
            ffi::lua_getfenv(l, 1);
            ffi::lua_remove(l, 1);
        }
    })?;
    Ok(values.into_iter().next().and_then(|v| v.as_table().cloned()))
}

/// Changes a local. `false` = it is not there (any more).
pub fn set_local(lua: &Lua, thread: &Thread, frame: i32, slot: i32, value: Value) -> Result<bool> {
    set(lua, thread, frame, value, |l, t, level| {
        // SAFETY: `t` has the level and the new value on top, which `lua_setlocal` pops in every case where it does not
        // return early; the caller of `set` clears both stacks to where they were.
        unsafe {
            ffi::lua_rawcheckstack(t, 1);
            if t != l {
                ffi::lua_xmove(l, t, 1);
            }
            let top = ffi::lua_gettop(t);
            let done = !ffi::lua_setlocal(t, level, slot).is_null();
            if ffi::lua_gettop(t) == top {
                ffi::lua_pop(t, 1);
            }
            done
        }
    })
}

/// Changes an upvalue, for every function that shares it.
pub fn set_upvalue(lua: &Lua, thread: &Thread, frame: i32, slot: i32, value: Value) -> Result<bool> {
    set(lua, thread, frame, value, |l, t, level| {
        // SAFETY: the function goes below the value; `lua_setupvalue` wants the value on top and the function at index 1.
        unsafe {
            if !push_function(l, t, level) {
                return false;
            }
            ffi::lua_insert(l, 1);
            ffi::lua_isLfunction(l, 1) != 0 && !ffi::lua_setupvalue(l, 1, slot).is_null()
        }
    })
}

fn set(
    lua: &Lua,
    thread: &Thread,
    frame: i32,
    value: Value,
    f: impl FnOnce(*mut ffi::lua_State, *mut ffi::lua_State, c_int) -> bool,
) -> Result<bool> {
    let mut done = false;
    // SAFETY: as in `on_frame`; here the value stays on `l` for `f`.
    unsafe {
        lua.exec_raw::<()>((thread, value), |l| {
            let t = ffi::lua_tothread(l, 1);
            ffi::lua_remove(l, 1);
            if !t.is_null() {
                let level = ffi::lua_stackdepth(t) - frame;
                if frame >= 1 && level >= 0 {
                    done = f(l, t, level);
                }
            }
            ffi::lua_settop(l, 0);
        })?;
    }
    Ok(done)
}

/// Coroutines that are being resumed now, outermost first. The last is the running one; the main thread is not listed.
/// Known since [`attach`].
pub fn resumed(lua: &Lua) -> Result<Vec<Thread>> {
    // SAFETY: a thread in the list is between `lua_resume` and its return, so it is alive (its resumer holds it) and
    // pushing itself on its own stack is allowed.
    let values = unsafe {
        lua.exec_raw::<MultiValue>((), |l| {
            let Some(vm) = vm_of(l) else { return };
            let list = vm.resumed.borrow();
            ffi::lua_rawcheckstack(l, c_int::try_from(list.len()).unwrap_or(0) + 1);
            for &t in list.iter() {
                ffi::lua_rawcheckstack(t, 1);
                ffi::lua_pushthread(t);
                if t != l {
                    ffi::lua_xmove(t, l, 1);
                }
            }
        })?
    };
    Ok(values.into_iter().filter_map(|v| v.as_thread().cloned()).collect())
}

/// The thread everything outside of coroutines runs on.
pub fn main_thread(lua: &Lua) -> Result<Thread> {
    // SAFETY: the main thread lives as long as the VM; it pushes itself and the value moves over.
    unsafe {
        lua.exec_raw::<Thread>((), |l| {
            let main = ffi::lua_mainthread(l);
            ffi::lua_rawcheckstack(main, 1);
            ffi::lua_pushthread(main);
            if main != l {
                ffi::lua_xmove(main, l, 1);
            }
        })
    }
}

// ---------------------------------------------------------------- callbacks of the VM

/// Calls the handler on the paused thread. Whatever it does ends here: an error or a panic in it is dropped by the
/// protected call (the handler reports its own), and the stack is left as it was.
///
/// # Safety
/// Only from a debug callback of `l`.
unsafe fn report(l: *mut ffi::lua_State, kind: c_int, with_error: bool) {
    // SAFETY: the stack grows by what is pushed; `lua_settop` restores it. The interpreter keeps its registers below
    // `base`, which `luau_callhook` moved for us, or (for errors) treats everything above the error value as free.
    unsafe {
        if ffi::lua_checkstack(l, 4) == 0 {
            return;
        }
        let top = ffi::lua_gettop(l);
        ffi::lua_rawgetptagged(l, ffi::LUA_REGISTRYINDEX, key(&HANDLER), 0);
        if ffi::lua_isfunction(l, -1) != 0 {
            ffi::lua_pushnumber(l, f64::from(kind));
            if with_error {
                ffi::lua_pushvalue(l, top);
            }
            ffi::lua_pcall(l, 1 + c_int::from(with_error), 0, 0);
        }
        ffi::lua_settop(l, top);
    }
}

unsafe extern "C-unwind" fn on_break(l: *mut ffi::lua_State, ar: *mut ffi::lua_Debug) {
    // SAFETY: called by the VM for the running thread, with `currentline` filled in. The VM does not call `debugstep` for
    // an instruction with a breakpoint, so the step is looked at here.
    unsafe { report(l, if step_ends(l, ar) { BREAK_AND_STEP } else { BREAK }, false) };
}

unsafe extern "C-unwind" fn on_step(l: *mut ffi::lua_State, ar: *mut ffi::lua_Debug) {
    // SAFETY: as in `on_break`.
    unsafe {
        if step_ends(l, ar) {
            report(l, STEP, false);
        }
    }
}

/// Whether the instruction `l` is at ends the current step.
///
/// # Safety
/// Only from a debug callback of `l`, with its argument.
unsafe fn step_ends(l: *mut ffi::lua_State, ar: *mut ffi::lua_Debug) -> bool {
    // SAFETY: `l` is live and `ar` is filled in, see above.
    unsafe {
        let Some(rule) = vm_of(l).and_then(|vm| vm.rule.get()) else { return false };
        let here = l == rule.thread;
        let line = (*ar).currentline;
        // Runs for every instruction: the cheap tests decide nearly all of them.
        let same_line = || line == rule.line && ffi::lua_stackdepth(l) == rule.depth;
        let skip = match rule.mode {
            StepMode::Next => false,
            StepMode::Into => here && same_line(),
            StepMode::Over => !here || ffi::lua_stackdepth(l) > rule.depth || same_line(),
            StepMode::Out => !here || ffi::lua_stackdepth(l) >= rule.depth,
        };
        !skip && is_script(l, 0)
    }
}

unsafe extern "C-unwind" fn on_error(l: *mut ffi::lua_State) {
    // SAFETY: called by the VM with the error value on top of the stack of the thread that raised it.
    unsafe {
        if ffi::lua_gettop(l) > 0 && vm_of(l).is_some_and(|vm| vm.errors.get()) {
            report(l, ERROR, true);
        }
    }
}

/// Whether the function at `level` is code of the game: its chunk is a file (`@name`), not a part of the engine (`=name`).
///
/// # Safety
/// `l` is a live thread.
unsafe fn is_script(l: *mut ffi::lua_State, level: c_int) -> bool {
    // SAFETY: `source` is set when the call succeeds and is a NUL-terminated string.
    unsafe {
        let mut ar = std::mem::zeroed::<ffi::lua_Debug>();
        ffi::lua_getinfo(l, level, c"s".as_ptr(), &mut ar) != 0 && !ar.source.is_null() && *ar.source.cast::<u8>() == b'@'
    }
}

unsafe extern "C-unwind" fn on_resume(l: *mut ffi::lua_State) {
    // SAFETY: called by the VM right before `l` runs.
    unsafe {
        let Some(vm) = vm_of(l) else { return };
        ffi::lua_singlestep(l, c_int::from(vm.attached.get()));
        // Never borrowed while the VM runs code, but a panic must not start here.
        if let Ok(mut list) = vm.resumed.try_borrow_mut() {
            list.push(l);
        }
        if vm.rule.get().is_some_and(|r| r.thread == l) {
            (*ffi::lua_callbacks(l)).debugstep = Some(on_step);
        }
    }
}

unsafe extern "C-unwind" fn on_suspend(l: *mut ffi::lua_State) {
    // SAFETY: called by the VM right after `l` stopped running, on every path out of `lua_resume`.
    unsafe {
        let Some(vm) = vm_of(l) else { return };
        let mut parent = ptr::null_mut();
        if let Ok(mut list) = vm.resumed.try_borrow_mut() {
            if let Some(at) = list.iter().rposition(|t| *t == l) {
                list.truncate(at);
            }
            parent = list.last().copied().unwrap_or_else(|| ffi::lua_mainthread(l));
        }
        let Some(rule) = vm.rule.get().filter(|r| r.thread == l && matches!(r.mode, StepMode::Over | StepMode::Out)) else { return };
        if matches!(ffi::lua_status(l), ffi::LUA_YIELD | ffi::LUA_BREAK) {
            // The step goes on when the coroutine does; everything else runs at the usual speed meanwhile.
            (*ffi::lua_callbacks(l)).debugstep = None;
            return;
        }
        let has_caller = !parent.is_null() && (0..ffi::lua_stackdepth(parent)).any(|level| is_script(parent, level));
        finish(l, vm, rule, has_caller);
    }
}

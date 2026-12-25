//! Script globals for the scheduler and events: after/every/task/wait*/on/once/emit...

use mlua::{Function, Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::{ListenerId, ObjectId, Scheduler, TimerId};

use crate::convert::*;
use crate::runtime::*;
use crate::types::Obj;

/// `wait*` are tiny Luau wrappers around coroutine.yield; the Rust side decides when to resume.
const PRELUDE: &str = r#"
local yield, yieldable = coroutine.yield, coroutine.isyieldable
local managed = __spark_wait_managed
local function check(name)
    if not yieldable() then
        error(name .. "() only works inside task(fn) or start(); in update() use after()/every() or start a task", 3)
    end
    if not managed() then
        error(name .. "() only works in a Spark task; use task(function() ... end) instead of a raw coroutine", 3)
    end
end
-- A wrong argument is an error of the caller's line, which pcall catches; after the yield it could only end the task.
local function number(value, what)
    if value == nil then return end
    if type(value) ~= "number" then
        error(what .. ": expected a number, got " .. typeof(value), 3)
    elseif value ~= value or math.abs(value) == math.huge then
        error(what .. ": expected a finite number, got " .. (if value ~= value then "NaN" else tostring(value)), 3)
    end
end
function wait(seconds) check("wait") number(seconds, "wait") return yield("time", seconds or 0) end
function wait_frames(n) check("wait_frames") number(n, "wait_frames") return yield("frames", n or 1) end
function wait_until(condition, timeout)
    check("wait_until")
    if type(condition) ~= "function" then
        error("wait_until: expected a function returning true/false, got " .. typeof(condition), 2)
    end
    number(timeout, "wait_until timeout")
    return yield("until", condition, timeout)
end
function wait_event(name, timeout)
    check("wait_event")
    if type(name) ~= "string" then error("wait_event: expected a string, got " .. typeof(name), 2) end
    number(timeout, "wait_event timeout")
    return yield("event", name, timeout)
end
"#;

#[derive(Default)]
struct Opts {
    owner: Option<ObjectId>,
    times: Option<u32>,
    priority: i32,
    once: bool,
}

/// How often an `every` timer fires: a whole number of 1 or more (0 or 2.5 are mistakes, not 1 or 2).
fn times(v: &Value, what: &str) -> LuaResult<u32> {
    let n = to_num64(v, what)?;
    if n < 1.0 || n.fract() != 0.0 || n > f64::from(u32::MAX) {
        return Err(rt(format!("{what}: times must be a whole number of 1 or more, got {n}")));
    }
    Ok(n as u32)
}

fn parse_opts(v: &Value, what: &str, allowed: &[&str]) -> LuaResult<Opts> {
    let mut o = Opts::default();
    match v {
        Value::Nil => {}
        Value::UserData(ud) => {
            o.owner = Some(ud.borrow::<Obj>().map_err(|_| rt(format!("{what}: options must be a table or an owner object")))?.0)
        }
        Value::Number(_) | Value::Integer(_) if allowed.contains(&"times") => o.times = Some(times(v, what)?),
        Value::Table(t) => {
            for pair in t.pairs::<String, Value>() {
                let (k, val) = pair?;
                if !allowed.contains(&k.as_str()) {
                    return Err(rt(format!("{what}: unknown option '{k}' (allowed: {})", allowed.join(", "))));
                }
                let w = format!("{what} option '{k}'");
                match k.as_str() {
                    "owner" => o.owner = crate::types::to_parent(&val, &w)?,
                    "times" => o.times = Some(times(&val, &w)?),
                    "priority" => o.priority = to_num(&val, &w)? as i32,
                    "once" => o.once = to_bool(&val, &w)?,
                    _ => {}
                }
            }
        }
        _ => return Err(rt(format!("{what}: options must be a table like {{ owner = obj }}, got {}", v.type_name()))),
    }
    Ok(o)
}

// ---------------------------------------------------------------- handles

/// Handle returned by after/every/after_frames/next_frame.
#[derive(Clone, Copy)]
pub struct LuaTimer(pub TimerId);

impl UserData for LuaTimer {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("active", |lua, this| Ok(runtime(lua)?.borrow().sched.exists(this.0)));
        f.add_field_method_get("paused", |lua, this| Ok(runtime(lua)?.borrow().sched.is_paused(this.0)));
        f.add_field_method_get("remaining", |lua, this| Ok(runtime(lua)?.borrow().sched.remaining(this.0)));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("cancel", |lua, this, ()| {
            Ok(runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.sched.cancel(this.0))
        });
        m.add_method("pause", |lua, this, ()| {
            Ok(runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.sched.pause(this.0))
        });
        m.add_method("resume", |lua, this, ()| {
            Ok(runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.sched.resume(this.0))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            let active = runtime(lua)?.borrow().sched.exists(this.0);
            Ok(format!("Timer(#{}{})", this.0.0, if active { "" } else { " finished" }))
        });
    }
}

/// Handle returned by on/once.
#[derive(Clone, Copy)]
pub struct LuaListener(pub ListenerId);

impl UserData for LuaListener {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("active", |lua, this| Ok(runtime(lua)?.borrow().bus.is_active(this.0)));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("off", |lua, this, ()| {
            Ok(runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.bus.off(this.0))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            let r = runtime(lua)?;
            let r = r.borrow();
            Ok(match r.bus.event_of(this.0) {
                Some(n) => format!("Listener(\"{}\")", n.split('@').next().unwrap_or(n)),
                None => "Listener(off)".to_string(),
            })
        });
    }
}

impl UserData for LuaTask {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("status", |_, this| Ok(this.status.get().name()));
        f.add_field_method_get("alive", |_, this| Ok(matches!(this.status.get(), TaskStatus::Running | TaskStatus::Waiting)));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("cancel", |lua, this, ()| cancel_task(lua, this.id));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Task(#{} {})", this.id, this.status.get().name())));
    }
}

// ---------------------------------------------------------------- shared helpers (also used by Object methods)

pub(crate) fn listen(lua: &Lua, event: &str, f: Function, opts: &Value, once: bool, scope: Option<ObjectId>) -> LuaResult<LuaListener> {
    let what = if once { "once" } else { "on" };
    if let Some(msg) = crate::names::event_error(what, event) {
        return Err(rt(msg));
    }
    let o = parse_opts(opts, what, &["priority", "owner", "once"])?;
    let owner = o.owner.or(scope);
    if owner.is_some() && !alive(lua, owner)? {
        return Err(rt(format!("{what}: owner object was destroyed")));
    }
    let name = match scope {
        Some(id) => object_event(event, id),
        None => event.to_string(),
    };
    let id = runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.listen(
        &name,
        o.priority,
        once || o.once,
        f,
        owner,
    );
    Ok(LuaListener(id))
}

/// Schedules `f` with `add`; a timer with an owner goes when the owner goes.
fn timer(lua: &Lua, owner: Option<ObjectId>, add: impl FnOnce(&mut Scheduler<Job>, Job) -> TimerId, f: Function) -> LuaResult<TimerId> {
    let rtc = runtime(lua)?;
    let mut r = crate::convert::try_mut(&rtc, "runtime")?;
    let id = add(&mut r.sched, Job::Call { f, owner });
    Ok(r.own_timer(id, owner))
}

fn check_event_name(v: &Value, what: &str) -> LuaResult<String> {
    let name = to_str(v, what)?;
    if name.is_empty() || name.contains('@') {
        return Err(rt(format!("{what}: event name must be non-empty and must not contain '@', got '{name}'")));
    }
    Ok(name)
}

pub(crate) fn emit_now(lua: &Lua, name: &str, args: MultiValue) -> LuaResult<bool> {
    emit(lua, name, args)
}

pub(crate) fn emit_queued(lua: &Lua, name: &str, args: MultiValue) -> LuaResult<()> {
    runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.bus.queue(name, args.into_iter().collect());
    Ok(())
}

/// Object methods: obj:on(name, fn, opts) / obj:once / obj:emit / obj:emit_later.
pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("on", |lua, this, (name, f, opts): (Value, Function, Value)| {
        let name = check_event_name(&name, "obj:on")?;
        listen(lua, &name, f, &opts, false, Some(this.0))
    });
    m.add_method("once", |lua, this, (name, f, opts): (Value, Function, Value)| {
        let name = check_event_name(&name, "obj:once")?;
        listen(lua, &name, f, &opts, true, Some(this.0))
    });
    m.add_method("emit", |lua, this, (name, args): (Value, MultiValue)| {
        must_exist(lua, this.0)?;
        let name = check_event_name(&name, "obj:emit")?;
        emit_now(lua, &object_event(&name, this.0), args)
    });
    m.add_method("emit_later", |lua, this, (name, args): (Value, MultiValue)| {
        must_exist(lua, this.0)?;
        let name = check_event_name(&name, "obj:emit_later")?;
        emit_queued(lua, &object_event(&name, this.0), args)
    });
    m.add_method("after", |lua, this, (Num64(s), f): (Num64, Function)| {
        must_exist(lua, this.0)?;
        Ok(LuaTimer(timer(lua, Some(this.0), |sched, job| sched.after(s, job), f)?))
    });
    m.add_method("every", |lua, this, (Num64(s), f, times): (Num64, Function, Option<u32>)| {
        must_exist(lua, this.0)?;
        if s <= 0.0 {
            return Err(rt("obj:every: interval must be > 0 seconds (for every frame use update())"));
        }
        Ok(LuaTimer(timer(lua, Some(this.0), |sched, job| sched.every(s, times, job), f)?))
    });
}

// ---------------------------------------------------------------- globals

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "__spark_wait_managed",
        lua.create_function(|lua, ()| {
            let current = lua.current_thread().to_pointer();
            Ok(runtime(lua)?.borrow().is_managed_thread(current))
        })?,
    )?;
    g.set(
        "after",
        lua.create_function(|lua, (Num64(s), f, opts): (Num64, Function, Value)| {
            let o = parse_opts(&opts, "after", &["owner"])?;
            Ok(LuaTimer(timer(lua, o.owner, |sched, job| sched.after(s, job), f)?))
        })?,
    )?;
    g.set(
        "every",
        lua.create_function(|lua, (Num64(s), f, opts): (Num64, Function, Value)| {
            if s <= 0.0 {
                return Err(rt("every: interval must be > 0 seconds (for every frame use update())"));
            }
            let o = parse_opts(&opts, "every", &["owner", "times"])?;
            Ok(LuaTimer(timer(lua, o.owner, |sched, job| sched.every(s, o.times, job), f)?))
        })?,
    )?;
    g.set(
        "after_frames",
        lua.create_function(|lua, (n, f, opts): (u64, Function, Value)| {
            let o = parse_opts(&opts, "after_frames", &["owner"])?;
            Ok(LuaTimer(timer(lua, o.owner, |sched, job| sched.after_frames(n, job), f)?))
        })?,
    )?;
    g.set(
        "next_frame",
        lua.create_function(|lua, (f, opts): (Function, Value)| {
            let o = parse_opts(&opts, "next_frame", &["owner"])?;
            Ok(LuaTimer(timer(lua, o.owner, |sched, job| sched.after_frames(1, job), f)?))
        })?,
    )?;
    g.set("task", lua.create_function(|lua, (f, args): (Function, MultiValue)| spawn_task(lua, f, args))?)?;
    g.set(
        "on",
        lua.create_function(|lua, (name, f, opts): (Value, Function, Value)| {
            let name = check_event_name(&name, "on")?;
            listen(lua, &name, f, &opts, false, None)
        })?,
    )?;
    g.set(
        "once",
        lua.create_function(|lua, (name, f, opts): (Value, Function, Value)| {
            let name = check_event_name(&name, "once")?;
            listen(lua, &name, f, &opts, true, None)
        })?,
    )?;
    g.set(
        "off",
        lua.create_function(|lua, v: Value| match &v {
            Value::UserData(ud) => {
                let l = ud.borrow::<LuaListener>().map_err(|_| rt("off: expected a listener returned by on()/once()"))?;
                Ok(runtime(lua)?.try_borrow_mut().map_err(|_| rt("spark: runtime is busy (nested call)"))?.bus.off(l.0))
            }
            Value::String(s) => {
                // True only when the event had listeners: `off("typo")` is false.
                Ok(runtime(lua)?
                    .try_borrow_mut()
                    .map_err(|_| rt("spark: runtime is busy (nested call)"))?
                    .bus
                    .off_all(&s.to_string_lossy())
                    > 0)
            }
            _ => Err(rt("off: expected a listener or an event name")),
        })?,
    )?;
    g.set(
        "emit",
        lua.create_function(|lua, (name, args): (Value, MultiValue)| {
            let name = check_event_name(&name, "emit")?;
            emit_now(lua, &name, args)
        })?,
    )?;
    g.set(
        "emit_later",
        lua.create_function(|lua, (name, args): (Value, MultiValue)| {
            let name = check_event_name(&name, "emit_later")?;
            emit_queued(lua, &name, args)
        })?,
    )?;
    lua.load(PRELUDE).set_name("=spark").exec()?;
    g.set("__spark_wait_managed", Value::Nil)?;
    Ok(())
}

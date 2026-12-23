//! Scripts attached to objects (ADR 0005, section 4).
//!
//! An object with a `script` component (`script = "src/door.luau"` plus `props` in a scene file, or
//! `obj:attach_script(path, props)`) gets one **instance** of that script module:
//!
//! ```lua
//! local Door = {}
//! Door.props = { open_angle = 90, speed = 2 }      -- declared props and their defaults
//! function Door:start() self.closed = self.rotation end
//! function Door:update(dt) self.object:rotate_y(self.speed * dt) end
//! function Door:on_collision(other, info) end
//! return Door
//! ```
//!
//! * The module is loaded once per path (through `require`, so `lua.sandbox(true)`, the strict globals and hot reload
//!   apply) and cached. Every object gets its own `self` table: the props, `self.object` (the `Obj` handle) and
//!   whatever the script stores. Reads and writes of `Object` members on `self` (`self.position`, `self:rotate_y(a)`)
//!   forward to the object; any other key is instance state.
//! * Callbacks: `start`, `update`, `fixed_update`, `late_update`, `on_collision`, `on_destroy`, `on_reload`. The
//!   per-frame ones run after the global callback of the same name, in the order the scripts were attached (a
//!   monotonic sequence number). `on_reload(self, old)` runs for every running instance after a hot reload of the
//!   script's file (`old` = the module table as it was before).
//! * Props flow both ways: the component's values are applied to `self` when the instance starts (and when a command
//!   changes them), and [`store_props`] copies what the script changed back into the component, so a scene saved
//!   from a running game keeps it.
//! * Isolation: every callback is a guarded call. An error, a watchdog interrupt (infinite loop) or an allocation
//!   failure marks only that instance `Failed`: it is reported once (log, devtools, [`ScriptFailure`]) and skipped
//!   from then on, while the game and the other objects keep running.
//!
//! With no scripted object the host never gets here: `ScriptGame` checks two empty lists first.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use mlua::{Function, IntoLuaMulti, Lua, MultiValue, ObjectLike, Table, Value};
use spark_core::clock::Instant;
use spark_core::{ObjectId, Scene, ScriptComponent, ScriptFailure};
use spark_reflect::Value as Prop;

use crate::convert::*;
use crate::names;
use crate::types::{LuaColor, Obj};

pub(crate) type SharedObjects = Rc<RefCell<ObjectScripts>>;

/// Callbacks an object script may define.
pub const OBJECT_CALLBACKS: &[&str] = &["start", "update", "fixed_update", "late_update", "on_collision", "on_destroy", "on_reload"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Running,
    Failed,
    Gone,
}

/// A loaded script module: its callbacks, declared props and the metatable of its instances.
struct Class {
    props: Vec<(String, Value)>,
    meta: Table,
    start: Option<Function>,
    update: Option<Function>,
    fixed_update: Option<Function>,
    late_update: Option<Function>,
    on_collision: Option<Function>,
    on_destroy: Option<Function>,
    on_reload: Option<Function>,
}

struct Instance {
    seq: u64,
    id: ObjectId,
    path: String,
    state: State,
    class: Option<Rc<Class>>,
    this: Option<Table>,
    /// Names of the props the component overrides (so that a command removing an override can put the default back).
    overrides: Vec<String>,
}

/// Which per-frame callback a stage runs.
#[derive(Clone, Copy)]
pub(crate) enum Stage {
    Fixed,
    Update,
    Late,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Fixed => "fixed_update",
            Stage::Update => "update",
            Stage::Late => "late_update",
        }
    }

    fn pick(self, c: &Class) -> Option<&Function> {
        match self {
            Stage::Fixed => c.fixed_update.as_ref(),
            Stage::Update => c.update.as_ref(),
            Stage::Late => c.late_update.as_ref(),
        }
    }
}

/// Active only during callbacks before an explicit destroy or a staged level replacement.
/// A callback can destroy another subtree, so each nested operation owns a separate set.
struct Removal {
    members: HashSet<ObjectId>,
    replacing: bool,
}

pub(crate) struct ObjectScripts {
    removals: Vec<Removal>,
    /// In attach order (increasing `seq`).
    instances: Vec<Instance>,
    by_object: HashMap<ObjectId, usize>,
    classes: HashMap<String, Result<Rc<Class>, String>>,
    last_epoch: u64,
    max_seq: u64,
    /// The host's watchdog: every callback gets its own full budget.
    deadline: Rc<Cell<Option<Instant>>>,
    /// Time the callbacks of this frame stage have taken, and how deep callbacks are nested now.
    spent: Rc<Cell<Duration>>,
    depth: Rc<Cell<u32>>,
    timeout: Duration,
    strict: bool,
    failed: usize,
    members: Rc<HashSet<String>>,
}

impl ObjectScripts {
    pub(crate) fn new(deadline: Rc<Cell<Option<Instant>>>, timeout: Duration, strict: bool) -> Self {
        let members = crate::types::object_member_names().into_iter().map(str::to_string).collect();
        Self {
            removals: Vec::new(),
            instances: Vec::new(),
            by_object: HashMap::new(),
            classes: HashMap::new(),
            last_epoch: 0,
            max_seq: 0,
            deadline,
            spent: Rc::default(),
            depth: Rc::default(),
            timeout,
            strict,
            failed: 0,
            members: Rc::new(members),
        }
    }

    /// Drops every Lua reference (call before dropping the Lua state).
    pub(crate) fn clear(&mut self) {
        self.instances.clear();
        self.by_object.clear();
        self.classes.clear();
    }

    pub(crate) fn has_instances(&self) -> bool {
        !self.instances.is_empty()
    }

    /// Number of instances that failed and are skipped now.
    pub(crate) fn failed(&self) -> usize {
        self.failed
    }

    fn compact(&mut self) {
        self.instances.retain(|i| i.state != State::Gone);
        self.by_object = self.instances.iter().enumerate().map(|(n, i)| (i.id, n)).collect();
    }
}

fn shared(lua: &Lua) -> Option<SharedObjects> {
    lua.app_data_ref::<SharedObjects>().map(|s| s.clone())
}

// ---------------------------------------------------------------- loading a script

fn lua_kind(v: &Value) -> &'static str {
    match v {
        Value::Number(_) | Value::Integer(_) => "a number",
        Value::String(_) => "a string",
        Value::Boolean(_) => "a boolean",
        Value::Vector(_) => "a vector",
        Value::Table(_) => "a table",
        Value::UserData(_) => "a color",
        _ => "a value",
    }
}

/// The numbers of a list of exactly `N` numbers (`[1, 2, 3]` in a scene file is a list, not a `Vec3`).
fn number_list<const N: usize>(items: &[Prop]) -> Option<[f32; N]> {
    if items.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (o, item) in out.iter_mut().zip(items) {
        *o = match item {
            Prop::Int(i) => *i as f32,
            Prop::Float(f) if f.is_finite() => *f as f32,
            _ => return None,
        };
    }
    Some(out)
}

/// The color a value stands for when the declared default is a color: a color, four numbers, three numbers (opaque)
/// or a color string (`"#ff8800"`, `"red"`), the forms a scene file, a command and `attach_script` can give.
fn as_color(v: &Prop) -> Option<[f32; 4]> {
    match v {
        Prop::Color(c) | Prop::Vec4(c) => Some(*c),
        Prop::Vec3([r, g, b]) => Some([*r, *g, *b, 1.0]),
        Prop::List(items) => number_list::<4>(items).or_else(|| number_list::<3>(items).map(|[r, g, b]| [r, g, b, 1.0])),
        Prop::Str(s) => spark_core::Color::parse(s).map(|c| [c.r, c.g, c.b, c.a]),
        _ => None,
    }
}

/// The vector a value stands for when the declared default is a vector: `Vec3` or a list of three numbers.
fn as_vector(v: &Prop) -> Option<[f32; 3]> {
    match v {
        Prop::Vec3(a) => Some(*a),
        Prop::List(items) => number_list::<3>(items),
        _ => None,
    }
}

/// Does the file / command / `attach_script` value fit the type of the declared default?
fn compatible(def: &Value, v: &Prop) -> bool {
    match def {
        Value::Number(_) | Value::Integer(_) => matches!(v, Prop::Int(_) | Prop::Float(_)),
        Value::String(_) => matches!(v, Prop::Str(_) | Prop::Asset(_) | Prop::NodeRef(_)),
        Value::Boolean(_) => matches!(v, Prop::Bool(_)),
        Value::Vector(_) => as_vector(v).is_some(),
        Value::Table(_) => matches!(v, Prop::List(_) | Prop::Map(_) | Prop::Vec2(_) | Prop::Vec3(_) | Prop::Vec4(_)),
        Value::UserData(_) => as_color(v).is_some(),
        _ => false,
    }
}

/// A prop value as the Luau value an instance holds, guided by the declared default: three numbers become a vector
/// for a vector prop, a color string or number list a `Color` for a color prop, and a short number list an array for
/// an array-like table prop. Everything else converts as [`prop_to_lua`] does. Call it for [`compatible`] values.
fn prop_to_lua_as(lua: &Lua, def: &Value, v: &Prop) -> LuaResult<Value> {
    match def {
        Value::Vector(_) => {
            if let Some([x, y, z]) = as_vector(v) {
                return Ok(Value::Vector(mlua::Vector::new(x, y, z)));
            }
        }
        Value::UserData(_) => {
            if let Some([r, g, b, a]) = as_color(v) {
                return Ok(Value::UserData(lua.create_userdata(LuaColor(spark_core::Color::rgba(r, g, b, a)))?));
            }
        }
        Value::Table(t) if t.raw_len() > 0 => {
            let numbers: Option<&[f32]> = match v {
                Prop::Vec2(a) => Some(a),
                Prop::Vec3(a) => Some(a),
                Prop::Vec4(a) => Some(a),
                _ => None,
            };
            if let Some(numbers) = numbers {
                let list = lua.create_table()?;
                for n in numbers {
                    list.push(*n)?;
                }
                return Ok(Value::Table(list));
            }
        }
        _ => {}
    }
    prop_to_lua(lua, v)
}

/// A prop value from a document as a Luau value.
pub(crate) fn prop_to_lua(lua: &Lua, v: &Prop) -> LuaResult<Value> {
    Ok(match v {
        Prop::Bool(b) => Value::Boolean(*b),
        Prop::Int(i) => Value::Number(*i as f64),
        Prop::Float(f) => Value::Number(*f),
        Prop::Str(s) | Prop::Asset(s) | Prop::NodeRef(s) => Value::String(lua.create_string(s)?),
        Prop::Vec3([x, y, z]) => Value::Vector(mlua::Vector::new(*x, *y, *z)),
        Prop::Vec2([x, y]) => table_of(lua, &[("x", *x), ("y", *y)])?,
        Prop::Vec4([x, y, z, w]) => table_of(lua, &[("x", *x), ("y", *y), ("z", *z), ("w", *w)])?,
        Prop::Color([r, g, b, a]) => Value::UserData(lua.create_userdata(LuaColor(spark_core::Color::rgba(*r, *g, *b, *a)))?),
        Prop::List(items) => {
            let t = lua.create_table()?;
            for item in items {
                t.push(prop_to_lua(lua, item)?)?;
            }
            Value::Table(t)
        }
        Prop::Map(pairs) => {
            let t = lua.create_table()?;
            for (k, item) in pairs {
                t.set(k.as_str(), prop_to_lua(lua, item)?)?;
            }
            Value::Table(t)
        }
        Prop::Enum { variant, .. } => Value::String(lua.create_string(variant)?),
        Prop::None => Value::Nil,
    })
}

fn table_of(lua: &Lua, fields: &[(&str, f32)]) -> LuaResult<Value> {
    let t = lua.create_table()?;
    for (k, v) in fields {
        t.set(*k, *v)?;
    }
    Ok(Value::Table(t))
}

/// Luau's integer type is `i64` on a 64-bit host and `i32` on wasm, so the conversion is a no-op on one of them.
fn lua_integer(value: mlua::Integer) -> i64 {
    #[allow(clippy::useless_conversion)] // A no-op on 64-bit hosts; the wasm build needs it.
    let value = i64::from(value);
    value
}

/// A Luau value as a prop value (for `obj:attach_script(path, props)`). Numbers with no fraction become integers.
pub(crate) fn lua_to_prop(v: &Value, what: &str, depth: usize) -> LuaResult<Prop> {
    if depth > 8 {
        return Err(rt(format!("{what}: nested too deeply (at most 8 levels of tables)")));
    }
    Ok(match v {
        Value::Boolean(b) => Prop::Bool(*b),
        Value::Integer(i) => Prop::Int(lua_integer(*i)),
        Value::Number(_) => {
            let n = to_num64(v, what)?;
            if n.fract() == 0.0 && n.abs() < 9.0e15 { Prop::Int(n as i64) } else { Prop::Float(n) }
        }
        Value::String(s) => Prop::Str(s.to_string_lossy()),
        Value::Vector(x) => Prop::Vec3(to_vec3(&Value::Vector(*x), what)?.to_array()),
        Value::UserData(ud) => match ud.borrow::<LuaColor>() {
            Ok(c) => Prop::Color([c.0.r, c.0.g, c.0.b, c.0.a]),
            Err(_) if let Some(list) = crate::values::plain_list(ud) => list,
            Err(_) => return Err(rt(format!("{what}: only numbers, strings, booleans, vectors, colors and tables can be props"))),
        },
        Value::Table(t) => {
            if t.raw_len() > 0 {
                let mut items = Vec::new();
                for (i, item) in t.clone().sequence_values::<Value>().enumerate() {
                    items.push(lua_to_prop(&item?, &format!("{what}[{}]", i + 1), depth + 1)?);
                }
                for pair in t.pairs::<Value, Value>() {
                    let (k, _) = pair?;
                    let at = if let Value::Integer(i) = k { Some(lua_integer(i) as f64) } else { k.as_f64() };
                    let listed = at.is_some_and(|k| k.fract() == 0.0 && k >= 1.0 && k <= items.len() as f64);
                    if !listed {
                        let k = k.to_string()?;
                        return Err(rt(format!(
                            "{what}: a list with the key '{k}' as well; a prop is either a list without gaps or a table of named fields"
                        )));
                    }
                }
                Prop::List(items)
            } else {
                let mut pairs = Vec::new();
                for pair in t.pairs::<Value, Value>() {
                    let (k, item) = pair?;
                    let Value::String(k) = k else { return Err(rt(format!("{what}: table keys must be strings"))) };
                    let k = k.to_string_lossy();
                    let p = lua_to_prop(&item, &format!("{what}.{k}"), depth + 1)?;
                    pairs.push((k, p));
                }
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                Prop::Map(pairs)
            }
        }
        other => return Err(rt(format!("{what}: a {} cannot be a prop", other.type_name()))),
    })
}

/// `Door.props = { ... }` values must not be shared between instances: tables are copied.
fn deep_copy(lua: &Lua, v: &Value, depth: usize) -> LuaResult<Value> {
    match v {
        Value::Table(t) if depth < 8 => {
            let c = lua.create_table()?;
            for pair in t.pairs::<Value, Value>() {
                let (k, item) = pair?;
                c.raw_set(k, deep_copy(lua, &item, depth + 1)?)?;
            }
            Ok(Value::Table(c))
        }
        other => Ok(other.clone()),
    }
}

/// Wraps a method of the `Obj` so that `self:rotate_y(a)` (with `self` the instance table) calls it on the object.
fn bound(lua: &Lua, f: Function, obj: mlua::AnyUserData) -> LuaResult<Value> {
    let w = lua.create_function(move |_, args: MultiValue| {
        let mut v: Vec<Value> = args.into_iter().collect();
        if v.is_empty() {
            v.push(Value::UserData(obj.clone()));
        } else {
            v[0] = Value::UserData(obj.clone());
        }
        f.call::<MultiValue>(MultiValue::from_vec(v))
    })?;
    Ok(Value::Function(w))
}

/// The metatable of a script's instances: methods of the module, then members of the `Object`.
fn make_meta(lua: &Lua, module: Table, members: Rc<HashSet<String>>) -> LuaResult<Table> {
    let meta = lua.create_table()?;
    let (m, mem) = (module.clone(), members.clone());
    let (m2, mem2) = (module, members.clone());
    meta.set(
        "__index",
        lua.create_function(move |lua, (this, key): (Table, Value)| -> LuaResult<Value> {
            let Value::String(name) = &key else { return Ok(Value::Nil) };
            let found: Value = m.get(key.clone())?;
            if !found.is_nil() {
                return Ok(found);
            }
            if !mem.contains(&*name.to_str()?) {
                // Unknown fields are nil (`self.timer = self.timer or 0` is fine), but a near miss of a member or a method
                // of the script is a typo: `self.positon`.
                if let Some(s) = typo_of(&name.to_str()?, &mem, &m)? {
                    return Err(rt(format!("self.{}: no such field; did you mean self.{s}?", name.to_str()?)));
                }
                return Ok(Value::Nil);
            }
            let Value::UserData(ud) = this.raw_get::<Value>("object")? else { return Ok(Value::Nil) };
            match ud.get::<Value>(key)? {
                Value::Function(f) => bound(lua, f, ud),
                v => Ok(v),
            }
        })?,
    )?;
    meta.set(
        "__newindex",
        lua.create_function(move |_, (this, key, value): (Table, Value, Value)| -> LuaResult<()> {
            if let Value::String(name) = &key
                && members.contains(&*name.to_str()?)
                && let Value::UserData(ud) = this.raw_get::<Value>("object")?
            {
                return ud.set(key, value);
            }
            // A new field whose name is a near miss of a member (`self.postion = ...`) would silently do nothing.
            if let Value::String(name) = &key
                && let Some(s) = typo_of(&name.to_str()?, &mem2, &m2)?
            {
                return Err(rt(format!("self.{} = ...: no such member; did you mean self.{s}?", name.to_str()?)));
            }
            this.raw_set(key, value)
        })?,
    )?;
    Ok(meta)
}

/// The member of the `Object` or method of the script that `name` is a near miss of: the same up to case and `_`
/// (`self.Position`), or, from 5 letters, one letter off (`self.positon`, `self.rotatoin` is two: not caught). A plural
/// (`colors` next to `color`) is a name of its own.
fn typo_of(name: &str, members: &HashSet<String>, module: &Table) -> LuaResult<Option<String>> {
    if name.starts_with('_') {
        return Ok(None);
    }
    let mut own = Vec::new();
    for pair in module.pairs::<Value, Value>() {
        if let (Value::String(k), _) = pair? {
            own.push(k.to_string_lossy());
        }
    }
    let squash = |s: &str| s.to_lowercase().replace('_', "");
    let (n, long) = (squash(name), name.chars().count() >= 5);
    let near = |c: &str| {
        if c == name {
            return false;
        }
        if squash(c) == n {
            return true;
        }
        let plural = |a: &str, b: &str| a.strip_suffix('s') == Some(b) || a.strip_suffix("es") == Some(b);
        long && !plural(name, c) && !plural(c, name) && crate::names::distance(&name.to_lowercase(), &c.to_lowercase()) == 1
    };
    // The smallest name, not the first one found: a set has a different order in every run.
    Ok(members.iter().chain(own.iter()).filter(|c| near(c)).min().cloned())
}

fn load_class(lua: &Lua, members: &Rc<HashSet<String>>, path: &str) -> Result<Rc<Class>, String> {
    let clean = |e: mlua::Error| names::clean_error(&e.to_string());
    let value = crate::modules::require_game(lua, path).map_err(clean)?;
    let Value::Table(module) = value else {
        let got = match value {
            Value::Boolean(true) => "nothing".to_string(),
            other => other.type_name().to_string(),
        };
        return Err(format!("script {path} must return a table (the script), got {got}: write `local Script = {{}}` ... `return Script`"));
    };
    // Misspelled callbacks: `Update`, `on_colision`, `render` (object scripts have no render callback).
    let mut problems = Vec::new();
    for pair in module.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(clean)?;
        if let (Value::String(k), Value::Function(f)) = (&k, &v) {
            let name = k.to_string_lossy();
            if let Some(msg) = names::object_callback_problem(&name) {
                let info = f.info();
                let at = match (info.short_src, info.line_defined) {
                    (Some(src), Some(line)) => format!("{src}:{line}: "),
                    _ => String::new(),
                };
                problems.push((name, format!("{at}{msg}")));
            }
        }
    }
    if !problems.is_empty() {
        problems.sort();
        return Err(problems.into_iter().map(|(_, m)| m).collect::<Vec<_>>().join("\n"));
    }
    // Declared props.
    let mut props: Vec<(String, Value)> = Vec::new();
    match module.get::<Value>("props").map_err(clean)? {
        Value::Nil => {}
        Value::Table(t) => {
            for pair in t.pairs::<Value, Value>() {
                let (k, v) = pair.map_err(clean)?;
                let Value::String(k) = k else {
                    return Err(format!("script prop of {path}: prop names must be strings, got a {} key", k.type_name()));
                };
                let k = k.to_string_lossy();
                if k == "object" || members.contains(&k) {
                    return Err(collision(path, &k));
                }
                if matches!(v, Value::Function(_) | Value::Thread(_) | Value::Nil) {
                    return Err(format!(
                        "script prop '{k}' of {path} has a {} default: props hold numbers, strings, booleans, vectors, colors or tables",
                        v.type_name()
                    ));
                }
                props.push((k, v));
            }
        }
        other => {
            return Err(format!(
                "script {path}: `props` must be a table of defaults, e.g. `Script.props = {{ speed = 2 }}`, got {}",
                other.type_name()
            ));
        }
    }
    props.sort_by(|a, b| a.0.cmp(&b.0));
    let f = |name: &str| module.get::<Option<Function>>(name).map_err(clean);
    let meta = make_meta(lua, module.clone(), members.clone()).map_err(clean)?;
    Ok(Rc::new(Class {
        props,
        meta,
        start: f("start")?,
        update: f("update")?,
        fixed_update: f("fixed_update")?,
        late_update: f("late_update")?,
        on_collision: f("on_collision")?,
        on_destroy: f("on_destroy")?,
        on_reload: f("on_reload")?,
    }))
}

fn collision(path: &str, name: &str) -> String {
    format!(
        "script prop '{name}' of {path} collides with the Object member obj.{name}: reading or writing self.{name} would reach the object, \
         not the prop. Rename it (e.g. 'door_{name}')"
    )
}

/// The instance table of `id` for a loaded class, with the props of the component applied.
fn make_this(
    lua: &Lua,
    members: &HashSet<String>,
    class: &Class,
    path: &str,
    id: ObjectId,
    script: &ScriptComponent,
) -> Result<Table, String> {
    let err = |e: mlua::Error| names::clean_error(&e.to_string());
    let this = lua.create_table().map_err(err)?;
    this.raw_set("object", Obj(id)).map_err(err)?;
    for (k, v) in &class.props {
        this.raw_set(k.as_str(), deep_copy(lua, v, 0).map_err(err)?).map_err(err)?;
    }
    for (k, v) in &script.props {
        if k == "object" || members.contains(k) {
            return Err(collision(path, k));
        }
        let Some((_, def)) = class.props.iter().find(|(n, _)| n == k) else {
            let declared: Vec<&str> = class.props.iter().map(|(n, _)| n.as_str()).collect();
            let did = names::suggest(k, declared.iter().copied()).map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default();
            let list = if declared.is_empty() {
                "it declares none: add `Script.props = { ... }`".to_string()
            } else {
                format!("declared props: {}", declared.join(", "))
            };
            return Err(format!("script prop '{k}' is not declared by {path}{did}; {list}"));
        };
        if !compatible(def, v) {
            return Err(format!("script prop '{k}' of {path} must be {} (like its default), got {}", lua_kind(def), v.type_name()));
        }
        this.raw_set(k.as_str(), prop_to_lua_as(lua, def, v).map_err(err)?).map_err(err)?;
    }
    this.set_metatable(Some(class.meta.clone())).map_err(err)?;
    Ok(this)
}

// ---------------------------------------------------------------- failures

/// Marks instance `n` failed and reports it once: the log (with the code), the world's failure list for devtools.
fn fail_instance(lua: &Lua, st: &SharedObjects, n: usize, what: &str, raw: &str) {
    let msg = names::clean_error(raw);
    let code = names::classify(&msg);
    let (path, id, strict) = {
        let Ok(mut s) = st.try_borrow_mut() else {
            return;
        };
        let i = &mut s.instances[n];
        let (path, id) = (i.path.clone(), i.id);
        if i.state == State::Running {
            i.state = State::Failed;
            s.failed += 1;
        }
        (path, id, s.strict)
    };
    let (name, node) = crate::convert::with(lua, |w| Ok((w.scene.get(id).map(|o| o.name.clone()), w.node_id(id)))).unwrap_or((None, None));
    let who = match (&name, &node) {
        (Some(n), Some(node)) if !n.is_empty() => format!("object \"{n}\" (node {node})"),
        (_, Some(node)) => format!("object (node {node})"),
        _ => format!("object #{} (already destroyed)", id.index()),
    };
    let full = format!("script {path}: error in {what} of {who}: {msg}");
    log::error!("[{code}] {full}");
    let failure =
        ScriptFailure { node_id: node, object: name.unwrap_or_default(), code: code.to_string(), message: format!("[{code}] {full}") };
    let _ = crate::convert::with(lua, |w| {
        w.report_script_failure(failure);
        Ok(())
    });
    if strict {
        std::process::exit(1);
    }
}

/// Calls one callback of instance `n` under the watchdog; a failure fails only this instance.
///
/// All callbacks of a stage share one time limit: once it is used up, every further one gets only a small share of it, so
/// many slow objects do not stop the game for minutes.
fn call_cb(lua: &Lua, st: &SharedObjects, n: usize, cb: &str, f: Function, args: impl IntoLuaMulti) {
    let (deadline, timeout, spent, depth) = {
        let s = st.borrow();
        (s.deadline.clone(), s.timeout, s.spent.clone(), s.depth.clone())
    };
    let (outer, outer_load) = (deadline.get(), crate::LOAD_TIME.with(Cell::get));
    let nested = depth.get() > 0;
    crate::LOAD_TIME.with(|c| c.set(Duration::ZERO));
    let left = timeout.saturating_sub(spent.get()).max(timeout / 50);
    let start = Instant::now();
    deadline.set(start.checked_add(left));
    depth.set(depth.get() + 1);
    let result = crate::debugger::call::<()>(lua, &f, args);
    depth.set(depth.get() - 1);
    let took = start.elapsed();
    let load = crate::LOAD_TIME.with(Cell::get);
    if nested {
        // Inside of another callback (`on_destroy` of what it destroyed): that one goes on with what it had left.
        deadline.set(outer.and_then(|d| d.checked_add(took)));
        crate::LOAD_TIME.with(|c| c.set(outer_load));
    } else {
        spent.set(spent.get().saturating_add(took.saturating_sub(load)));
        // A tripped watchdog leaves its deadline in the past: the rest of the frame needs a fresh one.
        deadline.set(Instant::now().checked_add(timeout));
    }
    if let Err(e) = result {
        fail_instance(lua, st, n, &format!("{cb}()"), &e.to_string());
    }
}

/// A new stage of the frame begins: the shared time limit starts again.
pub(crate) fn begin_stage(st: &SharedObjects) {
    st.borrow().spent.set(Duration::ZERO);
}

// ---------------------------------------------------------------- the frame

/// Attaches the scripts that appeared and retires the ones that went away (calling `on_destroy`), in spawn order.
/// Cheap when nothing changed: one comparison of the scene's script epoch.
pub(crate) fn sync(lua: &Lua) -> LuaResult<()> {
    let Some(st) = shared(lua) else { return Ok(()) };
    apply_prop_changes(lua, &st)?;
    // A `start` may attach more scripts: go on a few rounds, the rest waits for the next frame.
    for _ in 0..16 {
        let epoch = with(lua, |w| Ok(w.scene.script_epoch()))?;
        if epoch == st.borrow().last_epoch {
            return Ok(());
        }
        let entries = with(lua, |w| Ok(w.scene.scripted().to_vec()))?;
        crate::convert::try_mut(&st, "object scripts")?.last_epoch = epoch;
        let gone: Vec<usize> = {
            let s = st.borrow();
            s.instances
                .iter()
                .enumerate()
                .filter(|(_, i)| i.state != State::Gone)
                .filter(|(_, i)| entries.binary_search_by_key(&i.seq, |e| e.0).map_or(true, |k| entries[k].1 != i.id))
                .map(|(n, _)| n)
                .collect()
        };
        for n in gone {
            retire(lua, &st, n);
        }
        let max = st.borrow().max_seq;
        for (seq, id) in entries.into_iter().filter(|e| e.0 > max) {
            crate::convert::try_mut(&st, "object scripts")?.max_seq = seq;
            attach(lua, &st, seq, id)?;
        }
        crate::convert::try_mut(&st, "object scripts")?.compact();
    }
    Ok(())
}

/// A command (`SetProperty script.props.speed`, ...) changed the props of a script component: the running instance gets
/// the new values on `self` at this sync point. Only declared props of the right type are copied (a wrong one is
/// logged and left out; the instance keeps running); a prop whose override was removed (an undo) gets its default back.
fn apply_prop_changes(lua: &Lua, st: &SharedObjects) -> LuaResult<()> {
    let changed = with(lua, |w| Ok(w.scene.take_script_props_changed()))?;
    for id in changed {
        let Some(script) = with(lua, |w| Ok(w.scene.get(id).and_then(|o| o.script().cloned())))? else { continue };
        let target = {
            let s = st.borrow();
            s.by_object.get(&id).and_then(|&n| {
                let i = s.instances.get(n)?;
                (i.state == State::Running && i.id == id && i.path == script.path).then_some(())?;
                Some((n, i.class.clone()?, i.this.clone()?, i.overrides.clone()))
            })
        };
        let Some((n, class, this, was)) = target else { continue };
        // An override that went away puts the declared default back.
        for k in was.iter().filter(|k| !script.props.iter().any(|(p, _)| p == *k)) {
            if let Some((_, def)) = class.props.iter().find(|(p, _)| p == k) {
                this.raw_set(k.as_str(), deep_copy(lua, def, 0)?)?;
            }
        }
        crate::convert::try_mut(st, "object scripts")?.instances[n].overrides = script.props.iter().map(|(k, _)| k.clone()).collect();
        for (k, v) in &script.props {
            let Some((_, def)) = class.props.iter().find(|(n, _)| n == k) else {
                log::warn!("script {}: prop '{k}' is not declared by the script; ignored", script.path);
                continue;
            };
            if !compatible(def, v) {
                log::warn!(
                    "script {}: prop '{k}' must be {} (like its default), got {}; ignored",
                    script.path,
                    lua_kind(def),
                    v.type_name()
                );
                continue;
            }
            this.raw_set(k.as_str(), prop_to_lua_as(lua, def, v)?)?;
        }
    }
    Ok(())
}

/// Script -> document: copies the declared props of every running instance from its `self` back into the object's
/// script component (`scene.save` calls this first, so a scene saved from a running game keeps what the scripts
/// changed; hosts call it through `ScriptGame::store_script_props`).
///
/// * A prop the component already overrides takes the current value (and stays listed, even at the default).
/// * A prop the script changed away from its declared default becomes an override; one still at the default is not
///   written, so the file stays small and follows later changes of the default.
/// * Only declared props are stored: other fields of `self` are run-time state. A value that no longer fits the
///   declared type (or cannot be a prop at all: a function) is left out with a warning, the previous override stays.
///
/// Nothing is restarted and no prop is pushed back into an instance: the values come from there.
pub(crate) fn store_props(lua: &Lua) -> LuaResult<()> {
    let Some(st) = shared(lua) else { return Ok(()) };
    let targets: Vec<(ObjectId, String, Rc<Class>, Table)> = {
        let s = st.borrow();
        s.instances
            .iter()
            .filter(|i| i.state == State::Running)
            .filter_map(|i| Some((i.id, i.path.clone(), i.class.clone()?, i.this.clone()?)))
            .collect()
    };
    for (id, path, class, this) in targets {
        let Some(script) = with(lua, |w| Ok(w.scene.get(id).and_then(|o| o.script().cloned())))? else { continue };
        if script.path != path {
            continue; // replaced by another script that has not started yet
        }
        // What the instance holds for a declared prop, as a prop value (`None` = nothing that can be stored).
        let live = |k: &str, def: &Value| -> LuaResult<Option<Prop>> {
            let cur: Value = this.raw_get(k)?;
            if cur.is_nil() {
                return Ok(None);
            }
            Ok(match lua_to_prop(&cur, &format!("script prop '{k}' of {path}"), 0) {
                Ok(p) if compatible(def, &p) => Some(p),
                Ok(p) => {
                    log::warn!(
                        "script {path}: prop '{k}' holds {} now, not {} like its default; it is not saved",
                        p.type_name(),
                        lua_kind(def)
                    );
                    None
                }
                Err(e) => {
                    log::warn!("{}; it is not saved", names::clean_error(&e.to_string()));
                    None
                }
            })
        };
        // The same value in the form `lua_to_prop` gives it, to compare with what the instance holds.
        let normal = |def: &Value, v: &Prop| -> Option<Prop> { lua_to_prop(&prop_to_lua_as(lua, def, v).ok()?, "", 0).ok() };
        let mut props: Vec<(String, Prop)> = Vec::with_capacity(script.props.len());
        for (k, old) in &script.props {
            let value = match class.props.iter().find(|(n, _)| n == k) {
                // Not declared (reported when the script started): what the file said stays.
                None => old.clone(),
                Some((_, def)) => match live(k, def)? {
                    // Unchanged: keep the form it was written in (`[1, 2, 3]`, `"#ff8800"`, `5.0`).
                    Some(now) if compatible(def, old) && normal(def, old).as_ref() == Some(&now) => old.clone(),
                    Some(now) => now,
                    None => old.clone(),
                },
            };
            props.push((k.clone(), value));
        }
        for (k, def) in &class.props {
            if script.props.iter().any(|(n, _)| n == k) {
                continue;
            }
            let Some(now) = live(k, def)? else { continue };
            if lua_to_prop(def, "", 0).ok().as_ref() != Some(&now) {
                props.push((k.clone(), now));
            }
        }
        if props != script.props {
            with(lua, |w| {
                w.scene.store_script_props(id, props);
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// Whether `file` (game-relative, as hot reload reports it) is the file of a script attached to objects: its
/// `on_reload` is then a callback of the instances, not a hook of the module (see [`refresh`]).
pub(crate) fn is_script_file(lua: &Lua, file: &str) -> bool {
    let Some(st) = shared(lua) else { return false };
    let paths: Vec<String> = st.borrow().classes.keys().cloned().collect();
    paths.iter().any(|p| crate::modules::game_file(lua, p).is_some_and(|f| f == file))
}

/// Hot reload of modules (ADR 0006): the scripts whose file is in `changed` (game-relative paths) are loaded again.
///
/// * A running instance **keeps its `self` table** (props, everything the script stored); it gets the new metatable,
///   the new callbacks, and the defaults of props that did not exist before. No `on_destroy` / `start` runs: the
///   object did not go away, only its code changed. Then its `on_reload(self, old)` runs, if the script has one: the
///   place to fix up the state of the instance. `old` is the module table as it was before the reload (`olds`: one
///   entry per reloaded file, by game-relative path). An error in it fails only that instance, like any callback.
/// * An instance that had failed (an error in a callback, or the script did not load) is made again from scratch
///   with the props of its component, and `start` runs: saving a fix gives the object another try.
/// * A script that does not load now keeps running with its previous code; the problem is added to `errors`.
pub(crate) fn refresh(lua: &Lua, changed: &[String], olds: &[(String, Table)], errors: &mut Vec<String>) -> LuaResult<()> {
    let Some(st) = shared(lua) else { return Ok(()) };
    let members = st.borrow().members.clone();
    let paths: Vec<String> =
        st.borrow().classes.keys().filter(|p| crate::modules::game_file(lua, p).is_some_and(|f| changed.contains(&f))).cloned().collect();
    for path in &paths {
        match load_class(lua, &members, path) {
            Ok(c) => {
                crate::convert::try_mut(&st, "object scripts")?.classes.insert(path.clone(), Ok(c));
            }
            Err(e) => {
                errors.push(e.clone());
                let mut s = crate::convert::try_mut(&st, "object scripts")?;
                if s.classes.get(path).is_some_and(|c| c.is_err()) {
                    s.classes.insert(path.clone(), Err(e));
                }
            }
        }
    }
    let mut again = Vec::new();
    let mut reloaded: Vec<(usize, Function, Table, Value)> = Vec::new();
    let count = st.borrow().instances.len();
    for n in 0..count {
        let (state, path, this) = {
            let s = st.borrow();
            let i = &s.instances[n];
            (i.state, i.path.clone(), i.this.clone())
        };
        let Some(Ok(class)) = st.borrow().classes.get(&path).cloned() else { continue };
        if !paths.contains(&path) {
            continue;
        }
        match (state, this) {
            (State::Running, Some(this)) => {
                this.set_metatable(Some(class.meta.clone()))?;
                for (k, v) in &class.props {
                    if this.raw_get::<Value>(k.as_str())?.is_nil() {
                        this.raw_set(k.as_str(), deep_copy(lua, v, 0)?)?;
                    }
                }
                if let Some(hook) = &class.on_reload {
                    let file = crate::modules::game_file(lua, &path);
                    let old = olds.iter().find(|(f, _)| Some(f) == file.as_ref()).map_or(Value::Nil, |(_, t)| Value::Table(t.clone()));
                    reloaded.push((n, hook.clone(), this.clone(), old));
                }
                crate::convert::try_mut(&st, "object scripts")?.instances[n].class = Some(class);
            }
            (State::Failed, _) => again.push(n),
            _ => {}
        }
    }
    // Every running instance has its new code now: tell them, in attach order (the indices are still valid: nothing
    // was removed yet).
    for (n, hook, this, old) in reloaded {
        call_cb(lua, &st, n, "on_reload", hook, (this, old));
    }
    let mut redo = Vec::new();
    {
        let mut s = crate::convert::try_mut(&st, "object scripts")?;
        for n in again {
            let (seq, id) = (s.instances[n].seq, s.instances[n].id);
            s.instances[n].state = State::Gone;
            s.failed = s.failed.saturating_sub(1);
            redo.push((seq, id));
        }
        s.compact();
    }
    for (seq, id) in redo {
        attach(lua, &st, seq, id)?;
    }
    let mut s = crate::convert::try_mut(&st, "object scripts")?;
    s.instances.sort_by_key(|i| i.seq);
    s.compact();
    Ok(())
}

/// Creates the instance of object `id` and runs its `start`.
fn attach(lua: &Lua, st: &SharedObjects, seq: u64, id: ObjectId) -> LuaResult<()> {
    let Some(script) = with(lua, |w| Ok(w.scene.get(id).and_then(|o| o.script().cloned())))? else { return Ok(()) };
    let path = script.path.clone();
    let members = st.borrow().members.clone();
    let class = {
        let cached = st.borrow().classes.get(&path).cloned();
        match cached {
            Some(c) => c,
            None => {
                let c = load_class(lua, &members, &path);
                crate::convert::try_mut(st, "object scripts")?.classes.insert(path.clone(), c.clone());
                c
            }
        }
    };
    let built = class.and_then(|class| make_this(lua, &members, &class, &path, id, &script).map(|this| (class, this)));
    let n = {
        let mut s = crate::convert::try_mut(st, "object scripts")?;
        let overrides = script.props.iter().map(|(k, _)| k.clone()).collect();
        s.instances.push(Instance { seq, id, path, state: State::Running, class: None, this: None, overrides });
        s.instances.len() - 1
    };
    crate::convert::try_mut(st, "object scripts")?.by_object.insert(id, n);
    match built {
        Err(e) => {
            fail_instance(lua, st, n, "loading", &e);
        }
        Ok((class, this)) => {
            {
                let mut s = crate::convert::try_mut(st, "object scripts")?;
                s.instances[n].class = Some(class.clone());
                s.instances[n].this = Some(this.clone());
            }
            if let Some(f) = &class.start {
                call_cb(lua, st, n, "start", f.clone(), this);
            }
        }
    }
    Ok(())
}

/// The script of instance `n` is gone (object destroyed, script detached or replaced): `on_destroy`, then forget it.
fn retire(lua: &Lua, st: &SharedObjects, n: usize) {
    let call = {
        let Ok(mut s) = st.try_borrow_mut() else {
            return;
        };
        let i = &mut s.instances[n];
        let was = i.state;
        i.state = State::Gone;
        let call = (was == State::Running).then(|| i.class.as_ref().and_then(|c| c.on_destroy.clone()).zip(i.this.clone())).flatten();
        if was == State::Failed {
            s.failed = s.failed.saturating_sub(1);
        }
        call
    };
    if let Some((f, this)) = call {
        call_cb(lua, st, n, "on_destroy", f, this);
    }
}

/// Runs the `fixed_update` / `update` / `late_update` of every running instance, in spawn order.
pub(crate) fn run_stage(lua: &Lua, stage: Stage, dt: f32) -> LuaResult<()> {
    let Some(st) = shared(lua) else { return Ok(()) };
    let world = lua.app_data_ref::<Shared>().ok_or_else(|| rt("spark: world is not attached"))?.0.clone();
    let mut n = 0;
    loop {
        let call = {
            let s = st.borrow();
            let Some(i) = s.instances.get(n) else { break };
            // A global or earlier object callback can unload a cell after sync. Leave retirement to
            // the next sync: calling update on a dead handle would fail the script and lose on_destroy.
            let w = world.try_borrow().map_err(|_| rt("spark: world is busy (nested call)"))?;
            let live = w.scene.script_epoch() == s.last_epoch || w.scene.contains(i.id);
            (i.state == State::Running && live).then(|| i.class.as_ref().and_then(|c| stage.pick(c)).cloned().zip(i.this.clone())).flatten()
        };
        if let Some((f, this)) = call {
            call_cb(lua, &st, n, stage.name(), f, (this, dt));
        }
        n += 1;
    }
    Ok(())
}

/// `on_collision(self, other, info)` of the object that collided (called for the start of a contact).
pub(crate) fn on_collision(lua: &Lua, me: ObjectId, other: ObjectId, info: &Table) -> LuaResult<()> {
    let Some(st) = shared(lua) else { return Ok(()) };
    let call = {
        let s = st.borrow();
        if s.instances.is_empty() {
            return Ok(());
        }
        s.by_object.get(&me).copied().and_then(|n| {
            let i = s.instances.get(n)?;
            (i.state == State::Running && i.id == me).then_some(())?;
            Some((n, i.class.as_ref()?.on_collision.clone()?, i.this.clone()?))
        })
    };
    if let Some((n, f, this)) = call {
        call_cb(lua, &st, n, "on_collision", f, (this, Obj(other), info.clone()));
    }
    Ok(())
}

/// The `self` table of the running script of an object, and its method `name`. `None`: no running script, or no
/// such method.
pub(crate) fn method(lua: &Lua, id: ObjectId, name: &str) -> LuaResult<Option<(Table, mlua::Function)>> {
    let Some(st) = shared(lua) else { return Ok(None) };
    let this = {
        let s = st.borrow();
        s.by_object.get(&id).copied().and_then(|n| {
            let i = s.instances.get(n)?;
            (i.state == State::Running && i.id == id).then_some(())?;
            i.this.clone()
        })
    };
    let Some(this) = this else { return Ok(None) };
    match this.get::<Value>(name)? {
        Value::Function(f) => Ok(Some((this, f))),
        _ => Ok(None),
    }
}

/// Adds each live member once. The visit order here does not affect callback order.
fn collect_branch(scene: &Scene, root: ObjectId, members: &mut HashSet<ObjectId>, mut visit: impl FnMut(ObjectId)) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if scene.contains(id) && members.insert(id) {
            visit(id);
            stack.extend(scene.children(id));
        }
    }
}

/// A parent may rescue a still-running child. Never let a retired script escape with its
/// object, or let an old level keep a node whose document id was already released.
pub(crate) fn reparent(lua: &Lua, id: ObjectId, parent: Option<ObjectId>) -> LuaResult<()> {
    with(lua, |w| {
        let Some(st) = shared(lua) else { return crate::types::set_parent(w, id, parent) };
        let mut s = try_mut(&st, "object scripts")?;
        if s.removals.is_empty() || w.scene.get(id).is_none_or(|o| o.parent() == parent) {
            return crate::types::set_parent(w, id, parent);
        }
        let mut leaving = Vec::new();
        for (index, removal) in s.removals.iter().enumerate() {
            // A helper group may have been spawned under a dying node in this very callback.
            let inside = |mut current: Option<ObjectId>| {
                while let Some(node) = current {
                    if removal.members.contains(&node) {
                        return true;
                    }
                    current = w.scene.get(node).and_then(|o| o.parent());
                }
                false
            };
            match (inside(Some(id)), inside(parent)) {
                (true, false) if !removal.replacing => leaving.push(index),
                (true, false) => return Err(rt("set_parent: cannot keep an old scene node during replacement")),
                (false, true) => return Err(rt("set_parent: cannot move an object under a node being destroyed")),
                _ => {}
            }
        }
        if leaving.is_empty() {
            return crate::types::set_parent(w, id, parent);
        }
        let mut branch = HashSet::new();
        collect_branch(&w.scene, id, &mut branch, |_| {});
        if branch.iter().any(|o| s.by_object.get(o).is_some_and(|&n| s.instances[n].state == State::Gone)) {
            return Err(rt("set_parent: the branch already started on_destroy; move it before destroying its parent"));
        }
        crate::types::set_parent(w, id, parent)?;
        for index in leaving {
            for member in &branch {
                s.removals[index].members.remove(member);
            }
        }
        Ok(())
    })
}

pub(crate) fn before_destroy(lua: &Lua, id: ObjectId) -> LuaResult<()> {
    before_removal(lua, &[id], false)
}

pub(crate) fn before_replace(lua: &Lua, roots: &[ObjectId]) -> LuaResult<()> {
    before_removal(lua, roots, true)
}

fn before_removal(lua: &Lua, roots: &[ObjectId], replacing: bool) -> LuaResult<()> {
    let Some(st) = shared(lua) else { return Ok(()) };
    if roots.is_empty() || st.borrow().instances.is_empty() {
        return Ok(());
    }
    let mut members = HashSet::new();
    let mut hits = Vec::new();
    with(lua, |w| {
        let s = st.borrow();
        for &root in roots {
            let start = hits.len();
            collect_branch(&w.scene, root, &mut members, |id| {
                if let Some(&n) = s.by_object.get(&id) {
                    hits.push(n);
                }
            });
            // Preserve root order, then attachment order within each root.
            hits[start..].sort_unstable();
        }
        Ok(())
    })?;
    st.borrow_mut().removals.push(Removal { members, replacing });
    for n in hits {
        let pending = {
            let s = st.borrow();
            s.removals.last().is_some_and(|r| r.members.contains(&s.instances[n].id))
        };
        if pending {
            retire(lua, &st, n);
        }
    }
    st.borrow_mut().removals.pop();
    Ok(())
}

/// What `obj.script` and the failure list show: the script path of an object.
pub(crate) fn script_path(lua: &Lua, id: ObjectId) -> LuaResult<Option<String>> {
    with(lua, |w| Ok(w.scene.get(id).ok_or_else(dead)?.script().map(|s| s.path.clone())))
}

/// `obj:attach_script(path, props?)`.
pub(crate) fn attach_script(lua: &Lua, id: ObjectId, path: String, props: Option<Table>) -> LuaResult<()> {
    if path.trim().is_empty() {
        return Err(rt("attach_script: the script path is empty (e.g. \"src/door.luau\")"));
    }
    let mut list = Vec::new();
    if let Some(t) = props {
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            let Value::String(k) = k else { return Err(rt("attach_script: prop names must be strings")) };
            let k = k.to_string_lossy();
            let p = lua_to_prop(&v, &format!("attach_script prop '{k}'"), 0)?;
            list.push((k, p));
        }
        list.sort_by(|a, b| a.0.cmp(&b.0));
    }
    with(lua, |w| if w.scene.set_script(id, Some(ScriptComponent { path, props: list })) { Ok(()) } else { Err(dead()) })
}

/// `obj:detach_script()`: the script gets `on_destroy` at the next sync point and stops.
pub(crate) fn detach_script(lua: &Lua, id: ObjectId) -> LuaResult<()> {
    with(lua, |w| if w.scene.set_script(id, None) { Ok(()) } else { Err(dead()) })
}

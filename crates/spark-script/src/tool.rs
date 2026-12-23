//! Luau states for tools that are not a game: extensions of the editor. A tool state has the values of the script API
//! (`vec3`, `vec2`, `Quat`, `Color`, `Curve`, `Gradient`, `Noise`, `data`) and nothing of the game: no objects, input,
//! sound or network. The host adds its own globals, seals the state and runs chunks in it.

use spark_core::clock::Instant;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use mlua::{Lua, MultiValue, Value};
use spark_core::{Color, Quat, Vec3, World};
use spark_reflect::Value as Prop;

use crate::convert::{LuaResult, Shared, rt};
use crate::types::LuaColor;

/// Memory one tool may use.
const MEMORY: usize = 256 * 1024 * 1024;

/// One sandboxed Luau state with a time limit on every call.
pub struct Tool {
    pub lua: Lua,
    deadline: Rc<Cell<Option<Instant>>>,
    limit: Duration,
}

impl Tool {
    /// A state whose data files are read from `root`. Add globals with [`Tool::lua`], then call [`Tool::seal`].
    pub fn new(root: &Path, limit: Duration) -> mlua::Result<Self> {
        let lua = Lua::new();
        lua.set_memory_limit(MEMORY)?;
        let deadline: Rc<Cell<Option<Instant>>> = Rc::default();
        let until = deadline.clone();
        lua.set_interrupt(move |_| {
            if until.get().is_some_and(|d| Instant::now() > d) {
                // As in a game, the deadline stays set, so a `pcall` around the loop cannot swallow the error.
                return Err(rt(format!("ran for more than {:.0} s without returning (infinite loop?)", limit.as_secs_f32())));
            }
            Ok(mlua::VmState::Continue)
        });
        let mut world = World::new();
        world.assets.root = root.to_owned();
        world.assets.confine = true;
        lua.set_app_data(Shared(Rc::new(RefCell::new(world))));
        let globals = lua.globals();
        crate::api::install_values(&lua, &globals)?;
        Ok(Self { lua, deadline, limit })
    }

    /// Makes every global read-only for the scripts that run next.
    pub fn seal(&self) -> mlua::Result<()> {
        crate::sandbox(&self.lua)
    }

    /// Runs a chunk named `name` (a path of the project).
    pub fn run(&self, source: &str, name: &str) -> Result<(), String> {
        self.guarded(|| crate::chunk(&self.lua, source).set_name(format!("@{name}")).exec())
    }

    /// Runs `f`, which calls into Luau, under the time limit. The error is one readable text with the place.
    pub fn guarded<R>(&self, f: impl FnOnce() -> mlua::Result<R>) -> Result<R, String> {
        // A call made inside another one shares its limit.
        let outer = self.deadline.get();
        if outer.is_none() {
            self.deadline.set(Some(Instant::now() + self.limit));
        }
        let result = f();
        self.deadline.set(outer);
        result.map_err(|e| crate::clean_error(&e.to_string()))
    }
}

/// A property value as a Luau value.
pub fn to_lua(lua: &Lua, v: &Prop) -> mlua::Result<Value> {
    match v {
        // An enum with fields (a mesh recipe) keeps them: `{ kind = "cube", size = 1 }`.
        Prop::Enum { variant, fields } if !fields.is_empty() => {
            let t = lua.create_table()?;
            t.set("kind", variant.as_str())?;
            for (k, v) in fields {
                t.set(k.as_str(), to_lua(lua, v)?)?;
            }
            Ok(Value::Table(t))
        }
        Prop::List(items) => {
            let t = lua.create_table()?;
            for item in items {
                t.push(to_lua(lua, item)?)?;
            }
            Ok(Value::Table(t))
        }
        Prop::Map(pairs) => {
            let t = lua.create_table()?;
            for (k, item) in pairs {
                t.set(k.as_str(), to_lua(lua, item)?)?;
            }
            Ok(Value::Table(t))
        }
        v => crate::object_scripts::prop_to_lua(lua, v),
    }
}

/// A Luau value as a property value. A table with a text `kind` is an enum with fields, as [`to_lua`] writes it.
pub fn from_lua(v: &Value, what: &str) -> mlua::Result<Prop> {
    fn enums(v: Prop) -> Prop {
        match v {
            Prop::Map(mut pairs) => {
                let kind = pairs.iter().position(|(k, v)| k == "kind" && matches!(v, Prop::Str(_)));
                let kind = kind.map(|at| pairs.remove(at).1);
                let pairs = pairs.into_iter().map(|(k, v)| (k, enums(v))).collect();
                match kind {
                    Some(Prop::Str(variant)) => Prop::Enum { variant, fields: pairs },
                    _ => Prop::Map(pairs),
                }
            }
            Prop::List(items) => Prop::List(items.into_iter().map(enums).collect()),
            v => v,
        }
    }
    if let Value::UserData(u) = v
        && u.is::<crate::values::LuaQuat>()
    {
        return Ok(degrees(crate::values::to_quat(v, what)?));
    }
    crate::object_scripts::lua_to_prop(v, what, 0).map(enums)
}

/// A turn as files store it: pitch, yaw and roll in degrees.
pub fn degrees(q: Quat) -> Prop {
    let e = crate::convert::euler(q);
    Prop::Vec3([e.x.to_degrees(), e.y.to_degrees(), e.z.to_degrees()])
}

pub fn vec3(v: &Value, what: &str) -> mlua::Result<Vec3> {
    crate::convert::to_vec3(v, what)
}

pub fn vector(v: Vec3) -> Value {
    Value::Vector(mlua::Vector::new(v.x, v.y, v.z))
}

/// A Quat, or Euler angles in radians.
pub fn quat(v: &Value, what: &str) -> mlua::Result<Quat> {
    crate::values::to_quat(v, what)
}

pub fn quat_value(lua: &Lua, q: Quat) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(crate::values::LuaQuat(q))?))
}

/// Euler angles in radians, as `object.rotation` gives them.
pub fn euler(q: Quat) -> Value {
    vector(crate::convert::euler(q))
}

pub fn color(v: &Value, what: &str) -> mlua::Result<Color> {
    crate::convert::to_color(v, what)
}

pub fn color_value(lua: &Lua, c: Color) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(LuaColor(c))?))
}

/// The error for a name that is not there, with the closest known one.
pub fn unknown(what: &str, name: &str, known: &[&str]) -> mlua::Error {
    let hint = crate::names::suggestion(name, known.iter().copied());
    rt(format!("{what} has no '{name}'{hint}"))
}

/// Checks the keys of an options table.
pub fn options(t: &mlua::Table, what: &str, known: &[&str]) -> LuaResult<()> {
    crate::convert::check_table_keys(t, what, known)
}

/// Text of any values, as `print` shows them.
pub fn text(values: MultiValue) -> String {
    values.iter().map(|v| v.to_string().unwrap_or_else(|_| v.type_name().to_owned())).collect::<Vec<_>>().join("  ")
}

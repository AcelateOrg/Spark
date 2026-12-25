//! Luau `native` global: functions of the game written in C, C++ or Rust (see `spark_core::native`, `spark_native`).

use std::rc::Rc;
use std::sync::Mutex;

use mlua::{Function, Lua, MultiValue, Table, Value};
use spark_core::native::{Libraries, file_name, folder};
use spark_core::{ObjectId, Quat, Vec3};
use spark_native::{Hit, Host, Library, Module, Transform};

use crate::convert::*;
use crate::modules::SharedModules;
use crate::types::Obj;

/// Name, content and library of what this program has loaded. The same file is started again, not loaded again: its
/// memory survives a restart of the game.
static LOADED: Mutex<Vec<(String, Vec<u8>, &'static Library)>> = Mutex::new(Vec::new());

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set("load", lua.create_function(load)?)?;
    t.set("platform", spark_core::native::platform())?;
    g.set("native", t)
}

fn load(lua: &Lua, name: String) -> LuaResult<Table> {
    let what = format!("native.load(\"{name}\")");
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(rt(format!("{what}: a name has only letters, digits, - and _")));
    }
    if crate::modules::caller(lua).starts_with("mods/") {
        return Err(rt(format!("{what}: a mod cannot load native code")));
    }
    let modules = lua.app_data_ref::<SharedModules>().ok_or_else(|| rt("native.load is not available here"))?.clone();
    let root = modules.borrow().root.clone();
    let fail = |e: String| rt(format!("{what}: {e}"));
    let libraries = crate::untimed(|| Libraries::read(&root)).map_err(fail)?;
    let file = file_name(&name);
    let Some(bytes) = libraries.bytes(&file) else {
        let there = libraries.names().collect::<Vec<_>>().join(", ");
        let there =
            if there.is_empty() { "the folder is empty; build it with `spark native build`".into() } else { format!("found {there}") };
        return Err(fail(format!("no '{}/{file}' ({there})", folder())));
    };
    if !libraries.trusted() {
        return Err(fail(
            "this native code was not built on this computer, and it could do anything a program can. If you trust where the \
             project comes from, run `spark native trust` in its folder"
                .into(),
        ));
    }
    let mut loaded = LOADED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let library = match loaded.iter().find(|(n, b, _)| *n == name && b == bytes) {
        Some((_, _, library)) => library,
        None => {
            let path = crate::untimed(|| libraries.unpack()).map_err(fail)?.join(&file);
            let library: &'static Library = Box::leak(Box::new(crate::untimed(|| spark_native::load_trusted(&path)).map_err(fail)?));
            loaded.push((name.clone(), bytes.to_vec(), library));
            let names: Vec<&str> = loaded.iter().map(|(n, ..)| n.as_str()).collect();
            let _ = spark_core::crash::note("native modules", Some(&names.join(", ")));
            library
        }
    };
    drop(loaded);
    let module = Rc::new(library.start().map_err(fail)?);
    // A library that was built again starts the game again.
    let path = root.join(folder()).join(&file);
    if let Some(time) = spark_core::vfs::modified(&path) {
        let mut m = crate::convert::try_mut(&modules, "modules")?;
        if !m.files.iter().any(|f| f.0 == path) {
            m.files.push((path, Some(time)));
        }
    }
    let t = lua.create_table()?;
    for (index, function) in module.functions().enumerate() {
        let (module, what) = (module.clone(), format!("{name}.{function}"));
        t.set(function, lua.create_function(move |lua, args: MultiValue| call(lua, &module, index, &what, args))?)?;
    }
    t.set_readonly(true);
    Ok(t)
}

/// What a script gave, for the module; functions are kept by number.
fn to_native(v: &Value, functions: &mut Vec<Function>) -> Result<spark_native::Value, String> {
    use spark_native::Value as N;
    Ok(match v {
        Value::Nil => N::Nil,
        Value::Boolean(b) => N::Bool(*b),
        Value::Integer(i) => N::Number(*i as f64),
        Value::Number(n) => N::Number(*n),
        Value::Vector(v) => N::Vector([v.x(), v.y(), v.z()]),
        Value::String(s) => N::Text(s.as_bytes().to_vec()),
        Value::Buffer(b) => N::Buffer(b.to_vec()),
        Value::Function(f) => {
            functions.push(f.clone());
            N::Function(functions.len() as u32 - 1)
        }
        Value::UserData(ud) if ud.is::<Obj>() => N::Object(ud.borrow::<Obj>().map_err(|e| e.to_string())?.0.to_bits()),
        Value::Table(_) => return Err("a table cannot be given to native code: give its values one by one, or a buffer".into()),
        v => return Err(format!("a {} cannot be given to native code", v.type_name())),
    })
}

fn to_script(lua: &Lua, v: spark_native::Value) -> LuaResult<Value> {
    use spark_native::Value as N;
    Ok(match v {
        N::Bool(b) => Value::Boolean(b),
        N::Number(n) => Value::Number(n),
        N::Vector(v) => Value::Vector(vv(v.into())),
        N::Text(t) => Value::String(lua.create_string(t)?),
        N::Buffer(b) => Value::Buffer(lua.create_buffer(b)?),
        N::Object(id) => Value::UserData(lua.create_userdata(Obj(ObjectId::from_bits(id)))?),
        N::Nil | N::Function(_) => Value::Nil,
    })
}

fn call(lua: &Lua, module: &Module, index: usize, what: &str, args: MultiValue) -> LuaResult<MultiValue> {
    let mut host = ScriptHost { lua, functions: Vec::new(), error: None };
    let mut values = Vec::with_capacity(args.len());
    let mut buffers = Vec::new();
    for (i, v) in args.iter().enumerate() {
        if let Value::Buffer(b) = v {
            if buffers.iter().any(|(_, other)| *other == b) {
                return Err(rt(format!("{what}: argument {}: the same buffer twice", i + 1)));
            }
            buffers.push((i, b));
        }
        values.push(to_native(v, &mut host.functions).map_err(|e| rt(format!("{what}: argument {}: {e}", i + 1)))?);
    }
    let out = module.call(index, &mut values, &mut host);
    if let Some(e) = host.error {
        return Err(e);
    }
    let out = out.map_err(|e| rt(format!("{what}: {e}")))?;
    for (i, buffer) in buffers {
        if let spark_native::Value::Buffer(bytes) = &values[i] {
            buffer.write_bytes(0, bytes);
        }
    }
    out.into_iter().map(|v| to_script(lua, v)).collect()
}

struct ScriptHost<'a> {
    lua: &'a Lua,
    functions: Vec<Function>,
    /// The error of a function of the script, as it was.
    error: Option<mlua::Error>,
}

impl Host for ScriptHost<'_> {
    fn invoke(&mut self, function: u32, args: Vec<spark_native::Value>) -> Result<spark_native::Value, String> {
        let f = self.functions.get(function as usize).cloned().ok_or("a function that is not an argument of this call")?;
        let result = args
            .into_iter()
            .map(|v| to_script(self.lua, v))
            .collect::<LuaResult<MultiValue>>()
            .and_then(|args| crate::debugger::call::<Value>(self.lua, &f, args));
        match result {
            // Functions a function returns are not kept.
            Ok(v) => to_native(&v, &mut Vec::new()),
            Err(e) => {
                let text = e.to_string();
                self.error = Some(e);
                Err(text)
            }
        }
    }

    fn transform(&mut self, object: u64) -> Option<Transform> {
        with(self.lua, |w| {
            Ok(w.scene.get(ObjectId::from_bits(object)).map(|o| Transform {
                position: o.transform.position.into(),
                rotation: o.transform.rotation.into(),
                scale: o.transform.scale.into(),
            }))
        })
        .ok()
        .flatten()
    }

    fn set_transform(&mut self, object: u64, t: &Transform) -> bool {
        with(self.lua, |w| {
            let Some(o) = w.scene.get_mut(ObjectId::from_bits(object)) else { return Ok(false) };
            o.transform.position = t.position.into();
            let rotation = Quat::from_array(t.rotation);
            o.transform.rotation = if rotation.length_squared() > 1e-12 { rotation.normalize() } else { Quat::IDENTITY };
            o.transform.scale = t.scale.into();
            Ok(true)
        })
        .unwrap_or(false)
    }

    fn raycast(&mut self, origin: [f32; 3], direction: [f32; 3], distance: f32) -> Option<Hit> {
        let along = Vec3::from(direction).try_normalize()?;
        let hit = with(self.lua, |w| Ok(w.physics().raycast(origin.into(), along, distance, None))).ok()??;
        Some(Hit { object: hit.object.to_bits(), point: hit.point.into(), normal: hit.normal.into(), distance: hit.distance })
    }

    fn time(&mut self) -> f64 {
        with(self.lua, |w| Ok(w.time.elapsed)).unwrap_or_default()
    }
}

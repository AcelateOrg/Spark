//! Luau `GpuBuffer` and `shader:run`: compute shaders.
//!
//! ```lua
//! local flock = GpuBuffer.new(10000)            -- 10000 x 4 numbers
//! local move = Shader.load("shaders/flock.wgsl") -- has `fn compute(...)`
//! move.buffer1 = flock
//! function update(dt) move.dt = dt; move:run(flock.count) end
//! ```

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::compute::{BufferId, ELEMENT, Reply, Run};
use spark_core::{ShaderId, ShaderKind};

use crate::convert::*;

#[derive(Clone, Copy, PartialEq)]
pub struct LuaGpuBuffer(pub BufferId);

pub(crate) fn to_buffer(v: &Value, what: &str) -> LuaResult<Option<BufferId>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        Value::UserData(ud) if ud.is::<LuaGpuBuffer>() => Ok(Some(ud.borrow::<LuaGpuBuffer>()?.0)),
        _ => Err(rt(format!("{what}: expected a GpuBuffer or nil, got {}", v.type_name()))),
    }
}

/// A Luau buffer as it is, or a flat list of numbers.
fn bytes_of(v: &Value, what: &str) -> LuaResult<Vec<u8>> {
    match v {
        Value::Buffer(b) => Ok(b.to_vec()),
        Value::Table(t) => {
            let mut out = Vec::with_capacity(t.raw_len() * 4);
            for (i, x) in t.sequence_values::<Value>().enumerate() {
                out.extend_from_slice(&to_num(&x?, &format!("{what}[{}]", i + 1))?.to_le_bytes());
            }
            Ok(out)
        }
        _ => Err(rt(format!("{what}: expected a list of numbers or a buffer, got {}", v.type_name()))),
    }
}

/// The first element, counted from 1 as everything in Luau.
fn first(v: Option<u32>, what: &str) -> LuaResult<usize> {
    match v.unwrap_or(1) {
        0 => Err(rt(format!("{what}: elements are counted from 1"))),
        n => Ok(n as usize - 1),
    }
}

impl UserData for LuaGpuBuffer {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("count", |lua, this| with(lua, |w| Ok(w.compute.len(this.0).unwrap_or(0))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("write", |lua, this, (values, at): (Value, Option<u32>)| {
            let bytes = bytes_of(&values, "GpuBuffer:write")?;
            let at = first(at, "GpuBuffer:write")?;
            with(lua, |w| w.compute.write(this.0, at, bytes).map_err(|e| rt(format!("GpuBuffer:write: {e}"))))
        });
        m.add_method("read", |lua, this, (at, count): (Option<u32>, Option<u32>)| {
            let at = first(at, "GpuBuffer:read")?;
            with(lua, |w| {
                let rest = w.compute.len(this.0).unwrap_or(0).saturating_sub(at);
                let count = count.map_or(rest, |c| c as usize);
                w.compute.read(this.0, at, count).map(LuaGpuRead).map_err(|e| rt(format!("GpuBuffer:read: {e}")))
            })
        });
        m.add_method("free", |lua, this, ()| with(lua, |w| Ok(w.compute.free(this.0))));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<Self>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| Ok(w.compute.len(this.0).map_or("GpuBuffer(freed)".into(), |n| format!("GpuBuffer({n})"))))
        });
    }
}

/// An answer on its way.
struct LuaGpuRead(Reply);

impl UserData for LuaGpuRead {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        let there = |r: &Reply| r.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        f.add_field_method_get("ready", |_, this| Ok(this.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()));
        f.add_field_method_get("data", move |lua, this| there(&this.0).map(|bytes| lua.create_buffer(bytes)).transpose());
    }
}

/// `shader:run(x, y, z)`.
pub(crate) fn run(lua: &Lua, id: ShaderId, size: [Option<u32>; 3]) -> LuaResult<()> {
    let size = size.map(|n| n.unwrap_or(1));
    if size.contains(&0) {
        return Ok(());
    }
    with(lua, |w| {
        let s = w.assets.shader(id).ok_or_else(|| rt("shader was unloaded"))?;
        if s.kind != ShaderKind::Compute {
            return Err(rt(format!("{}: run needs a compute shader (`fn compute`)", s.name)));
        }
        let groups: [u32; 3] = std::array::from_fn(|i| size[i].div_ceil(s.workgroup[i].max(1)));
        if groups.iter().any(|&g| g > 65535) {
            return Err(rt(format!("{}: {size:?} needs {groups:?} workgroups; the limit is 65535 along an axis", s.name)));
        }
        let used: Vec<BufferId> = s.buffers.iter().flatten().copied().collect();
        if used.iter().enumerate().any(|(i, b)| used[..i].contains(b)) {
            return Err(rt(format!("{}: the same GpuBuffer is set twice; a compute shader needs a different one in every place", s.name)));
        }
        if s.output.is_some() && s.textures.contains(&s.output) {
            return Err(rt(format!("{}: a texture cannot be read and be the output of the same run; use two in turns", s.name)));
        }
        let run = Run {
            shader: id,
            params: s.values.clone(),
            size,
            groups,
            buffers: s.buffers,
            textures: s.textures,
            output: s.output,
            time: w.time.elapsed as f32,
            delta: w.time.dt,
            frame: w.time.frame as u32,
        };
        w.compute.run(run);
        Ok(())
    })
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "new",
        lua.create_function(|lua, count: Value| {
            let (count, values) = match &count {
                Value::Table(_) | Value::Buffer(_) => {
                    let bytes = bytes_of(&count, "GpuBuffer.new")?;
                    (bytes.len().div_ceil(ELEMENT), Some(bytes))
                }
                v => (to_num(v, "GpuBuffer.new")?.max(0.0) as usize, None),
            };
            with(lua, |w| {
                let id = w.compute.add(count).map_err(|e| rt(format!("GpuBuffer.new: {e}")))?;
                if let Some(bytes) = values {
                    w.compute.write(id, 0, bytes).map_err(|e| rt(format!("GpuBuffer.new: {e}")))?;
                }
                Ok(LuaGpuBuffer(id))
            })
        })?,
    )?;
    g.set("GpuBuffer", t)
}

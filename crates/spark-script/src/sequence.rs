//! Luau: `obj:sequence()`, the player of an object's `sequence` component.

use mlua::prelude::*;
use mlua::{MultiValue, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::sequence::{self, Sequence};
use spark_core::{ObjectId, World};
use spark_reflect::Reflect;

use crate::convert::{Num, dead, non_negative, rt, with};
use crate::runtime;
use crate::types::Obj;

/// The object whose sequence it plays.
#[derive(Clone, Copy)]
struct LuaSequence(ObjectId);

impl LuaSequence {
    fn read<R>(self, lua: &Lua, f: impl FnOnce(&World, &Sequence) -> R) -> LuaResult<R> {
        with(lua, |w| w.scene.get(self.0).and_then(|o| o.sequence.as_ref()).map(|s| f(w, s)).ok_or_else(gone))
    }

    fn write(self, lua: &Lua, f: impl FnOnce(&mut Sequence)) -> LuaResult<()> {
        with(lua, |w| w.scene.get_mut(self.0).and_then(|o| o.sequence.as_mut()).map(f).ok_or_else(gone))
    }
}

fn gone() -> LuaError {
    rt("sequence: the object has none any more")
}

impl UserData for LuaSequence {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(w.sequences.playing(this.0))));
        f.add_field_method_get("time", |lua, this| with(lua, |w| Ok(w.sequences.time(this.0))));
        f.add_field_method_get("duration", |lua, this| this.read(lua, |_, s| s.length()));
        f.add_field_method_get("speed", |lua, this| this.read(lua, |_, s| s.speed));
        f.add_field_method_set("speed", |lua, this, Num(v): Num| {
            let v = non_negative(v, "sequence: speed")?;
            this.write(lua, |s| s.speed = v)
        });
        f.add_field_method_get("looping", |lua, this| this.read(lua, |_, s| s.looping));
        f.add_field_method_set("looping", |lua, this, on: bool| this.write(lua, |s| s.looping = on));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("play", |lua, this, ()| with(lua, |w| if sequence::play(w, this.0) { Ok(()) } else { Err(gone()) }));
        m.add_method("pause", |lua, this, ()| {
            with(lua, |w| {
                sequence::pause(w, this.0);
                Ok(())
            })
        });
        m.add_method("stop", |lua, this, ()| {
            with(lua, |w| {
                sequence::stop(w, this.0);
                Ok(())
            })
        });
        m.add_method("seek", |lua, this, Num(time): Num| {
            let time = non_negative(time, "sequence: seek")?;
            with(lua, |w| if sequence::seek(w, this.0, time) { Ok(()) } else { Err(gone()) })
        });
    }
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("sequence", |lua: &Lua, this, spec: Option<LuaTable>| {
        let made = match spec {
            Some(t) => {
                let value = crate::object_scripts::lua_to_prop(&Value::Table(t), "sequence", 0)?;
                let s = Sequence::from_value(&value).map_err(|e| rt(format!("sequence: {e}")))?;
                s.check().map_err(|(path, expected)| rt(format!("sequence: {path}: expected {expected}")))?;
                Some(s)
            }
            None => None,
        };
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            if let Some(s) = made {
                sequence::stop(w, this.0);
                let playing = s.autoplay;
                w.scene[this.0].sequence = Some(s);
                if playing {
                    sequence::play(w, this.0);
                }
            } else if w.scene[this.0].sequence.is_none() {
                return Err(rt("sequence: the object has none (obj:sequence({ tracks = ... }) adds one)"));
            }
            Ok(LuaSequence(this.0))
        })
    });
}

/// Tells the scripts about the event cues that passed and the sequences that ended.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    for e in with(lua, |w| Ok(std::mem::take(&mut w.sequences.events)))? {
        if !with(lua, |w| Ok(w.scene.contains(e.object)))? {
            continue;
        }
        match e.event {
            Some((name, text)) => {
                let text = Value::String(lua.create_string(&text)?);
                let object = Value::UserData(lua.create_userdata(Obj(e.object))?);
                runtime::emit(lua, &name, MultiValue::from_vec(vec![text, object]))?;
            }
            None => {
                runtime::emit(lua, &runtime::object_event("sequence_finished", e.object), MultiValue::new())?;
            }
        }
    }
    Ok(())
}

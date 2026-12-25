//! Luau: `sound.music`, music of sections and layers, and `obj:sound()`, the sound of an object.

use mlua::{Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::audio::{MusicId, MusicLayer, MusicSection, SoundEmitter, When, emitter};
use spark_reflect::Reflect;

use crate::audio::{LuaSound, bus_of, fade_of};
use crate::convert::*;
use crate::runtime;
use crate::types::Obj;

#[derive(Clone, Copy)]
struct LuaMusic(MusicId);

fn stopped() -> mlua::Error {
    rt("music: it was stopped")
}

impl UserData for LuaMusic {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("section", |lua, this| {
            with(lua, |w| w.audio().music_status(this.0).map(|s| s.0.to_string()).ok_or_else(stopped))
        });
        f.add_field_method_get("bar", |lua, this| with(lua, |w| w.audio().music_status(this.0).map(|s| s.1).ok_or_else(stopped)));
        f.add_field_method_get("beat", |lua, this| with(lua, |w| w.audio().music_status(this.0).map(|s| s.2).ok_or_else(stopped)));
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(w.audio().music_status(this.0).is_some_and(|s| s.3))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("go", |lua, this, (section, opts): (String, Option<Table>)| {
            let (mut when, mut fade, mut stinger) = (When::Bar, 0.0, None);
            for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
                let (k, v) = pair?;
                let what = format!("music:go option '{k}'");
                match k.as_str() {
                    "at" => {
                        when = match v.as_string().map(|s| s.to_string_lossy()).as_deref() {
                            Some("now") => When::Now,
                            Some("beat") => When::Beat,
                            Some("bar") => When::Bar,
                            Some("end") => When::End,
                            _ => return Err(rt(format!("{what}: expected \"now\", \"beat\", \"bar\" or \"end\""))),
                        }
                    }
                    "fade" => fade = non_negative(to_num(&v, &what)?, &what)?,
                    "stinger" => stinger = Some(file(lua, &v, &what)?),
                    _ => return Err(rt(format!("unknown {what} (allowed: at, fade, stinger)"))),
                }
            }
            with(lua, |w| w.audio_mut().music_go(this.0, &section, when, fade, stinger).map_err(rt))
        });
        m.add_method("layer", |lua, this, (name, Num(volume), ONum(fade)): (String, Num, ONum)| {
            let volume = non_negative(volume, "music:layer")?;
            with(lua, |w| w.audio_mut().music_layer(this.0, &name, volume, fade_of(fade)?).map_err(rt))
        });
        m.add_method("set_volume", |lua, this, (Num(volume), ONum(fade)): (Num, ONum)| {
            let volume = non_negative(volume, "music:set_volume")?;
            with(lua, |w| if w.audio_mut().music_volume(this.0, volume, fade_of(fade)?) { Ok(()) } else { Err(stopped()) })
        });
        for (name, paused) in [("pause", true), ("resume", false)] {
            m.add_method(name, move |lua, this, ONum(fade): ONum| {
                with(lua, |w| if w.audio_mut().pause_music(this.0, paused, fade_of(fade)?) { Ok(()) } else { Err(stopped()) })
            });
        }
        m.add_method("stop", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().stop_music(this.0, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaMusic>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Music#{}", this.0.0)));
    }
}

/// The full path of a sound file of the project.
fn file(lua: &Lua, v: &Value, what: &str) -> LuaResult<std::path::PathBuf> {
    let Value::String(path) = v else { return Err(rt(format!("{what}: expected the path of a sound"))) };
    let path = path.to_str()?;
    with(lua, |w| {
        let full = w.assets.resolve(&path).map_err(|e| rt(format!("{what}: {e}")))?;
        if spark_core::vfs::is_file(&full) { Ok(full) } else { Err(rt(format!("{what}: file not found: '{}'", &*path))) }
    })
}

fn whole(v: &Value, what: &str) -> LuaResult<u32> {
    let n = to_num(v, what)?;
    if n.fract() == 0.0 && (1.0..=10_000.0).contains(&n) {
        Ok(n as u32)
    } else {
        Err(rt(format!("{what}: expected a whole number from 1")))
    }
}

const SECTION_KEYS: &str = "name, layers, tempo, beats, bars, looping, next";

fn section(lua: &Lua, t: &Table, what: &str) -> LuaResult<MusicSection> {
    let mut s = MusicSection { name: String::new(), layers: Vec::new(), tempo: 120.0, beats: 4, bars: None, looped: true, next: None };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("{what}.{k}");
        let text = || v.as_string().map(|s| s.to_string_lossy()).ok_or_else(|| rt(format!("{what}: expected the name of a section")));
        match k.as_str() {
            "name" => s.name = text()?,
            "next" => {
                s.next = Some(text()?);
                s.looped = false;
            }
            "tempo" => s.tempo = positive(to_num(&v, &what)?, &what)?,
            "beats" => s.beats = whole(&v, &what)?,
            "bars" => s.bars = Some(whole(&v, &what)?),
            "looping" => {}
            "layers" => {
                let Value::Table(layers) = &v else { return Err(rt(format!("{what}: expected {{ name = path }}"))) };
                for pair in layers.pairs::<Value, Value>() {
                    let (name, spec) = pair?;
                    let Value::String(name) = name else { return Err(rt(format!("{what}: a layer needs a name: {{ drums = path }}"))) };
                    let name = name.to_string_lossy();
                    let what = format!("{what}.{name}");
                    let (path, volume) = match &spec {
                        Value::Table(t) => {
                            (t.get::<Value>("path")?, t.get::<Option<f32>>("volume")?.map_or(Ok(1.0), |v| non_negative(v, &what))?)
                        }
                        v => (v.clone(), 1.0),
                    };
                    s.layers.push(MusicLayer { path: file(lua, &path, &what)?, name, volume });
                }
                s.layers.sort_by(|a, b| a.name.cmp(&b.name));
            }
            _ => return Err(rt(format!("{what}: unknown (allowed: {SECTION_KEYS})"))),
        }
    }
    if let Some(looped) = t.get::<Option<bool>>("looping")? {
        s.looped = looped;
    }
    Ok(s)
}

pub(crate) fn music(lua: &Lua, opts: Table) -> LuaResult<Value> {
    let (mut bus, mut volume, mut fade, mut sections) = (None, 1.0, 0.0, Vec::new());
    for pair in opts.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("sound.music option '{k}'");
        match k.as_str() {
            "bus" => bus = Some(bus_of(lua, &v, &what)?),
            "volume" => volume = non_negative(to_num(&v, &what)?, &what)?,
            "fade_in" => fade = non_negative(to_num(&v, &what)?, &what)?,
            "sections" => {
                let Value::Table(list) = &v else { return Err(rt(format!("{what}: expected a list of sections"))) };
                for (i, t) in list.clone().sequence_values::<Table>().enumerate() {
                    sections.push(section(lua, &t?, &format!("sound.music: sections[{}]", i + 1))?);
                }
            }
            _ => return Err(rt(format!("unknown {what} (allowed: sections, bus, volume, fade_in)"))),
        }
    }
    let id = with(lua, |w| w.audio_mut().music(sections, bus, volume, fade).map_err(rt))?;
    Ok(Value::UserData(lua.create_userdata(LuaMusic(id))?))
}

/// Tells the scripts about the beats of the music.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    for b in with(lua, |w| Ok(w.audio_mut().take_beats()))? {
        let music = Value::UserData(lua.create_userdata(LuaMusic(b.music))?);
        let args = vec![music, Value::Number(b.bar.into()), Value::Number(b.beat.into())];
        runtime::emit(lua, "music_beat", MultiValue::from_vec(args))?;
    }
    Ok(())
}

/// What `obj:sound()` returns.
#[derive(Clone, Copy)]
struct LuaEmitter(spark_core::ObjectId);

impl UserData for LuaEmitter {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(emitter::playing(w, this.0).is_some())));
        f.add_field_method_get("voice", |lua, this| with(lua, |w| Ok(emitter::playing(w, this.0).map(LuaSound))));
        for name in ["volume", "pitch"] {
            f.add_field_method_get(name, move |lua, this| {
                with(lua, |w| {
                    let e = w.scene.get(this.0).and_then(|o| o.sound.as_ref()).ok_or_else(dead)?;
                    Ok(if name == "volume" { e.volume } else { e.pitch })
                })
            });
            f.add_field_method_set(name, move |lua, this, Num(v): Num| {
                let what = format!("obj:sound().{name}");
                let v = if name == "volume" { non_negative(v, &what)? } else { positive(v, &what)? };
                with(lua, |w| {
                    if !w.scene.contains(this.0) {
                        return Err(dead());
                    }
                    let e = w.scene[this.0].sound.as_mut().ok_or_else(|| rt("the object has no sound"))?;
                    *(if name == "volume" { &mut e.volume } else { &mut e.pitch }) = v;
                    Ok(())
                })
            });
        }
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("play", |lua, this, ()| with(lua, |w| emitter::play(w, this.0).map_err(|e| rt(format!("sound: {e}")))));
        m.add_method("stop", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                emitter::stop(w, this.0, fade_of(fade)?);
                Ok(())
            })
        });
    }
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("sound", |lua: &Lua, this, spec: Option<Value>| {
        let made = match spec {
            Some(Value::String(name)) => Some(SoundEmitter { sound: name.to_string_lossy(), ..Default::default() }),
            Some(v @ Value::Table(_)) => {
                let value = crate::object_scripts::lua_to_prop(&v, "sound", 0)?;
                Some(SoundEmitter::from_value(&value).map_err(|e| rt(format!("sound: {e}")))?)
            }
            Some(_) => return Err(rt("sound: expected a path, the name of a sound, or a table")),
            None => None,
        };
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            if made.is_some() {
                w.scene[this.0].sound = made;
            } else if w.scene[this.0].sound.is_none() {
                return Err(rt("sound: the object has none (obj:sound({ sound = ... }) adds one)"));
            }
            Ok(LuaEmitter(this.0))
        })
    });
}

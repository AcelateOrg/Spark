//! Sound for scripts: `sound.play(path, opts)`, handles, mixer buses, master volume.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::{BusEffects, BusId, PlayParams, PlaylistId, ReverbPreset, ReverbZoneId, SoundId, SoundSource};

use crate::convert::*;

/// Handle returned by `sound.play`.
#[derive(Clone, Copy)]
pub(crate) struct LuaSound(pub SoundId);

#[derive(Clone, Copy)]
struct LuaPlaylist(PlaylistId);

impl UserData for LuaPlaylist {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("index", |lua, this| {
            with(lua, |w| w.audio().playlist_status(this.0).map(|(index, _)| index + 1).ok_or_else(|| rt("playlist no longer exists")))
        });
        f.add_field_method_get("playing", |lua, this| {
            with(lua, |w| w.audio().playlist_status(this.0).map(|(_, playing)| playing).ok_or_else(|| rt("playlist no longer exists")))
        });
        f.add_field_method_get("paused", |lua, this| {
            with(lua, |w| w.audio().playlist_paused(this.0).ok_or_else(|| rt("playlist no longer exists")))
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("stop", |lua, this, ONum(fade): ONum| {
            with(lua, |w| if w.audio_mut().stop_playlist(this.0, fade_of(fade)?) { Ok(()) } else { Err(rt("playlist no longer exists")) })
        });
        m.add_method("play", |lua, this, ()| {
            with(lua, |w| if w.audio_mut().play_playlist(this.0) { Ok(()) } else { Err(rt("playlist no longer exists")) })
        });
        m.add_method("next", |lua, this, ()| {
            with(lua, |w| if w.audio_mut().next_playlist_track(this.0) { Ok(()) } else { Err(rt("playlist no longer exists")) })
        });
        m.add_method("pause", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                if w.audio_mut().pause_playlist(this.0, true, fade_of(fade)?) { Ok(()) } else { Err(rt("playlist no longer exists")) }
            })
        });
        m.add_method("resume", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                if w.audio_mut().pause_playlist(this.0, false, fade_of(fade)?) { Ok(()) } else { Err(rt("playlist no longer exists")) }
            })
        });
        m.add_method("destroy", |lua, this, ONum(fade): ONum| {
            with(lua, |w| if w.audio_mut().remove_playlist(this.0, fade_of(fade)?) { Ok(()) } else { Err(rt("playlist no longer exists")) })
        });
    }
}

impl UserData for LuaSound {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("id", |_, this| Ok(this.0.0));
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(w.audio().is_playing(this.0))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("stop", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().stop(this.0, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("set_volume", |lua, this, (Num(v), ONum(fade)): (Num, ONum)| {
            with(lua, |w| {
                w.audio_mut().set_volume(this.0, non_negative(v, "sound:set_volume")?, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("set_pitch", |lua, this, (Num(v), ONum(fade)): (Num, ONum)| {
            with(lua, |w| {
                w.audio_mut().set_pitch(this.0, positive(v, "sound:set_pitch")?, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("set_pan", |lua, this, Num(v): Num| {
            with(lua, |w| {
                w.audio_mut().set_pan(this.0, pan(v, "sound:set_pan")?);
                Ok(())
            })
        });
        m.add_method("set_position", |lua, this, v: Value| {
            let src = to_source(&v, "sound:set_position")?;
            with(lua, |w| {
                // No device: every sound call is a no-op (the docs say so), even after the frame that played it.
                if !w.audio().has_backend() {
                    return Ok(());
                }
                if !w.audio().is_spatial(this.0) {
                    return Err(rt("sound:set_position: only for 3D sounds (play with { at = position_or_object })"));
                }
                w.audio_mut().set_source(this.0, src);
                Ok(())
            })
        });
        for (name, paused) in [("pause", true), ("resume", false)] {
            m.add_method(name, move |lua, this, ONum(fade): ONum| {
                with(lua, |w| {
                    w.audio_mut().pause(this.0, paused, fade_of(fade)?);
                    Ok(())
                })
            });
        }
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Sound#{}", this.0.0)));
    }
}

/// Handle returned by `sound.reverb_zone({ min, max, ... })`.
#[derive(Clone, Copy)]
pub(crate) struct LuaReverbZone(ReverbZoneId);

impl UserData for LuaReverbZone {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("mix", |lua, this| {
            with(lua, |w| w.audio().reverb_zone_mix(this.0).ok_or_else(|| rt("reverb zone no longer exists")))
        });
        f.add_field_method_set("mix", |lua, this, Num(v): Num| {
            let mix = v.clamp(0.0, 1.0);
            with(lua, |w| {
                w.audio_mut().set_reverb_zone_mix(this.0, mix);
                Ok(())
            })
        });
        f.add_field_method_get("preset", |lua, this| {
            with(lua, |w| {
                w.audio().reverb_zone_preset(this.0).map(|preset| preset.code()).ok_or_else(|| rt("reverb zone no longer exists"))
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| {
            with(lua, |w| if w.audio_mut().remove_reverb_zone(this.0) { Ok(()) } else { Err(rt("reverb zone no longer exists")) })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("ReverbZone#{}", this.0.0)));
    }
}

/// Handle returned by `sound.bus(name)`.
#[derive(Clone)]
pub(crate) struct LuaBus(pub BusId, pub String);

impl UserData for LuaBus {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("name", |_, this| Ok(this.1.clone()));
        f.add_field_method_get("volume", |lua, this| with(lua, |w| Ok(w.audio().bus_volume(this.0))));
        f.add_field_method_set("volume", |lua, this, Num(v): Num| {
            with(lua, |w| {
                w.audio_mut().set_bus_volume(this.0, non_negative(v, "bus.volume")?, 0.0);
                Ok(())
            })
        });
        f.add_field_method_get("paused", |lua, this| with(lua, |w| Ok(w.audio().bus_paused(this.0))));
        f.add_field_method_set("paused", |lua, this, v: bool| {
            with(lua, |w| {
                w.audio_mut().pause_bus(this.0, v, 0.0);
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("effects", |lua, this, (opts, ONum(fade)): (Table, ONum)| {
            let mut e: BusEffects = with(lua, |w| Ok(w.audio().bus_effects(this.0)))?;
            for pair in opts.pairs::<String, Value>() {
                let (k, v) = pair?;
                let what = format!("bus effect '{k}'");
                match (k.as_str(), &v) {
                    ("lowpass", Value::Boolean(false)) => e.lowpass = BusEffects::default().lowpass,
                    ("lowpass", v) => e.lowpass = positive(to_num(v, &what)?, &what)?,
                    ("reverb", v) => e.reverb = non_negative(to_num(v, &what)?, &what)?,
                    ("room", v) => e.room = non_negative(to_num(v, &what)?, &what)?,
                    ("compressor_threshold", v) => e.compressor_threshold = to_num(v, &what)?,
                    ("compressor_ratio", v) => e.compressor_ratio = positive(to_num(v, &what)?, &what)?,
                    ("compressor_attack", v) => e.compressor_attack = positive(to_num(v, &what)?, &what)?,
                    ("compressor_release", v) => e.compressor_release = positive(to_num(v, &what)?, &what)?,
                    ("compressor_makeup", v) => e.compressor_makeup = to_num(v, &what)?,
                    ("eq_low", v) => e.eq_low = to_num(v, &what)?,
                    ("eq_mid", v) => e.eq_mid = to_num(v, &what)?,
                    ("eq_high", v) => e.eq_high = to_num(v, &what)?,
                    ("eq_low_frequency", v) => e.eq_low_frequency = positive(to_num(v, &what)?, &what)?,
                    ("eq_mid_frequency", v) => e.eq_mid_frequency = positive(to_num(v, &what)?, &what)?,
                    ("eq_high_frequency", v) => e.eq_high_frequency = positive(to_num(v, &what)?, &what)?,
                    ("eq_mid_q", v) => e.eq_mid_q = positive(to_num(v, &what)?, &what)?,
                    ("delay_time", v) => e.delay_time = positive(to_num(v, &what)?, &what)?,
                    ("delay_feedback", v) => e.delay_feedback = non_negative(to_num(v, &what)?, &what)?,
                    ("delay_mix", v) => e.delay_mix = non_negative(to_num(v, &what)?, &what)?,
                    _ => return Err(rt(format!("unknown {what} (allowed: lowpass, reverb, room, compressor_threshold, compressor_ratio, compressor_attack, compressor_release, compressor_makeup, eq_low, eq_mid, eq_high, eq_low_frequency, eq_mid_frequency, eq_high_frequency, eq_mid_q, delay_time, delay_feedback, delay_mix)"))),
                }
            }
            with(lua, |w| {
                w.audio_mut().set_bus_effects(this.0, e, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("set_volume", |lua, this, (Num(v), ONum(fade)): (Num, ONum)| {
            with(lua, |w| {
                w.audio_mut().set_bus_volume(this.0, non_negative(v, "bus:set_volume")?, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("stop", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().stop_bus(this.0, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("pause", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().pause_bus(this.0, true, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_method("resume", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().pause_bus(this.0, false, fade_of(fade)?);
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Bus({})", this.1)));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaBus>| Ok(this.0 == other.0));
    }
}

fn bus_of(lua: &Lua, v: &Value, what: &str) -> LuaResult<BusId> {
    match v {
        Value::UserData(ud) if ud.is::<LuaBus>() => Ok(ud.borrow::<LuaBus>()?.0),
        Value::String(s) => {
            let name = s.to_str()?.trim().to_string();
            if name.is_empty() {
                return Err(rt(format!("{what}: bus name is empty")));
            }
            with(lua, |w| {
                // A name one letter away from a bus that exists is a typo, not a new bus that nobody listens to.
                let names: Vec<String> = w.audio().bus_names().iter().map(|n| n.to_string()).collect();
                if !names.contains(&name)
                    && let Some(near) = spark_core::names::closest(&name, names.iter().map(String::as_str))
                {
                    return Err(rt(format!("{what}: no bus '{name}' (did you mean '{near}'?); buses: {}", names.join(", "))));
                }
                Ok(w.audio_mut().bus(&name))
            })
        }
        _ => Err(rt(format!("{what}: expected a bus name like \"music\" or sound.bus(...)"))),
    }
}

/// A fade time: missing is none, negative is an error.
fn fade_of(fade: Option<f32>) -> LuaResult<f32> {
    non_negative(fade.unwrap_or(0.0), "fade")
}

/// Stereo position: -1 (left) .. 1 (right).
fn pan(v: f32, what: &str) -> LuaResult<f32> {
    if (-1.0..=1.0).contains(&v) { Ok(v) } else { Err(rt(format!("{what}: pan is -1 (left) .. 1 (right), got {v}"))) }
}

const PLAY_KEYS: &str = "volume, pitch, pan, loop, fade_in, at, range, occlusion, doppler, bus, hrtf";

fn to_source(v: &Value, what: &str) -> LuaResult<SoundSource> {
    match v {
        Value::UserData(ud) if ud.is::<crate::types::Obj>() => Ok(SoundSource::Object(ud.borrow::<crate::types::Obj>()?.0)),
        _ => Ok(SoundSource::Point(to_vec3(v, what).map_err(|_| rt(format!("{what}: expected a position vec3(...) or an Object")))?)),
    }
}

struct Spatial {
    at: Option<SoundSource>,
    range: f32,
    occlusion: bool,
    doppler: bool,
}

fn params(lua: &Lua, opts: Option<Table>) -> LuaResult<(PlayParams, Spatial)> {
    let mut p = PlayParams::default();
    let mut s = Spatial { at: None, range: 20.0, occlusion: false, doppler: false };
    let Some(t) = opts else { return Ok((p, s)) };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("sound.play option '{k}'");
        match k.as_str() {
            "volume" => p.volume = non_negative(to_num(&v, &what)?, &what)?,
            "pitch" => p.pitch = positive(to_num(&v, &what)?, &what)?,
            "pan" => p.pan = pan(to_num(&v, &what)?, &what)?,
            "loop" => p.looped = to_bool(&v, &what)?,
            "fade_in" => p.fade_in = non_negative(to_num(&v, &what)?, &what)?,
            "at" => s.at = Some(to_source(&v, &what)?),
            "range" => s.range = positive(to_num(&v, &what)?, &what)?,
            "occlusion" => s.occlusion = to_bool(&v, &what)?,
            "doppler" => s.doppler = to_bool(&v, &what)?,
            "hrtf" => p.hrtf = to_bool(&v, &what)?,
            "bus" => p.bus = Some(bus_of(lua, &v, &what)?),
            _ => return Err(rt(format!("unknown {what} (allowed: {PLAY_KEYS})"))),
        }
    }
    if p.hrtf && s.at.is_none() {
        return Err(rt("sound.play: hrtf needs a positional source in 'at'"));
    }
    // The flags only mean something for a positional sound, and the backend builds the occlusion filter when
    // the sound is queued, so they have to be on the Play command too.
    p.occlusion = s.at.is_some() && s.occlusion;
    p.doppler = s.at.is_some() && s.doppler;
    Ok((p, s))
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let sound = lua.create_table()?;
    sound.set(
        "playlist",
        lua.create_function(|lua, (tracks, opts): (Table, Option<Table>)| {
            let paths = tracks.sequence_values::<String>().collect::<LuaResult<Vec<_>>>()?;
            if paths.is_empty() || paths.len() > 4096 {
                return Err(rt("sound.playlist: provide 1 to 4096 tracks"));
            }
            let mut p = PlayParams::default();
            let mut crossfade = 0.0;
            let mut repeat = false;
            for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
                let (key, value) = pair?;
                let what = format!("sound.playlist option '{key}'");
                match key.as_str() {
                    "volume" => p.volume = non_negative(to_num(&value, &what)?, &what)?,
                    "pitch" => p.pitch = positive(to_num(&value, &what)?, &what)?,
                    "bus" => p.bus = Some(bus_of(lua, &value, &what)?),
                    "crossfade" => crossfade = non_negative(to_num(&value, &what)?, &what)?.min(3600.0),
                    "repeat" | "looped" => repeat = to_bool(&value, &what)?,
                    _ => return Err(rt(format!("{what}: unknown option (allowed: volume, pitch, bus, crossfade, looped)"))),
                }
            }
            with(lua, |w| {
                let mut resolved = Vec::with_capacity(paths.len());
                for path in &paths {
                    let full = w.assets.resolve(path).map_err(|e| rt(format!("sound.playlist: {e}")))?;
                    if !spark_core::vfs::is_file(&full) {
                        return Err(rt(format!("sound.playlist: file not found: '{path}'")));
                    }
                    resolved.push(full);
                }
                w.audio_mut().playlist(resolved, p, crossfade, repeat).map(LuaPlaylist).map_err(rt)
            })
        })?,
    )?;
    sound.set(
        "play",
        lua.create_function(|lua, (path, opts): (String, Option<Table>)| {
            let (p, s) = params(lua, opts)?;
            with(lua, |w| {
                let full = w.assets.resolve(&path).map_err(|e| rt(format!("sound.play: {e}")))?;
                if !spark_core::vfs::is_file(&full) {
                    return Err(rt(format!("sound.play: file not found: '{path}' (looked at {})", full.display())));
                }
                Ok(LuaSound(match s.at {
                    Some(src) => {
                        // The object may be destroyed before the sound starts.
                        let at = match src {
                            SoundSource::Object(o) if !w.scene.contains(o) => return Err(dead()),
                            SoundSource::Object(o) => w.scene.world_position(o),
                            SoundSource::Point(p) => p,
                        };
                        let id = w.audio_mut().play_at(full, p, src, s.range);
                        w.audio_mut().note_position(id, at);
                        w.audio_mut().set_occlusion(id, s.occlusion);
                        id
                    }
                    None => w.audio_mut().play(full, p),
                }))
            })
        })?,
    )?;
    sound.set(
        "reverb_zone",
        lua.create_function(|lua, opts: Table| {
            let mut min = None;
            let mut max = None;
            let mut preset = ReverbPreset::Room;
            let mut mix = 1.0;
            for pair in opts.pairs::<String, Value>() {
                let (k, v) = pair?;
                let what = format!("sound.reverb_zone option '{k}'");
                match k.as_str() {
                    "min" => min = Some(to_vec3(&v, &what)?),
                    "max" => max = Some(to_vec3(&v, &what)?),
                    "preset" => {
                        let Value::String(s) = &v else {
                            return Err(rt(format!("{what}: expected a preset name")));
                        };
                        let name = s.to_str()?.to_string();
                        preset = ReverbPreset::parse(&name)
                            .ok_or_else(|| rt(format!("{what}: '{name}' (allowed: hall, room, cave, outdoor)")))?;
                    }
                    "mix" => mix = non_negative(to_num(&v, &what)?, &what)?.min(1.0),
                    _ => return Err(rt(format!("{what}: unknown option (allowed: min, max, preset, mix)"))),
                }
            }
            let min = min.ok_or_else(|| rt("sound.reverb_zone: 'min' is required (a vec3 corner)"))?;
            let max = max.ok_or_else(|| rt("sound.reverb_zone: 'max' is required (a vec3 corner)"))?;
            with(lua, |w| Ok(LuaReverbZone(w.audio_mut().reverb_zone(min, max, preset, mix))))
        })?,
    )?;
    sound.set(
        "stop_all",
        lua.create_function(|lua, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().stop_all(fade_of(fade)?);
                Ok(())
            })
        })?,
    )?;
    sound.set("enabled", lua.create_function(|lua, ()| with(lua, |w| Ok(w.audio().has_backend())))?)?;
    sound.set(
        "bus",
        lua.create_function(|lua, name: Value| {
            let id = bus_of(lua, &name, "sound.bus")?;
            let label = with(lua, |w| Ok(w.audio().bus_names()[id.0 as usize].to_string()))?;
            Ok(LuaBus(id, label))
        })?,
    )?;
    let meta = lua.create_table()?;
    meta.set(
        "__index",
        lua.create_function(|lua, (_, k): (Table, String)| match k.as_str() {
            "volume" => with(lua, |w| Ok(Value::Number(w.audio().master_volume() as f64))),
            _ => Err(rt(format!(
                "sound.{k} does not exist (use sound.play, sound.playlist, sound.bus, sound.reverb_zone, sound.stop_all, sound.volume, sound.enabled)"
            ))),
        })?,
    )?;
    meta.set(
        "__newindex",
        lua.create_function(|lua, (_, k, v): (Table, String, Value)| match k.as_str() {
            "volume" => {
                let v = non_negative(to_num(&v, "sound.volume")?, "sound.volume")?;
                with(lua, |w| {
                    w.audio_mut().set_master_volume(v);
                    Ok(())
                })
            }
            _ => Err(rt(format!("sound.{k} can't be set (only sound.volume)"))),
        })?,
    )?;
    sound.set_metatable(Some(meta))?;
    g.set("sound", sound)?;
    Ok(())
}

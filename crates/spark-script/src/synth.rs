//! Sounds from numbers instead of files: `sound.synth`, `sound.render`, `sound.from_samples`, and the microphone (`mic`).

use std::sync::Arc;

use mlua::{Buffer, Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::audio::event::Shot;
use spark_core::audio::feed::{Samples, Source};
use spark_core::audio::microphone::RATE;
use spark_core::audio::synth::{Filter, FilterKind, Knobs, MAX_WAVES, Oscillator, Patch, Synth, Wave};
use spark_core::{SoundId, SoundSource};

use crate::audio::{LuaSound, params};
use crate::convert::*;

/// Most samples a script may make or play at once (a minute at 48 kHz).
const MOST: usize = 48_000 * 60;

struct LuaSynth {
    sound: SoundId,
    knobs: Arc<Knobs>,
}

impl UserData for LuaSynth {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("sound", |_, this| Ok(LuaSound(this.sound)));
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(w.audio().is_playing(this.sound))));
        f.add_field_method_get("frequency", |_, this| Ok(this.knobs.frequency()));
        f.add_field_method_set("frequency", |_, this, v: Value| {
            this.knobs.set_frequency(pitch(&v, "synth.frequency")?);
            Ok(())
        });
        f.add_field_method_get("cutoff", |_, this| Ok(this.knobs.cutoff()));
        f.add_field_method_set("cutoff", |_, this, Num(v): Num| {
            this.knobs.set_cutoff(positive(v, "synth.cutoff")?);
            Ok(())
        });
        f.add_field_method_get("fm", |_, this| Ok(this.knobs.fm()));
        f.add_field_method_set("fm", |_, this, Num(v): Num| {
            this.knobs.set_fm(non_negative(v, "synth.fm")?);
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("release", |_, this, ()| {
            this.knobs.release();
            Ok(())
        });
        m.add_method("stop", |lua, this, ONum(fade): ONum| {
            with(lua, |w| {
                w.audio_mut().stop(this.sound, crate::audio::fade_of(fade)?);
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Synth#{}", this.sound.0)));
    }
}

/// "A4", "C#5", "Eb3" in Hz.
fn note(name: &str) -> Option<f32> {
    let mut c = name.chars();
    let letter = c.next()?.to_ascii_uppercase();
    let step = [('C', 0), ('D', 2), ('E', 4), ('F', 5), ('G', 7), ('A', 9), ('B', 11)].iter().find(|(l, _)| *l == letter)?.1;
    let rest = c.as_str();
    let (shift, octave) = match rest.chars().next()? {
        '#' => (1, &rest[1..]),
        'b' => (-1, &rest[1..]),
        _ => (0, rest),
    };
    let octave: i32 = octave.parse().ok().filter(|o| (-1..=10).contains(o))?;
    Some(440.0 * (((octave + 1) * 12 + step + shift - 69) as f32 / 12.0).exp2())
}

/// A frequency in Hz or the name of a note.
fn pitch(v: &Value, what: &str) -> LuaResult<f32> {
    if let Value::String(s) = v {
        let name = s.to_str()?;
        return note(&name).ok_or_else(|| rt(format!("{what}: no note \"{}\" (like \"A4\", \"C#5\", \"Eb3\")", &*name)));
    }
    let hz = positive(to_num(v, what)?, what)?;
    if hz <= 100_000.0 { Ok(hz) } else { Err(rt(format!("{what}: Hz up to 100000, got {hz}"))) }
}

/// Named numbers of a table inside the patch.
fn numbers<const N: usize>(v: &Value, what: &str, names: [&str; N], from: [f32; N]) -> LuaResult<[f32; N]> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected {{ {} }}", names.join(", ")))) };
    let mut out = from;
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let i = names.iter().position(|n| *n == k).ok_or_else(|| rt(format!("{what}: unknown '{k}' (allowed: {})", names.join(", "))))?;
        out[i] = to_num(&v, &format!("{what}.{k}"))?;
        if !out[i].is_finite() {
            return Err(rt(format!("{what}.{k}: a finite number")));
        }
    }
    Ok(out)
}

fn wave(v: &Value, what: &str) -> LuaResult<Wave> {
    let name = to_str(v, what)?;
    Wave::parse(&name).ok_or_else(|| {
        let known: Vec<&str> = Wave::NAMES.iter().map(|(n, _)| *n).collect();
        rt(format!("{what}: no wave \"{name}\" (one of {})", known.join(", ")))
    })
}

const PATCH_KEYS: &str =
    "wave, pulse, waves, frequency, attack, decay, sustain, release, length, sweep, vibrato, tremolo, fm, arpeggio, filter, drive, seed";

fn patch(lua: &Lua, t: &Table, what: &str) -> LuaResult<Patch> {
    let mut p = Patch::default();
    let mut one = Oscillator::default();
    let mut waves = None;
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("{what}: {k}");
        let seconds = |v: &Value| non_negative(to_num(v, &what)?, &what).map(|s| s.min(3600.0));
        match k.as_str() {
            "wave" => one.wave = wave(&v, &what)?,
            "pulse" => one.pulse = to_num(&v, &what)?,
            "waves" => waves = Some(v),
            "frequency" => p.frequency = pitch(&v, &what)?,
            "attack" => p.attack = seconds(&v)?,
            "decay" => p.decay = seconds(&v)?,
            "sustain" => p.sustain = non_negative(to_num(&v, &what)?, &what)?.min(1.0),
            "release" => p.release = seconds(&v)?,
            "length" => p.length = Some(seconds(&v)?),
            "sweep" => {
                let Value::Table(s) = &v else { return Err(rt(format!("{what}: expected {{ to, time }}"))) };
                let to = pitch(&s.get::<Value>("to")?, &what)?;
                p.sweep = Some((to, seconds(&s.get::<Value>("time")?)?));
            }
            "vibrato" => p.vibrato = numbers(&v, &what, ["rate", "depth"], [5.0, 0.3])?.into(),
            "tremolo" => {
                let [rate, depth] = numbers(&v, &what, ["rate", "depth"], [5.0, 0.5])?;
                p.tremolo = (rate, depth.clamp(0.0, 1.0));
            }
            "fm" => p.fm = numbers(&v, &what, ["ratio", "depth", "decay"], [1.0, 1.0, 0.0])?.into(),
            "arpeggio" => {
                let Value::Table(a) = &v else { return Err(rt(format!("{what}: expected {{ notes = {{ semitones }}, rate }}"))) };
                let notes: Vec<f32> = a.get("notes").map_err(|_| rt(format!("{what}: notes is a list of semitones")))?;
                p.arpeggio = (notes, positive(a.get::<Option<f32>>("rate")?.unwrap_or(12.0), &what)?);
            }
            "filter" => {
                let Value::Table(f) = &v else { return Err(rt(format!("{what}: expected {{ type, cutoff, q, envelope }}"))) };
                let f = f.clone();
                let kind = f.get::<Option<String>>("type")?;
                let kind = match kind.as_deref() {
                    None | Some("lowpass") => FilterKind::Lowpass,
                    Some("highpass") => FilterKind::Highpass,
                    Some("bandpass") => FilterKind::Bandpass,
                    Some(other) => return Err(rt(format!("{what}: type \"{other}\" (lowpass, highpass or bandpass)"))),
                };
                let rest = without(lua, &f, "type")?;
                let [cutoff, q, envelope] = numbers(&Value::Table(rest), &what, ["cutoff", "q", "envelope"], [1000.0, 0.7, 0.0])?;
                p.filter =
                    Some(Filter { kind, cutoff: positive(cutoff, &what)?, q: positive(q, &what)?, envelope: envelope.clamp(-12.0, 12.0) });
            }
            "drive" => p.drive = to_num(&v, &what)?.clamp(0.0, 60.0),
            "seed" => p.seed = to_num(&v, &what)? as u32,
            _ => return Err(rt(format!("{what}: unknown (allowed: {PATCH_KEYS})"))),
        }
    }
    p.waves = vec![one];
    if let Some(list) = waves {
        let what = format!("{what}: waves");
        let Value::Table(list) = list else { return Err(rt(format!("{what}: expected a list"))) };
        p.waves.clear();
        for item in list.sequence_values::<Value>() {
            let mut o = Oscillator::default();
            match item? {
                Value::Table(t) => {
                    if let Some(w) = t.get::<Option<Value>>("wave")? {
                        o.wave = wave(&w, &what)?;
                    }
                    let rest = Value::Table(without(lua, &t, "wave")?);
                    [o.ratio, o.volume, o.pulse] = numbers(&rest, &what, ["ratio", "volume", "pulse"], [1.0, 1.0, 0.5])?;
                }
                name => o.wave = wave(&name, &what)?,
            }
            p.waves.push(o);
        }
        if p.waves.is_empty() || p.waves.len() > MAX_WAVES {
            return Err(rt(format!("{what}: 1 to {MAX_WAVES} of them")));
        }
    }
    Ok(p)
}

/// A copy of the table without one key.
fn without(lua: &Lua, t: &Table, key: &str) -> LuaResult<Table> {
    let copy = lua.create_table()?;
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        if k.as_string().is_none_or(|k| k.to_str().is_ok_and(|k| &*k != key)) {
            copy.set(k, v)?;
        }
    }
    Ok(copy)
}

/// Plays what a source makes with the options of `sound.play`.
pub(crate) fn play(lua: &Lua, source: Box<dyn Source>, mut shot: Shot, at: Option<SoundSource>) -> LuaResult<SoundId> {
    with(lua, |w| {
        let place = match at {
            Some(SoundSource::Object(o)) if !w.scene.contains(o) => return Err(dead()),
            Some(SoundSource::Object(o)) => Some(w.scene.world_position(o)),
            Some(SoundSource::Point(p)) => Some(p),
            None => {
                (shot.params.hrtf, shot.params.occlusion, shot.params.doppler) = (false, false, false);
                None
            }
        };
        let audio = w.audio_mut();
        let id = audio.play_feed(source, shot.params);
        if let (Some(source), Some(place)) = (at, place) {
            audio.place(id, shot.params, source, shot.reach.range);
            audio.set_reach(id, shot.reach);
            audio.note_position(id, place);
        }
        Ok(id)
    })
}

/// Samples from a buffer of `f32` or a list of numbers.
pub(crate) fn samples(v: &Value, what: &str) -> LuaResult<Vec<f32>> {
    let list: Vec<f32> = match v {
        Value::Buffer(b) => b.to_vec().as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
        Value::Table(t) => t
            .clone()
            .sequence_values::<f32>()
            .collect::<LuaResult<_>>()
            .map_err(|_| rt(format!("{what}: samples are numbers from -1 to 1")))?,
        _ => return Err(rt(format!("{what}: expected a buffer of f32 or a list of numbers"))),
    };
    if list.len() > MOST {
        return Err(rt(format!("{what}: {} samples, at most {MOST}", list.len())));
    }
    Ok(list.into_iter().map(|s| if s.is_finite() { s.clamp(-4.0, 4.0) } else { 0.0 }).collect())
}

pub(crate) fn buffer(lua: &Lua, samples: &[f32]) -> LuaResult<Buffer> {
    lua.create_buffer(samples.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>())
}

pub(crate) fn install(lua: &Lua, sound: &Table, g: &Table) -> LuaResult<()> {
    sound.set(
        "synth",
        lua.create_function(|lua, (table, opts): (Table, Option<Table>)| {
            let patch = patch(lua, &table, "sound.synth")?;
            let mut shot = Shot::default();
            let at = params(lua, opts, &mut shot)?;
            let (synth, knobs) = Synth::new(patch);
            let sound = play(lua, Box::new(synth), shot, at)?;
            Ok(LuaSynth { sound, knobs })
        })?,
    )?;
    sound.set(
        "render",
        lua.create_function(|lua, (table, seconds, rate): (Table, Option<f32>, Option<u32>)| {
            let patch = patch(lua, &table, "sound.render")?;
            let rate = rate.unwrap_or(RATE);
            let seconds = non_negative(seconds.or(patch.length).unwrap_or(1.0), "sound.render")?;
            if !(8000..=192_000).contains(&rate) || (seconds + patch.release) * rate as f32 > MOST as f32 {
                return Err(rt(format!("sound.render: a rate from 8000 to 192000 and at most {MOST} samples")));
            }
            buffer(lua, &Synth::render(patch, seconds, rate))
        })?,
    )?;
    sound.set(
        "from_samples",
        lua.create_function(|lua, (data, rate, opts): (Value, Option<f64>, Option<Table>)| {
            let list = samples(&data, "sound.from_samples")?;
            let rate = rate.unwrap_or(f64::from(RATE));
            if !(1000.0..=384_000.0).contains(&rate) {
                return Err(rt(format!("sound.from_samples: a rate from 1000 to 384000, got {rate}")));
            }
            let mut shot = Shot::default();
            let at = params(lua, opts, &mut shot)?;
            let looped = shot.params.looped;
            play(lua, Box::new(Samples::new(list, rate, looped)), shot, at).map(LuaSound)
        })?,
    )?;
    sound.set("note", lua.create_function(|_, name: Value| pitch(&name, "sound.note"))?)?;

    let mic = lua.create_table()?;
    mic.set(
        "start",
        lua.create_function(|lua, device: Option<String>| {
            if with(lua, |w| Ok(w.serve.is_some()))? {
                return Ok((false, Some("a dedicated server has no microphone".to_string())));
            }
            with(lua, |w| {
                Ok(match w.audio_mut().hearing.open(device.as_deref()) {
                    Ok(()) => (true, None),
                    Err(e) => (false, Some(e)),
                })
            })
        })?,
    )?;
    mic.set(
        "stop",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.audio_mut().hearing.close();
                Ok(())
            })
        })?,
    )?;
    mic.set("devices", lua.create_function(|lua, ()| with(lua, |w| Ok(w.audio().hearing.devices())))?)?;
    mic.set(
        "read",
        lua.create_function(|lua, ()| {
            let heard = with(lua, |w| Ok(w.audio_mut().hearing.take()))?;
            buffer(lua, &heard)
        })?,
    )?;
    let meta = lua.create_table()?;
    meta.set(
        "__index",
        lua.create_function(|lua, (_, k): (Table, String)| {
            with(lua, |w| {
                let h = &w.audio().hearing;
                Ok(match k.as_str() {
                    "on" => Value::Boolean(h.is_open()),
                    "level" => Value::Number(f64::from(h.level())),
                    "rate" => Value::Number(f64::from(RATE)),
                    "error" => match h.error() {
                        Some(e) => Value::String(lua.create_string(e)?),
                        None => Value::Nil,
                    },
                    _ => {
                        return Err(rt(format!(
                            "mic.{k} does not exist (use mic.start, mic.stop, mic.read, mic.devices, mic.on, mic.level, mic.rate, mic.error)"
                        )));
                    }
                })
            })
        })?,
    )?;
    meta.set(
        "__newindex",
        lua.create_function(|_, (_, k, _): (Table, String, Value)| -> LuaResult<()> { Err(rt(format!("mic.{k} can't be set"))) })?,
    )?;
    mic.set_metatable(Some(meta))?;
    g.set("mic", mic)
}

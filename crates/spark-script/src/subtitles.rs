//! Luau `subtitles` global: lines of speech, subtitle files and captions of sounds.
//!
//! ```lua
//! subtitles.show("Who goes there?", { speaker = "Guard", seconds = 2 })
//! subtitles.play("cutscenes/intro.srt")
//! subtitles.size = 32
//! ```

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::subtitles::{Line, SubtitleLook, reading_time};

use crate::convert::*;

const KEYS: &str = "seconds, speaker, color, from, caption, sound";

struct LuaSubtitles;

/// What a table of options says about a line, and the sound a file follows.
fn options(opts: Option<Table>, what: &str) -> LuaResult<(Line, Option<spark_core::SoundId>)> {
    let (mut line, mut sound) = (Line::default(), None);
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, value) = pair?;
        let field = format!("{what}: {key}");
        match key.as_str() {
            "seconds" => line.left = positive(to_num(&value, &field)?, &field)?,
            "speaker" => line.speaker = to_str(&value, &field)?,
            "color" => line.color = Some(to_color(&value, &field)?),
            "from" => line.from = Some(crate::audio::to_source(&value, &field)?),
            "caption" => line.caption = to_bool(&value, &field)?,
            "sound" => match &value {
                Value::UserData(ud) if ud.is::<crate::audio::LuaSound>() => sound = Some(ud.borrow::<crate::audio::LuaSound>()?.0),
                v => return Err(rt(format!("{field}: expected the handle of sound.play, got {}", v.type_name()))),
            },
            k => return Err(rt(format!("{what}: unknown option '{k}' (allowed: {KEYS})"))),
        }
    }
    Ok((line, sound))
}

impl UserData for LuaSubtitles {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        macro_rules! number {
            ($name:literal, $field:ident, $low:expr, $high:expr) => {
                f.add_field_method_get($name, |lua, _| with(lua, |w| Ok(w.subtitles.look.$field)));
                f.add_field_method_set($name, |lua, _, Num(v): Num| {
                    with(lua, |w| {
                        w.subtitles.look.$field = v.clamp($low, $high);
                        Ok(())
                    })
                });
            };
        }
        macro_rules! switch {
            ($name:literal, $field:ident) => {
                f.add_field_method_get($name, |lua, _| with(lua, |w| Ok(w.subtitles.look.$field)));
                f.add_field_method_set($name, |lua, _, on: bool| {
                    with(lua, |w| {
                        w.subtitles.look.$field = on;
                        Ok(())
                    })
                });
            };
        }
        switch!("enabled", enabled);
        switch!("captions", captions);
        switch!("speakers", speakers);
        number!("size", size, 8.0, 120.0);
        number!("background", background, 0.0, 1.0);
        number!("width", width, 0.1, 1.0);
        number!("bottom", bottom, 0.0, 0.95);
        f.add_field_method_get("rows", |lua, _| with(lua, |w| Ok(w.subtitles.look.rows)));
        f.add_field_method_set("rows", |lua, _, Num(rows): Num| {
            with(lua, |w| {
                w.subtitles.look.rows = rows.clamp(1.0, 10.0) as usize;
                Ok(())
            })
        });
        f.add_field_method_get("color", |lua, _| with(lua, |w| Ok(crate::types::LuaColor(w.subtitles.look.color))));
        f.add_field_method_set("color", |lua, _, color: Value| {
            let color = to_color(&color, "subtitles.color")?;
            with(lua, |w| {
                w.subtitles.look.color = color;
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("show", |lua, (text, opts): (String, Option<Table>)| {
            let (mut line, sound) = options(opts, "subtitles.show")?;
            if sound.is_some() {
                return Err(rt(
                    "subtitles.show: 'sound' is for subtitles.play; give a sound its own text with sound.play(..., { caption = ... })",
                ));
            }
            with(lua, |w| {
                if line.left <= 0.0 {
                    line.left = reading_time(&w.locale.text(&text));
                }
                line.text = text;
                Ok(w.subtitles.show(line))
            })
        });
        m.add_function("play", |lua, (path, opts): (String, Option<Table>)| {
            let (line, sound) = options(opts, "subtitles.play")?;
            let full = with(lua, |w| {
                let path = w.locale.asset(&w.assets, &path);
                w.assets.resolve(&path).map_err(|e| rt(format!("subtitles.play: {e}")))
            })?;
            let text = crate::untimed(|| spark_core::vfs::read_string(&full)).map_err(|e| rt(format!("subtitles.play: {e}")))?;
            let cues = spark_core::subtitles::parse(&text).map_err(|e| rt(format!("subtitles.play: {path}: {e}")))?;
            with(lua, |w| Ok(w.subtitles.play(cues, sound, line)))
        });
        m.add_function("stop", |lua, id: u64| with(lua, |w| Ok(w.subtitles.stop(id))));
        m.add_function("playing", |lua, id: u64| with(lua, |w| Ok(w.subtitles.is_playing(id))));
        m.add_function("clear", |lua, ()| {
            with(lua, |w| {
                w.subtitles.clear();
                Ok(())
            })
        });
        m.add_function("lines", |lua, ()| {
            let lines = with(lua, |w| {
                let text = |line: &Line| (w.locale.text(&line.text), w.locale.text(&line.speaker), line.clone());
                Ok(w.subtitles.lines().iter().map(text).collect::<Vec<_>>())
            })?;
            let out = lua.create_table()?;
            for (text, speaker, line) in lines {
                let t = lua.create_table()?;
                t.set("id", line.id)?;
                t.set("text", text)?;
                t.set("speaker", speaker)?;
                t.set("left", line.left)?;
                t.set("caption", line.caption)?;
                out.push(t)?;
            }
            Ok(out)
        });
        // Back to the look a game starts with.
        m.add_function("reset", |lua, ()| {
            with(lua, |w| {
                w.subtitles.look = SubtitleLook::default();
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::Index, |_, _, k: String| -> LuaResult<Value> { Err(unknown(&k)) });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, (k, _): (String, Value)| -> LuaResult<()> { Err(unknown(&k)) });
    }
}

fn unknown(key: &str) -> mlua::Error {
    rt(format!(
        "subtitles has no member '{key}' (show, play, stop, playing, clear, lines, reset, enabled, captions, speakers, size, background, width, \
         bottom, rows, color)"
    ))
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set("subtitles", lua.create_userdata(LuaSubtitles)?)
}

//! Luau `recording` global: a video of what the game shows and plays.
//!
//! ```lua
//! if input.pressed("f9") then
//!     if recording.active then recording.stop() else recording.start({ fps = 60 }) end
//! end
//! ```

use spark_core::clock::{SystemTime, UNIX_EPOCH};

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};
use spark_core::paths;
use spark_core::record::{FPS, Request, Settings};

use crate::convert::*;

struct LuaRecording;

fn start(lua: &Lua, opts: Option<Table>) -> LuaResult<String> {
    let what = "recording.start";
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let (mut name, mut fps, mut quality, mut sound) = (format!("clip-{millis}"), 60, 90, true);
    if let Some(opts) = opts {
        for pair in opts.pairs::<String, Value>() {
            let (key, value) = pair?;
            let field = format!("{what}: {key}");
            match key.as_str() {
                "name" => name = paths::clean_name(&value.to_string()?),
                "fps" => fps = whole_in_range(to_num(&value, &field)? as u32, *FPS.start(), *FPS.end(), &field)?,
                "quality" => quality = whole_in_range(to_num(&value, &field)? as u32, 1, 100, &field)?,
                "sound" => sound = value.as_boolean().ok_or_else(|| rt(format!("{field}: expected true or false")))?,
                k => return Err(rt(format!("{what}: unknown option '{k}' (options: name, fps, quality, sound)"))),
            }
        }
    }
    let game = paths::game_name().unwrap_or_else(|| "Spark".into());
    let dir = paths::game_dir(&game).ok_or_else(|| rt(format!("{what}: this computer has no folder for the files of a player")))?;
    let path = dir.join("recordings").join(format!("{name}.avi"));
    let shown = path.display().to_string();
    with(lua, |w| {
        w.recording.request = Some(Request::Start(Settings { path, fps, quality: quality as u8, sound }));
        Ok(shown)
    })
}

impl UserData for LuaRecording {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("start", start);
        m.add_function("stop", |lua, ()| {
            with(lua, |w| {
                w.recording.request = Some(Request::Stop);
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::Index, |lua, _, key: String| {
            let (active, path, seconds, error) = with(lua, |w| {
                let r = &w.recording;
                Ok((r.active.is_some(), r.active.as_ref().map(|p| p.display().to_string()), r.seconds, r.error.clone()))
            })?;
            use mlua::IntoLua;
            match key.as_str() {
                "active" => active.into_lua(lua),
                "path" => path.into_lua(lua),
                "time" => seconds.into_lua(lua),
                "error" => error.into_lua(lua),
                _ => Err(rt(format!("recording has no field '{key}' (fields: start, stop, active, path, time, error)"))),
            }
        });
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set("recording", lua.create_userdata(LuaRecording)?)
}

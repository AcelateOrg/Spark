//! `Video.load(...)`: engine-native `.spv` clips with a texture and an optional soundtrack (see
//! `spark_core::video`).

use mlua::{Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::World;
use spark_core::video::{self as core_video, MAX_VIDEOS, VideoId, VideoOptions};

use crate::convert::*;
use crate::runtime;
use crate::types::LuaTexture;

/// Every key `Video.load` accepts.
const KEYS: &str = "looping, volume, autoplay";

/// A loaded clip. Fields read the live playback state; methods control it.
pub(crate) struct LuaVideo(pub VideoId);

fn missing() -> mlua::Error {
    rt("this video was destroyed; Video.load gives a new one")
}

/// Runs `f` on the clip and the fields it needs, so the two halves of the world can be borrowed at once.
fn with_video<R>(lua: &Lua, id: VideoId, f: impl FnOnce(&mut spark_core::Video, &mut spark_core::Audio) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let World { video, audio, .. } = w;
        let v = video.get_mut(id).ok_or_else(missing)?;
        Ok(f(v, audio))
    })
}

fn options(t: &Table) -> LuaResult<VideoOptions> {
    let mut options = VideoOptions::default();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("Video.load: {k}");
        match k.as_str() {
            "looping" => options.looping = to_bool(&v, &what)?,
            "volume" => options.volume = non_negative(to_num(&v, &what)?, &what)?,
            "autoplay" => options.autoplay = to_bool(&v, &what)?,
            _ => return Err(rt(format!("Video.load: unknown option '{k}' (allowed: {KEYS})"))),
        }
    }
    Ok(options)
}

impl UserData for LuaVideo {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("width", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.info().width)));
        f.add_field_method_get("height", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.info().height)));
        f.add_field_method_get("fps", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.info().fps)));
        f.add_field_method_get("duration", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.info().duration)));
        f.add_field_method_get("time", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.time())));
        f.add_field_method_get("paused", |lua, this| with(lua, |w| Ok(!w.video.get(this.0).ok_or_else(missing)?.playing())));
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.playing())));
        f.add_field_method_get("looping", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.looping())));
        f.add_field_method_get("ended", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.ended())));
        f.add_field_method_get("frame", |lua, this| with(lua, |w| Ok(w.video.get(this.0).ok_or_else(missing)?.frame())));
        f.add_field_method_get("texture", |lua, this| with(lua, |w| Ok(LuaTexture(w.video.get(this.0).ok_or_else(missing)?.texture()))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("play", |lua, this, ()| with_video(lua, this.0, |video, audio| video.play(audio)).and_then(|r| r.map_err(rt)));
        m.add_method("pause", |lua, this, ()| with_video(lua, this.0, |video, audio| video.pause(audio)));
        m.add_method("seek", |lua, this, seconds: Value| {
            let seconds = to_num(&seconds, "video:seek")?;
            with_video(lua, this.0, |video, audio| video.seek(audio, seconds)).and_then(|r| r.map_err(rt))
        });
        m.add_method("stop", |lua, this, ()| with_video(lua, this.0, |video, audio| video.stop(audio)));
        m.add_method("set_volume", |lua, this, volume: Value| {
            let volume = non_negative(to_num(&volume, "video:set_volume")?, "video:set_volume")?;
            with_video(lua, this.0, |video, audio| video.set_volume(audio, volume))
        });
        m.add_method("destroy", |lua, this, ()| with(lua, |w| Ok(core_video::destroy(w, this.0))));
        m.add_method("set_looping", |lua, this, on: Value| {
            let on = to_bool(&on, "video:set_looping")?;
            with(lua, |w| {
                if let Some(video) = w.video.get_mut(this.0) {
                    video.set_looping(on);
                }
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Video(#{})", this.0.0)));
    }
}

/// Delivers `video_ended` once per clip that reached its end:
/// `on("video_ended", function(video) ... end)`.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    let ended = with(lua, |w| Ok(w.video.take_ended()))?;
    for id in ended {
        // An earlier handler may have destroyed a clip that ended in the same frame.
        if !with(lua, |w| Ok(w.video.get(id).is_some()))? {
            continue;
        }
        let video = lua.create_userdata(LuaVideo(id))?;
        runtime::emit(lua, "video_ended", MultiValue::from_vec(vec![Value::UserData(video)]))?;
    }
    Ok(())
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "load",
        lua.create_function(|lua, (path, opts): (String, Option<Table>)| {
            let options = match &opts {
                Some(t) => options(t)?,
                None => VideoOptions::default(),
            };
            with(lua, |w| core_video::load(w, &path, options).map(LuaVideo).map_err(rt))
        })?,
    )?;
    t.set("max", MAX_VIDEOS)?;
    g.set("Video", t)?;
    Ok(())
}

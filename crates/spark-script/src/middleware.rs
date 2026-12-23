//! Luau `middleware` global: the banks and events of FMOD Studio or Wwise (see `spark_core::audio::middleware`).

use mlua::{Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::World;
use spark_core::audio::SoundSource;
use spark_core::audio::middleware::{BusChange, Note, Setting, Settings, Start, VoiceId};

use crate::convert::*;
use crate::modules::SharedModules;
use crate::trail::object;

const START_KEYS: &[&str] = &["at", "parameters", "volume", "pitch", "paused", "always"];

/// Starts the engine of `game.toml` with the first call that needs it.
fn running(lua: &Lua, what: &str) -> LuaResult<()> {
    if with(lua, |w| Ok(w.audio.middleware.is_running()))? {
        return Ok(());
    }
    if crate::modules::caller(lua).starts_with("mods/") {
        return Err(rt(format!("{what}: a mod cannot start the sound engine of the game")));
    }
    let root = root(lua)?;
    let fail = |e: String| rt(format!("{what}: {e}"));
    let settings = settings(&root).map_err(fail)?;
    crate::untimed(|| open(lua, &root, &settings)).map_err(fail)
}

fn root(lua: &Lua) -> LuaResult<std::path::PathBuf> {
    let modules = lua.app_data_ref::<SharedModules>().ok_or_else(|| rt("middleware is not available here"))?;
    Ok(modules.borrow().root.clone())
}

fn settings(root: &std::path::Path) -> Result<Settings, String> {
    let file = root.join("game.toml");
    let text = if spark_core::vfs::is_file(&file) { spark_core::vfs::read_string(&file)? } else { String::new() };
    let table: toml::Table = text.parse().map_err(|e| format!("game.toml: {e}"))?;
    Settings::of(&table)?.ok_or_else(|| "game.toml names no sound engine: add [middleware] with engine = \"fmod\" or \"wwise\"".into())
}

#[cfg(target_arch = "wasm32")]
fn open(_: &Lua, _: &std::path::Path, settings: &Settings) -> Result<(), String> {
    Err(format!("{} does not run in the browser: a game there has only Spark's own sound", settings.engine.code()))
}

#[cfg(not(target_arch = "wasm32"))]
fn open(lua: &Lua, root: &std::path::Path, settings: &Settings) -> Result<(), String> {
    use spark_core::native::{Libraries, file_name, folder};
    let libraries = Libraries::read(root)?;
    let missing: Vec<String> =
        spark_middleware::libraries(settings.engine).iter().map(|n| file_name(n)).filter(|f| libraries.bytes(f).is_none()).collect();
    if !missing.is_empty() {
        return Err(format!(
            "no {} in '{}/': Spark has no {} of its own, put your copy there (see \"FMOD and Wwise\" in the manual)",
            missing.join(" and "),
            folder(),
            settings.engine.code(),
        ));
    }
    if !libraries.trusted() {
        return Err(format!(
            "the libraries in '{}/' could do anything a program can. If they are yours, or you trust where the project comes from, \
             run `spark native trust` in its folder",
            folder()
        ));
    }
    let place = libraries.unpack()?;
    let built = spark_core::vfs::mounted_pack(root).is_some();
    let banks = root.join(&settings.banks);
    let silent = with(lua, |w| Ok(!w.audio.has_backend())).map_err(|e| e.to_string())?;
    let run = spark_middleware::Run { silent, built, banks: (!built && banks.is_dir()).then_some(&*banks) };
    let backend = spark_middleware::open(&place, settings, run)?;
    let _ = spark_core::crash::note("sound engine", Some(&format!("{} {}", settings.engine.code(), backend.version())));
    log::info!("middleware: {} {}", settings.engine.code(), backend.version());
    with(lua, |w| {
        w.audio.middleware.install(backend);
        Ok(())
    })
    .map_err(|e| e.to_string())
}

fn change<R>(lua: &Lua, what: &str, f: impl FnOnce(&mut World) -> Result<R, String>) -> LuaResult<R> {
    running(lua, what)?;
    with(lua, |w| f(w).map_err(|e| rt(format!("{what}: {e}"))))
}

fn setting(v: &Value, what: &str) -> LuaResult<Setting> {
    match v {
        Value::String(s) => Ok(Setting::Label(s.to_string_lossy())),
        Value::Boolean(b) => Ok(Setting::Number(f32::from(u8::from(*b)))),
        v => Ok(Setting::Number(to_num(v, what)?)),
    }
}

/// `Master` is `Master.bank` of FMOD, `Init` is `Init.bnk` of Wwise.
fn bank_file(settings: &Settings, name: &str) -> Result<String, String> {
    let kind = match settings.engine {
        spark_core::audio::middleware::Engine::Fmod => ".bank",
        spark_core::audio::middleware::Engine::Wwise => ".bnk",
    };
    let inside = std::path::Path::new(name).components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if name.is_empty() || !inside {
        return Err(format!("'{name}' is not the name of a bank in '{}/'", settings.banks));
    }
    Ok(if name.ends_with(kind) { name.to_string() } else { format!("{name}{kind}") })
}

fn load(lua: &Lua, name: String) -> LuaResult<bool> {
    let what = format!("middleware.load(\"{name}\")");
    let root = root(lua)?;
    change(lua, &what, |w| {
        let settings = settings(&root)?;
        let file = bank_file(&settings, &name)?;
        let path = root.join(&settings.banks).join(&file);
        w.audio.middleware.load_bank(&file, || {
            if !spark_core::vfs::is_file(&path) {
                return Err(format!("there is no '{}/{file}'", settings.banks));
            }
            spark_core::vfs::read(&path)
        })
    })
}

fn unload(lua: &Lua, name: String) -> LuaResult<bool> {
    let what = format!("middleware.unload(\"{name}\")");
    let root = root(lua)?;
    change(lua, &what, |w| {
        let file = bank_file(&settings(&root)?, &name)?;
        w.audio.middleware.unload_bank(&file)
    })
}

fn start(lua: &Lua, (event, opts): (String, Option<Table>)) -> LuaResult<LuaEvent> {
    let what = format!("middleware.start(\"{event}\")");
    let mut start = Start::default();
    if let Some(t) = opts {
        check_table_keys(&t, &what, START_KEYS)?;
        for pair in t.pairs::<String, Value>() {
            let (key, v) = pair?;
            let at = format!("{what}.{key}");
            match key.as_str() {
                "at" => {
                    start.at = Some(match &v {
                        Value::UserData(_) => SoundSource::Object(object(&v, &at)?),
                        v => SoundSource::Point(to_vec3(v, &at)?),
                    });
                }
                "parameters" => {
                    let Value::Table(list) = &v else { return Err(rt(format!("{at}: expected a table like {{ speed = 3 }}"))) };
                    for pair in list.pairs::<String, Value>() {
                        let (name, v) = pair?;
                        let value = setting(&v, &format!("{at}.{name}"))?;
                        start.settings.push((name, value));
                    }
                    // Tables have no order; the engine should not see another one every time.
                    start.settings.sort_by(|a, b| a.0.cmp(&b.0));
                }
                "volume" => start.volume = non_negative(to_num(&v, &at)?, &at)?,
                "pitch" => start.pitch = positive(to_num(&v, &at)?, &at)?,
                "paused" => start.paused = to_bool(&v, &at)?,
                _ => start.always = to_bool(&v, &at)?,
            }
        }
    }
    change(lua, &what, |w| w.audio.middleware.start(&w.scene, &event, start)).map(LuaEvent)
}

/// `middleware.set(name, value, object?)`.
fn set(lua: &Lua, (name, value, on): (String, Value, Option<Value>)) -> LuaResult<()> {
    let what = format!("middleware.set(\"{name}\")");
    let value = setting(&value, &what)?;
    let on = on.map(|o| object(&o, &what)).transpose()?;
    change(lua, &what, |w| match on {
        Some(id) if !w.scene.contains(id) => Err("the object was destroyed".into()),
        Some(id) => w.audio.middleware.set_on_object(id, &name, value),
        None => w.audio.middleware.set_global(&name, &value),
    })
}

fn listeners(lua: &Lua, list: Option<Vec<Value>>) -> LuaResult<()> {
    let what = "middleware.listeners";
    let ids = list.unwrap_or_default().iter().map(|v| object(v, what)).collect::<LuaResult<Vec<_>>>()?;
    change(lua, what, |w| w.audio.middleware.set_ears(ids))
}

/// `nil` and the reason when the engine cannot start.
fn ready(lua: &Lua, (): ()) -> LuaResult<(bool, Option<String>)> {
    Ok(match running(lua, "middleware.ready") {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e.to_string().trim_start_matches("runtime error: ").to_string())),
    })
}

/// A bus or a VCA by its path.
struct LuaBus(String);

impl LuaBus {
    fn change(&self, lua: &Lua, change: BusChange) -> LuaResult<()> {
        self::change(lua, "middleware.bus", |w| w.audio.middleware.bus(&self.0, change))
    }
}

impl UserData for LuaBus {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_volume", |lua, this, Num(v): Num| this.change(lua, BusChange::Volume(non_negative(v, "bus:set_volume")?)));
        m.add_method("pause", |lua, this, on: Option<bool>| this.change(lua, BusChange::Paused(on.unwrap_or(true))));
        m.add_method("mute", |lua, this, on: Option<bool>| this.change(lua, BusChange::Muted(on.unwrap_or(true))));
        m.add_method("stop", |lua, this, now: Option<bool>| this.change(lua, BusChange::Stop { now: now.unwrap_or(false) }));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(this.0.clone()));
    }
}

/// An event that was started.
#[derive(Clone, Copy)]
struct LuaEvent(VoiceId);

impl LuaEvent {
    fn change(self, lua: &Lua, what: &str, f: impl FnOnce(&mut World, VoiceId) -> Result<(), String>) -> LuaResult<()> {
        with(lua, |w| {
            // An event ends whenever it likes: setting something on it then is no mistake.
            if w.audio.middleware.event(self.0).is_none() { Ok(()) } else { f(w, self.0).map_err(|e| rt(format!("{what}: {e}"))) }
        })
    }
}

impl UserData for LuaEvent {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("event", |lua, this| with(lua, |w| Ok(w.audio.middleware.event(this.0).map(str::to_string))));
        f.add_field_method_get("playing", |lua, this| with(lua, |w| Ok(w.audio.middleware.event(this.0).is_some())));
        f.add_field_method_get("paused", |lua, this| with(lua, |w| Ok(w.audio.middleware.paused(this.0))));
        f.add_field_method_set("paused", |lua, this, on: bool| {
            this.change(lua, "event.paused", |w, id| w.audio.middleware.set_paused(id, on))
        });
        f.add_field_method_get("volume", |lua, this| with(lua, |w| Ok(w.audio.middleware.level(this.0).0)));
        f.add_field_method_set("volume", |lua, this, Num(v): Num| {
            let v = non_negative(v, "event.volume")?;
            this.change(lua, "event.volume", |w, id| w.audio.middleware.set_volume(id, v))
        });
        f.add_field_method_get("pitch", |lua, this| with(lua, |w| Ok(w.audio.middleware.level(this.0).1)));
        f.add_field_method_set("pitch", |lua, this, Num(v): Num| {
            let v = positive(v, "event.pitch")?;
            this.change(lua, "event.pitch", |w, id| w.audio.middleware.set_pitch(id, v))
        });
        f.add_field_method_get("time", |lua, this| with(lua, |w| Ok(w.audio.middleware.time(this.0).unwrap_or(0.0))));
        f.add_field_method_set("time", |lua, this, Num(v): Num| {
            let v = non_negative(v, "event.time")?;
            this.change(lua, "event.time", |w, id| w.audio.middleware.seek(id, v))
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set", |lua, this, (name, value): (String, Value)| {
            let what = format!("event:set(\"{name}\")");
            let value = setting(&value, &what)?;
            this.change(lua, &what, |w, id| w.audio.middleware.set_on_voice(id, &name, &value))
        });
        m.add_method("stop", |lua, this, now: Option<bool>| with(lua, |w| Ok(w.audio.middleware.stop(this.0, now.unwrap_or(false)))));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaEvent>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("SoundEvent"));
    }
}

/// Tells the scripts what the events had to say.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    for (id, note) in with(lua, |w| Ok(w.audio.middleware.take_notes()))? {
        let mut args = vec![Value::UserData(lua.create_userdata(LuaEvent(id))?)];
        let number = |v: f32| Value::Number(v.into());
        let name = match note {
            Note::Ended => "middleware_ended",
            Note::Marker { name, seconds } => {
                args.extend([Value::String(lua.create_string(&name)?), number(seconds)]);
                "middleware_marker"
            }
            Note::Beat { bar, beat, tempo } => {
                args.extend([Value::Number(bar.into()), Value::Number(beat.into()), number(tempo)]);
                "middleware_beat"
            }
        };
        crate::runtime::emit(lua, name, MultiValue::from_vec(args))?;
    }
    Ok(())
}

/// Registers the `middleware` table.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set("ready", lua.create_function(ready)?)?;
    t.set("load", lua.create_function(load)?)?;
    t.set("unload", lua.create_function(unload)?)?;
    t.set("banks", lua.create_function(|lua, ()| with(lua, |w| Ok(w.audio.middleware.banks().to_vec())))?)?;
    t.set("start", lua.create_function(start)?)?;
    t.set("set", lua.create_function(set)?)?;
    t.set("bus", lua.create_function(|_, name: String| Ok(LuaBus(name)))?)?;
    t.set("listeners", lua.create_function(listeners)?)?;
    t.set(
        "volume",
        lua.create_function(|lua, v: Option<Num>| {
            if let Some(Num(v)) = v {
                let v = non_negative(v, "middleware.volume")?;
                change(lua, "middleware.volume", |w| {
                    w.audio.middleware.set_volume_of_all(v);
                    Ok(())
                })?;
            }
            with(lua, |w| Ok(w.audio.middleware.volume()))
        })?,
    )?;
    t.set(
        "suspend",
        lua.create_function(|lua, on: Option<bool>| {
            change(lua, "middleware.suspend", |w| {
                w.audio.middleware.set_suspended(on.unwrap_or(true));
                Ok(())
            })
        })?,
    )?;
    t.set(
        "engine",
        lua.create_function(|lua, ()| {
            with(lua, |w| Ok(w.audio.middleware.describe().map(|(e, v)| (Some(e.code()), Some(v))).unwrap_or_default()))
        })?,
    )?;
    g.set("middleware", t)
}

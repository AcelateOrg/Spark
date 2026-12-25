//! `voice`: the players of a network game talk to each other.
//!
//! A client sends what its microphone hears to the host, and the host passes it on to whoever may hear it. Packets are lost
//! rather than late.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, RegistryKey, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::audio::event::Shot;
use spark_core::audio::feed::Source;
use spark_core::lips::Live;
use spark_core::{SoundId, SoundSource};
use spark_net::voice::{FRAME, Listener, RATE, Talker, read};

use crate::convert::*;

/// Seconds the answer of `voice.route` is good for: it is asked for every pair of players.
const ROUTE_FOR: f64 = 0.25;
/// Seconds without a packet until a player counts as silent.
const QUIET: f64 = 0.15;
/// A microphone opened by `voice.talk` stays open this long after the button is let go: opening takes a while.
const KEEP_OPEN: f64 = 10.0;
/// Packets a second the host takes from one player, and how many at once after a hitch. Speech is 50 a second. Every
/// packet goes to all who hear the player, so more would be a way to flood them.
const PACKETS: f64 = 75.0;
const PACKETS_AT_ONCE: f64 = 50.0;
/// The number of the player's own voice with `voice.echo`.
const ECHO: u32 = 0;

/// How a player is heard.
#[derive(Clone)]
struct How {
    shot: Shot,
    volume: f32,
    muted: bool,
    at: Option<SoundSource>,
}

struct Peer {
    how: How,
    /// For the mouth of the avatar.
    lips: Live,
    ear: Option<(Arc<Mutex<Listener>>, SoundId)>,
    level: f32,
    heard: f64,
    /// Host: packets it may still send, and when that was counted.
    credit: (f64, f64),
}

struct State {
    talk: bool,
    /// The microphone was opened here, and when it was last needed.
    opened: Option<f64>,
    complained: bool,
    echo: bool,
    gate: f32,
    level: bool,
    bitrate: u32,
    talker: Option<Talker>,
    usual: How,
    peers: BTreeMap<u32, Peer>,
    route: Option<RegistryKey>,
    routes: BTreeMap<(u32, u32), (bool, f64)>,
}

impl Default for State {
    fn default() -> Self {
        let usual = How { shot: Shot::default(), volume: 1.0, muted: false, at: None };
        Self {
            talk: false,
            opened: None,
            complained: false,
            echo: false,
            gate: 0.01,
            level: true,
            bitrate: 24_000,
            talker: None,
            usual,
            peers: BTreeMap::new(),
            route: None,
            routes: BTreeMap::new(),
        }
    }
}

/// Turns the packets of one player into sound, at the rate of the device.
struct Ear {
    lips: Live,
    voice: Arc<Mutex<Listener>>,
    frame: [f32; FRAME],
    /// Place in the frame.
    at: f64,
    last: f32,
}

impl Source for Ear {
    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32, _: f32) -> bool {
        let step = f64::from(RATE) / f64::from(rate);
        for o in out {
            while self.at >= FRAME as f64 {
                self.at -= FRAME as f64;
                self.last = self.frame[FRAME - 1];
                self.voice.lock().unwrap_or_else(|e| e.into_inner()).pull(&mut self.frame);
                self.lips.hear(&self.frame);
            }
            let i = self.at as usize;
            let before = if i == 0 { self.last } else { self.frame[i - 1] };
            *o = [before + (self.frame[i] - before) * (self.at - i as f64) as f32; 2];
            self.at += step;
        }
        // Nobody else holds it: the player is gone.
        Arc::strong_count(&self.voice) > 1
    }
}

fn state(lua: &Lua) -> LuaResult<mlua::AppDataRef<'_, RefCell<State>>> {
    lua.app_data_ref::<RefCell<State>>().ok_or_else(|| rt("voice is not available"))
}

fn now(lua: &Lua) -> LuaResult<f64> {
    with(lua, |w| Ok(w.time.unscaled_elapsed))
}

struct VoiceRef;

impl UserData for VoiceRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("talk", |lua, _| Ok(state(lua)?.borrow().talk));
        f.add_field_method_set("talk", |lua, _, v: bool| {
            state(lua)?.borrow_mut().talk = v;
            Ok(())
        });
        f.add_field_method_get("talking", |lua, _| Ok(state(lua)?.borrow().talker.as_ref().is_some_and(Talker::is_talking)));
        f.add_field_method_get("echo", |lua, _| Ok(state(lua)?.borrow().echo));
        f.add_field_method_set("echo", |lua, _, v: bool| {
            state(lua)?.borrow_mut().echo = v;
            Ok(())
        });
        f.add_field_method_get("gate", |lua, _| Ok(state(lua)?.borrow().gate));
        f.add_field_method_set("gate", |lua, _, Num(v): Num| {
            if !(0.0..=1.0).contains(&v) {
                return Err(rt(format!("voice.gate: loudness from 0 (everything is sent) to 1, got {v}")));
            }
            state(lua)?.borrow_mut().gate = v;
            Ok(())
        });
        f.add_field_method_get("auto_level", |lua, _| Ok(state(lua)?.borrow().level));
        f.add_field_method_set("auto_level", |lua, _, v: bool| {
            state(lua)?.borrow_mut().level = v;
            Ok(())
        });
        f.add_field_method_get("bitrate", |lua, _| Ok(state(lua)?.borrow().bitrate));
        f.add_field_method_set("bitrate", |lua, _, v: f64| {
            if !(6000.0..=128_000.0).contains(&v) {
                return Err(rt(format!("voice.bitrate: bits per second, 6000 to 128000, got {v}")));
            }
            state(lua)?.borrow_mut().bitrate = v as u32;
            Ok(())
        });
        f.add_field_method_get("route", |lua, _| {
            state(lua)?.borrow().route.as_ref().map(|k| lua.registry_value::<Function>(k)).transpose()
        });
        f.add_field_method_set("route", |lua, _, f: Option<Function>| {
            let key = f.map(|f| lua.create_registry_value(f)).transpose()?;
            let s = state(lua)?;
            let mut s = s.borrow_mut();
            s.route = key;
            s.routes.clear();
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("set", |lua, (who, opts): (Value, Table)| {
            let who = match &who {
                Value::String(s) if s.to_str().is_ok_and(|s| s == "all") => None,
                v => Some(player(v, "voice.set")?),
            };
            let base = {
                let s = state(lua)?;
                let s = s.borrow();
                who.and_then(|p| s.peers.get(&p)).map_or(&s.usual, |p| &p.how).clone()
            };
            let how = how(lua, base, &opts)?;
            let s = state(lua)?;
            let mut s = s.borrow_mut();
            match who {
                None => {
                    s.usual = how.clone();
                    s.peers.values_mut().for_each(|p| p.change(lua, how.clone()));
                }
                Some(p) => s.peer(p).change(lua, how),
            }
            Ok(())
        });
        m.add_function("level", |lua, who: Value| {
            let p = player(&who, "voice.level")?;
            let now = now(lua)?;
            Ok(state(lua)?.borrow().peers.get(&p).filter(|p| now - p.heard < QUIET).map_or(0.0, |p| p.level))
        });
        m.add_function("speakers", |lua, ()| {
            let now = now(lua)?;
            let s = state(lua)?;
            let s = s.borrow();
            Ok(s.peers.iter().filter(|(p, v)| **p != ECHO && now - v.heard < QUIET).map(|(p, _)| *p).collect::<Vec<_>>())
        });
        m.add_meta_method(mlua::MetaMethod::Index, |_, _, k: String| -> LuaResult<Value> {
            Err(rt(format!(
                "voice has no member '{k}' (use voice.talk, voice.talking, voice.set, voice.level, voice.speakers, voice.route, voice.gate, voice.auto_level, voice.bitrate, voice.echo)"
            )))
        });
    }
}

fn player(v: &Value, what: &str) -> LuaResult<u32> {
    let n = to_num(v, what)?;
    if n >= 0.0 && n.fract() == 0.0 { Ok(n as u32) } else { Err(rt(format!("{what}: expected the number of a player"))) }
}

/// Changes of `voice.set` on top of what was.
fn how(lua: &Lua, mut how: How, opts: &Table) -> LuaResult<How> {
    let rest = lua.create_table()?;
    for pair in opts.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("voice.set: {k}");
        match k.as_str() {
            "volume" => how.volume = non_negative(to_num(&v, &what)?, &what)?,
            "muted" => how.muted = to_bool(&v, &what)?,
            "at" if matches!(v, Value::Boolean(false)) => how.at = None,
            "at" => how.at = Some(crate::audio::to_source(&v, &what)?),
            "range" | "near" | "falloff" | "occlusion" | "bend" | "hrtf" | "bus" => rest.set(k, v)?,
            _ => {
                return Err(rt(format!("{what}: unknown (allowed: volume, muted, at, range, near, falloff, occlusion, bend, hrtf, bus)")));
            }
        }
    }
    let hrtf = rest.get::<Option<bool>>("hrtf")?;
    rest.set("hrtf", Value::Nil)?;
    crate::audio::params(lua, Some(rest), &mut how.shot)?;
    if let Some(on) = hrtf {
        how.shot.params.hrtf = on;
    }
    Ok(how)
}

impl State {
    fn peer(&mut self, p: u32) -> &mut Peer {
        let usual = &self.usual;
        self.peers.entry(p).or_insert_with(|| Peer {
            how: usual.clone(),
            lips: Live::new(RATE),
            ear: None,
            level: 0.0,
            heard: f64::NEG_INFINITY,
            credit: (PACKETS_AT_ONCE, 0.0),
        })
    }
}

impl Peer {
    fn change(&mut self, lua: &Lua, how: How) {
        let same_track = how.shot.params == self.how.shot.params && how.at.is_some() == self.how.at.is_some();
        self.how = how;
        let Some((_, sound)) = &self.ear else { return };
        let (sound, how) = (*sound, &self.how);
        let _ = with(lua, |w| {
            let audio = w.audio_mut();
            if same_track {
                audio.set_volume(sound, how.volume, 0.05);
                audio.set_reach(sound, how.shot.reach.clone());
                if let Some(at) = how.at {
                    audio.set_source(sound, at);
                }
            } else {
                audio.stop(sound, 0.05);
            }
            Ok(())
        });
        if !same_track {
            // The next packet starts it the new way.
            self.ear = None;
        }
    }

    /// Plays a packet. Without a speaker only the loudness is noted.
    fn hear(&mut self, lua: &Lua, packet: &[u8], level: f32, now: f64) -> LuaResult<()> {
        (self.level, self.heard) = (level, now);
        if self.how.muted || !with(lua, |w| Ok(w.audio().has_backend()))? {
            return Ok(());
        }
        // The device may have changed since.
        if let Some((_, sound)) = &self.ear
            && !with(lua, |w| Ok(w.audio().is_playing(*sound)))?
        {
            self.ear = None;
        }
        if self.ear.is_none() {
            let voice = Arc::new(Mutex::new(Listener::new().map_err(rt)?));
            let ear = Ear { lips: self.lips.clone(), voice: voice.clone(), frame: [0.0; FRAME], at: FRAME as f64, last: 0.0 };
            let mut shot = self.how.shot.clone();
            shot.params.volume = self.how.volume;
            let at =
                self.how.at.filter(|at| !matches!(at, SoundSource::Object(o) if with(lua, |w| Ok(!w.scene.contains(*o))).unwrap_or(true)));
            let sound = crate::synth::play(lua, Box::new(ear), shot, at)?;
            self.ear = Some((voice, sound));
        }
        if let Some((voice, _)) = &self.ear {
            voice.lock().unwrap_or_else(|e| e.into_inner()).push(packet);
        }
        Ok(())
    }
}

/// Whether `to` may hear `from`: the game of the host decides.
fn may_hear(lua: &Lua, from: u32, to: u32, now: f64) -> LuaResult<bool> {
    let route = {
        let s = state(lua)?;
        let s = s.borrow();
        let Some(key) = &s.route else { return Ok(true) };
        if let Some((yes, since)) = s.routes.get(&(from, to))
            && now - since < ROUTE_FOR
        {
            return Ok(*yes);
        }
        lua.registry_value::<Function>(key)?
    };
    let yes = match crate::debugger::call::<Value>(lua, &route, (from, to)) {
        Ok(v) => !matches!(v, Value::Nil | Value::Boolean(false)),
        Err(e) => {
            log::error!("voice.route: {e}");
            false
        }
    };
    state(lua)?.borrow_mut().routes.insert((from, to), (yes, now));
    Ok(yes)
}

/// A voice packet came in: on the host from the player `from`, on a client from the host.
pub(crate) fn received(lua: &Lua, from: u32, mut packet: Vec<u8>) -> LuaResult<()> {
    let is_host = crate::net::voices(lua)?.is_some_and(|(is_host, _)| is_host);
    if is_host {
        spark_net::voice::sign(&mut packet, from);
    }
    let Some(said) = read(&packet) else { return Ok(()) };
    let now = now(lua)?;
    if is_host {
        {
            let s = state(lua)?;
            let mut s = s.borrow_mut();
            let (credit, counted) = &mut s.peer(from).credit;
            *credit = (*credit + (now - *counted).max(0.0) * PACKETS).min(PACKETS_AT_ONCE);
            *counted = now;
            if *credit < 1.0 {
                return Ok(());
            }
            *credit -= 1.0;
        }
        pass_on(lua, from, &packet, now)?;
        if !may_hear(lua, from, spark_net::HOST, now)? {
            return Ok(());
        }
    }
    state(lua)?.borrow_mut().peer(said.from).hear(lua, &packet, said.level, now)
}

/// Host: to everybody who may hear it.
fn pass_on(lua: &Lua, from: u32, packet: &[u8], now: f64) -> LuaResult<()> {
    let Some((_, peers)) = crate::net::voices(lua)? else { return Ok(()) };
    for to in peers {
        if to != from && may_hear(lua, from, to, now)? {
            crate::net::send_voice(lua, to, packet)?;
        }
    }
    Ok(())
}

/// Once a frame: what the microphone heard goes out.
pub(crate) fn frame(lua: &Lua) -> LuaResult<()> {
    let Some(s) = lua.app_data_ref::<RefCell<State>>() else { return Ok(()) };
    if !s.borrow().talk && s.borrow().opened.is_none() && s.borrow().talker.is_none() {
        return Ok(());
    }
    let now = now(lua)?;
    let session = crate::net::voices(lua)?;
    let packets = {
        let mut s = s.borrow_mut();
        let s = &mut *s;
        let wanted = s.talk && (session.is_some() || s.echo);
        let on = with(lua, |w| {
            let hearing = &mut w.audio_mut().hearing;
            if wanted && !hearing.is_open() && !s.complained {
                match hearing.open(None) {
                    Ok(()) => s.opened = Some(now),
                    Err(e) => {
                        // Once, not every frame.
                        s.complained = true;
                        log::warn!("voice.talk: {e}");
                    }
                }
            }
            if !s.talk {
                s.complained = false;
            }
            match &mut s.opened {
                Some(since) if wanted => *since = now,
                Some(since) if now - *since > KEEP_OPEN || !hearing.is_open() => {
                    s.opened = None;
                    hearing.close();
                }
                _ => {}
            }
            Ok(wanted && hearing.is_open())
        })?;
        if !on {
            if let Some(t) = &mut s.talker {
                t.stop();
            }
            return Ok(());
        }
        if s.talker.is_none() {
            s.talker = Some(Talker::new(s.bitrate).map_err(rt)?);
        }
        let Some(talker) = &mut s.talker else { return Ok(()) };
        (talker.gate, talker.level) = (s.gate, s.level);
        talker.set_bits(s.bitrate);
        with(lua, |w| Ok(talker.hear(w.audio().hearing.fresh())))?
    };
    drop(s);
    for mut packet in packets {
        if state(lua)?.borrow().echo {
            let level = read(&packet).map_or(0.0, |s| s.level);
            state(lua)?.borrow_mut().peer(ECHO).hear(lua, &packet, level, now)?;
        }
        match &session {
            Some((true, _)) => {
                spark_net::voice::sign(&mut packet, spark_net::HOST);
                pass_on(lua, spark_net::HOST, &packet, now)?;
            }
            Some((false, _)) => crate::net::send_voice(lua, spark_net::HOST, &packet)?,
            None => {}
        }
    }
    Ok(())
}

/// The voice of a player for the lips of a model; the number 0 is the player's own with `voice.echo`.
pub(crate) fn lips(lua: &Lua, player: u32) -> LuaResult<Live> {
    Ok(state(lua)?.borrow_mut().peer(player).lips.clone())
}

/// A player left, or got another number.
pub(crate) fn gone(lua: &Lua, player: u32) -> LuaResult<()> {
    let s = state(lua)?;
    let mut s = s.borrow_mut();
    // The sound ends with the last packet: nobody holds the other end any more.
    s.peers.remove(&player);
    s.routes.retain(|(a, b), _| *a != player && *b != player);
    Ok(())
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    lua.set_app_data(RefCell::new(State::default()));
    g.set("voice", VoiceRef)
}

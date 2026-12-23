//! The sound engine of somebody else beside Spark's own: FMOD Studio or Wwise, with the user's own libraries.
//!
//! This is the half every backend shares: which events play, on which object, with which parameters, where everything
//! is, and what stands still when. A [`Backend`] (`spark-middleware`) only passes that on. Spark's own sounds go on as
//! before: both open the speakers of the system on their own.

use std::collections::{HashMap, HashSet};

use glam::Vec3;

use crate::scene::{ObjectId, Scene};

/// Most listeners of one game: what both engines take.
pub const MAX_LISTENERS: usize = 8;
/// Notes that nobody read; more are dropped.
const MAX_NOTES: usize = 4096;
/// Nothing in a game moves faster: a jump is not a speed.
const MAX_SPEED: f32 = 1000.0;

/// `[middleware]` of `game.toml`.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub engine: Engine,
    /// Folder of the banks in the game.
    #[serde(default = "banks")]
    pub banks: String,
    /// Exact version of the FMOD libraries, like "2.02.20"; empty finds it out.
    #[serde(default)]
    pub version: String,
    /// Voices the engine mixes at most.
    #[serde(default = "channels")]
    pub channels: u32,
    /// Lets FMOD Studio connect to the running game. Never in a built game.
    #[serde(default)]
    pub live_update: bool,
}

fn banks() -> String {
    "banks".into()
}

fn channels() -> u32 {
    256
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Fmod,
    Wwise,
}

impl Engine {
    pub fn code(self) -> &'static str {
        match self {
            Self::Fmod => "fmod",
            Self::Wwise => "wwise",
        }
    }
}

impl Settings {
    /// The `[middleware]` table of a `game.toml`; `None` when there is none.
    pub fn of(manifest: &toml::Table) -> Result<Option<Self>, String> {
        let Some(value) = manifest.get("middleware") else { return Ok(None) };
        let settings: Self = value.clone().try_into().map_err(|e: toml::de::Error| format!("[middleware]: {}", e.message()))?;
        if !(1..=4096).contains(&settings.channels) {
            return Err("[middleware]: channels must be from 1 to 4096".into());
        }
        let inside = std::path::Path::new(&settings.banks).components().all(|c| matches!(c, std::path::Component::Normal(_)));
        if settings.banks.is_empty() || !inside {
            return Err("[middleware]: banks must be a folder in the game, like \"banks\"".into());
        }
        Ok(Some(settings))
    }
}

/// Where something is, how fast it moves and which way it looks. Right-handed, Y up, in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub position: Vec3,
    pub velocity: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
}

impl Default for Place {
    fn default() -> Self {
        Self { position: Vec3::ZERO, velocity: Vec3::ZERO, forward: Vec3::NEG_Z, up: Vec3::Y }
    }
}

/// Something that sounds have a place at. 0 is nowhere: heard the same from everywhere.
pub type EmitterId = u64;
/// An event that was started.
pub type VoiceId = u64;

#[derive(Clone, Debug, PartialEq)]
pub enum Setting {
    Number(f32),
    /// A label of an FMOD parameter, a switch or a state of Wwise.
    Label(String),
}

/// What a voice tells.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    Ended,
    Marker { name: String, seconds: f32 },
    Beat { bar: i32, beat: i32, tempo: f32 },
}

/// What can be done to a bus or a VCA.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BusChange {
    Volume(f32),
    Paused(bool),
    Muted(bool),
    /// Ends every event in it; at once, or as it was made to fade.
    Stop {
        now: bool,
    },
}

/// One sound engine. Errors are sentences for the author of the game.
pub trait Backend: Send {
    fn engine(&self) -> Engine;
    fn version(&self) -> String;
    /// `file` is the name in the folder of banks, `bytes` its content.
    fn load_bank(&mut self, file: &str, bytes: Vec<u8>) -> Result<(), String>;
    fn unload_bank(&mut self, file: &str) -> Result<(), String>;
    /// Known before anything starts on it. `None` ends it.
    fn place(&mut self, emitter: EmitterId, place: Option<&Place>);
    fn listeners(&mut self, places: &[Place]) -> Result<(), String>;
    fn start(&mut self, voice: VoiceId, event: &str, emitter: EmitterId, first: &[(String, Setting)]) -> Result<(), String>;
    fn stop(&mut self, voice: VoiceId, now: bool);
    fn set_paused(&mut self, voice: VoiceId, paused: bool);
    fn set_volume(&mut self, voice: VoiceId, volume: f32) -> Result<(), String>;
    fn set_pitch(&mut self, voice: VoiceId, pitch: f32) -> Result<(), String>;
    /// Seconds from the start of the event.
    fn seek(&mut self, voice: VoiceId, seconds: f32) -> Result<(), String>;
    fn time(&self, voice: VoiceId) -> Option<f32>;
    /// One voice, everything on an emitter, or the whole game.
    fn set(&mut self, target: Target, name: &str, value: &Setting) -> Result<(), String>;
    fn bus(&mut self, name: &str, change: BusChange) -> Result<(), String>;
    /// The volume of everything it plays.
    fn set_master(&mut self, volume: f32);
    /// The device is let go, and time stands still.
    fn suspend(&mut self, on: bool);
    /// Once per frame, after everything else.
    fn update(&mut self, notes: &mut Vec<(VoiceId, Note)>) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Voice(VoiceId),
    Emitter(EmitterId),
    Game,
}

/// What an event is started with.
#[derive(Clone, Debug)]
pub struct Start {
    pub at: Option<super::SoundSource>,
    pub settings: Vec<(String, Setting)>,
    pub volume: f32,
    pub pitch: f32,
    pub paused: bool,
    /// Goes on while the game is paused: menus, music.
    pub always: bool,
}

impl Default for Start {
    fn default() -> Self {
        Self { at: None, settings: Vec::new(), volume: 1.0, pitch: 1.0, paused: false, always: false }
    }
}

struct Emitter {
    source: super::SoundSource,
    place: Place,
    voices: u32,
}

struct Voice {
    emitter: EmitterId,
    event: String,
    volume: f32,
    pitch: f32,
    paused: bool,
    always: bool,
    /// What the backend was told last.
    held: bool,
}

/// `world.audio.middleware`.
#[derive(Default)]
pub struct Middleware {
    backend: Option<Box<dyn Backend>>,
    banks: Vec<String>,
    voices: HashMap<VoiceId, Voice>,
    emitters: HashMap<EmitterId, Emitter>,
    objects: HashMap<ObjectId, EmitterId>,
    /// What was set on an object, for the events that start on it later.
    kept: HashMap<ObjectId, Vec<(String, Setting)>>,
    next: u64,
    /// Empty: the camera.
    ears: Vec<ObjectId>,
    last_ears: Vec<Vec3>,
    notes: Vec<(VoiceId, Note)>,
    volume: Option<f32>,
    muted: bool,
    suspended: bool,
    halted: bool,
    resting: bool,
    warned: HashSet<String>,
}

const NONE: &str = "no sound engine is running";
const ENDED: &str = "the event has ended";

impl Middleware {
    pub fn is_running(&self) -> bool {
        self.backend.is_some()
    }

    pub fn install(&mut self, backend: Box<dyn Backend>) {
        self.clear();
        self.backend = Some(backend);
        self.apply_master();
        self.apply_suspend();
    }

    /// Ends the engine with everything in it.
    pub fn clear(&mut self) {
        let (volume, muted, halted) = (self.volume, self.muted, self.halted);
        *self = Self { muted, halted, next: self.next, ..Self::default() };
        // The volume belongs to the game that set it.
        if volume.is_some() {
            log::debug!("middleware: stopped");
        }
    }

    pub fn describe(&self) -> Option<(Engine, String)> {
        self.backend.as_ref().map(|b| (b.engine(), b.version()))
    }

    fn running(&mut self) -> Result<&mut Box<dyn Backend>, String> {
        self.backend.as_mut().ok_or_else(|| NONE.into())
    }

    pub fn banks(&self) -> &[String] {
        &self.banks
    }

    pub fn load_bank(&mut self, file: &str, read: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<bool, String> {
        if self.banks.iter().any(|b| b == file) {
            return Ok(false);
        }
        self.running()?;
        let bytes = read()?;
        self.running()?.load_bank(file, bytes)?;
        self.banks.push(file.to_string());
        Ok(true)
    }

    pub fn unload_bank(&mut self, file: &str) -> Result<bool, String> {
        let Some(at) = self.banks.iter().position(|b| b == file) else { return Ok(false) };
        self.running()?.unload_bank(file)?;
        self.banks.remove(at);
        Ok(true)
    }

    fn emitter(&mut self, scene: &Scene, source: super::SoundSource) -> Result<EmitterId, String> {
        if let super::SoundSource::Object(id) = source
            && let Some(&e) = self.objects.get(&id)
        {
            return Ok(e);
        }
        let place = place_of(scene, &source).ok_or("the object was destroyed")?;
        self.next += 1;
        let e = self.next;
        self.running()?.place(e, Some(&place));
        self.emitters.insert(e, Emitter { source, place, voices: 0 });
        if let super::SoundSource::Object(id) = source {
            self.objects.insert(id, e);
            for (name, value) in self.kept.get(&id).cloned().unwrap_or_default() {
                self.running()?.set(Target::Emitter(e), &name, &value)?;
            }
        }
        Ok(e)
    }

    pub fn start(&mut self, scene: &Scene, event: &str, start: Start) -> Result<VoiceId, String> {
        self.running()?;
        let emitter = match start.at {
            Some(source) => self.emitter(scene, source)?,
            None => 0,
        };
        self.next += 1;
        let voice = self.next;
        // A parameter of the object first, then what this event asks for.
        let mut first = match start.at {
            Some(super::SoundSource::Object(id)) => self.kept.get(&id).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        first.extend(start.settings);
        let backend = self.running()?;
        let started = backend.start(voice, event, emitter, &first).and_then(|()| {
            if start.volume != 1.0 {
                backend.set_volume(voice, start.volume)?;
            }
            if start.pitch != 1.0 {
                backend.set_pitch(voice, start.pitch)?;
            }
            if start.paused {
                backend.set_paused(voice, true);
            }
            Ok(())
        });
        if let Err(e) = started {
            backend.stop(voice, true);
            self.leave(emitter);
            return Err(e);
        }
        if let Some(e) = self.emitters.get_mut(&emitter) {
            e.voices += 1;
        }
        let Start { volume, pitch, paused, always, .. } = start;
        self.voices.insert(voice, Voice { emitter, event: event.to_string(), volume, pitch, paused, always, held: paused });
        Ok(voice)
    }

    /// An emitter nothing plays on any more goes.
    fn leave(&mut self, emitter: EmitterId) {
        if self.emitters.get(&emitter).is_some_and(|e| e.voices == 0) {
            self.emitters.remove(&emitter);
            self.objects.retain(|_, e| *e != emitter);
            if let Some(b) = &mut self.backend {
                b.place(emitter, None);
            }
        }
    }

    pub fn event(&self, voice: VoiceId) -> Option<&str> {
        self.voices.get(&voice).map(|v| v.event.as_str())
    }

    pub fn stop(&mut self, voice: VoiceId, now: bool) -> bool {
        let there = self.voices.contains_key(&voice);
        if let Some(b) = self.backend.as_mut().filter(|_| there) {
            // One that stands still would never reach the end of its fade.
            b.set_paused(voice, false);
            b.stop(voice, now);
            if let Some(v) = self.voices.get_mut(&voice) {
                (v.paused, v.always, v.held) = (false, true, false);
            }
        }
        there
    }

    pub fn paused(&self, voice: VoiceId) -> bool {
        self.voices.get(&voice).is_some_and(|v| v.paused)
    }

    pub fn set_paused(&mut self, voice: VoiceId, paused: bool) -> Result<(), String> {
        let resting = self.resting;
        let v = self.voices.get_mut(&voice).ok_or(ENDED)?;
        v.paused = paused;
        let held = paused || (resting && !v.always);
        if held != std::mem::replace(&mut v.held, held) {
            self.running()?.set_paused(voice, held);
        }
        Ok(())
    }

    /// Volume and pitch; both 1 for an event that has ended.
    pub fn level(&self, voice: VoiceId) -> (f32, f32) {
        self.voices.get(&voice).map_or((1.0, 1.0), |v| (v.volume, v.pitch))
    }

    pub fn set_volume(&mut self, voice: VoiceId, volume: f32) -> Result<(), String> {
        self.voices.get(&voice).ok_or(ENDED)?;
        self.running()?.set_volume(voice, volume)?;
        self.voices.entry(voice).and_modify(|v| v.volume = volume);
        Ok(())
    }

    pub fn set_pitch(&mut self, voice: VoiceId, pitch: f32) -> Result<(), String> {
        self.voices.get(&voice).ok_or(ENDED)?;
        self.running()?.set_pitch(voice, pitch)?;
        self.voices.entry(voice).and_modify(|v| v.pitch = pitch);
        Ok(())
    }

    pub fn time(&self, voice: VoiceId) -> Option<f32> {
        self.voices.get(&voice)?;
        self.backend.as_ref()?.time(voice)
    }

    pub fn seek(&mut self, voice: VoiceId, seconds: f32) -> Result<(), String> {
        self.voices.get(&voice).ok_or(ENDED)?;
        self.running()?.seek(voice, seconds)
    }

    pub fn set_on_voice(&mut self, voice: VoiceId, name: &str, value: &Setting) -> Result<(), String> {
        self.voices.get(&voice).ok_or(ENDED)?;
        self.running()?.set(Target::Voice(voice), name, value)
    }

    pub fn set_global(&mut self, name: &str, value: &Setting) -> Result<(), String> {
        self.running()?.set(Target::Game, name, value)
    }

    /// For everything that plays on an object now, and later.
    pub fn set_on_object(&mut self, id: ObjectId, name: &str, value: Setting) -> Result<(), String> {
        let emitter = self.objects.get(&id).copied();
        let backend = self.running()?;
        if let Some(e) = emitter {
            backend.set(Target::Emitter(e), name, &value)?;
        }
        let kept = self.kept.entry(id).or_default();
        match kept.iter_mut().find(|(n, _)| n == name) {
            Some(old) => old.1 = value,
            None => kept.push((name.to_string(), value)),
        }
        Ok(())
    }

    pub fn bus(&mut self, name: &str, change: BusChange) -> Result<(), String> {
        self.running()?.bus(name, change)
    }

    /// Who hears; nobody means the camera.
    pub fn set_ears(&mut self, ears: Vec<ObjectId>) -> Result<(), String> {
        if ears.len() > MAX_LISTENERS {
            return Err(format!("at most {MAX_LISTENERS} listeners, got {}", ears.len()));
        }
        self.running()?;
        self.ears = ears;
        self.last_ears.clear();
        Ok(())
    }

    pub fn volume(&self) -> f32 {
        self.volume.unwrap_or(1.0)
    }

    pub fn set_volume_of_all(&mut self, volume: f32) {
        self.volume = Some(volume);
        self.apply_master();
    }

    pub(super) fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.apply_master();
    }

    fn apply_master(&mut self) {
        let volume = if self.muted { 0.0 } else { self.volume() };
        if let Some(b) = &mut self.backend {
            b.set_master(volume);
        }
    }

    pub fn suspended(&self) -> bool {
        self.suspended
    }

    /// The game lets the device go: a phone call, a window in the background.
    pub fn set_suspended(&mut self, on: bool) {
        self.suspended = on;
        self.apply_suspend();
    }

    /// The debugger or the editor holds the game.
    pub fn set_halted(&mut self, on: bool) {
        self.halted = on;
        self.apply_suspend();
    }

    fn apply_suspend(&mut self) {
        let on = self.suspended || self.halted;
        if let Some(b) = &mut self.backend {
            b.suspend(on);
        }
    }

    pub fn take_notes(&mut self) -> Vec<(VoiceId, Note)> {
        std::mem::take(&mut self.notes)
    }

    pub(super) fn shift(&mut self, by: Vec3) {
        for e in self.emitters.values_mut() {
            e.place.position += by;
            if let super::SoundSource::Point(p) = &mut e.source {
                *p += by;
            }
        }
        for p in &mut self.last_ears {
            *p += by;
        }
    }

    /// Once per frame: where everything is, and what the engine has to say.
    pub(super) fn update(&mut self, scene: &Scene, dt: f32, paused: bool) {
        let Some(backend) = &mut self.backend else { return };
        if paused != self.resting {
            self.resting = paused;
            for (&id, v) in &mut self.voices {
                let held = v.paused || (paused && !v.always);
                if held != std::mem::replace(&mut v.held, held) {
                    backend.set_paused(id, held);
                }
            }
        }
        for (&id, e) in &mut self.emitters {
            // What is gone sounds on from where it was.
            let now = match place_of(scene, &e.source) {
                Some(p) => Place { velocity: speed(e.place.position, p.position, dt), ..p },
                None => Place { velocity: Vec3::ZERO, ..e.place },
            };
            if now != e.place {
                e.place = now;
                backend.place(id, Some(&now));
            }
        }
        let mut ears: Vec<Place> =
            self.ears.iter().filter_map(|&id| place_of(scene, &super::SoundSource::Object(id))).take(MAX_LISTENERS).collect();
        if ears.is_empty() {
            let c = &scene.camera;
            ears.push(Place { position: c.position, velocity: Vec3::ZERO, forward: c.forward(), up: c.up() });
        }
        for (ear, last) in ears.iter_mut().zip(&self.last_ears) {
            ear.velocity = speed(*last, ear.position, dt);
        }
        let mut trouble: Vec<String> = backend.listeners(&ears).err().into_iter().collect();
        self.last_ears = ears.iter().map(|e| e.position).collect();
        let from = self.notes.len();
        trouble.extend(backend.update(&mut self.notes).err());
        let ended: Vec<VoiceId> = self.notes[from..].iter().filter(|n| n.1 == Note::Ended).map(|n| n.0).collect();
        self.notes.truncate(MAX_NOTES.max(from));
        for id in ended {
            if let Some(v) = self.voices.remove(&id)
                && let Some(e) = self.emitters.get_mut(&v.emitter)
            {
                e.voices -= 1;
                self.leave(v.emitter);
            }
        }
        self.kept.retain(|id, _| scene.contains(*id));
        // Every frame may say the same.
        for why in trouble {
            if self.warned.insert(why.clone()) {
                log::error!("middleware: {why}");
            }
        }
    }
}

fn speed(from: Vec3, to: Vec3, dt: f32) -> Vec3 {
    let v = if dt > 0.0 { (to - from) / dt } else { Vec3::ZERO };
    if v.length() < MAX_SPEED { v } else { Vec3::ZERO }
}

fn place_of(scene: &Scene, source: &super::SoundSource) -> Option<Place> {
    match source {
        super::SoundSource::Point(p) => Some(Place { position: *p, ..Place::default() }),
        super::SoundSource::Object(id) => {
            scene.get(*id)?;
            let m = scene.world_matrix(*id);
            let axis = |v: Vec3, or: Vec3| m.transform_vector3(v).normalize_or(or);
            let forward = axis(Vec3::NEG_Z, Vec3::NEG_Z);
            // A skewed object: both engines want them at a right angle.
            let up = axis(Vec3::Y, Vec3::Y);
            let up = (up - forward * forward.dot(up)).normalize_or(forward.any_orthonormal_vector());
            Some(Place { position: m.w_axis.truncate(), velocity: Vec3::ZERO, forward, up })
        }
    }
}

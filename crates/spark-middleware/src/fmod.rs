//! FMOD Studio 2.02 and 2.03.

use std::collections::HashMap;
use std::path::Path;

use spark_core::Vec3;
use spark_core::audio::middleware::{Backend, BusChange, EmitterId, Engine, Note, Place, Setting, Settings, Target, VoiceId};
use spark_core::native::file_name;

use crate::Run;
use crate::ffi::studio::{Attributes, Bank, Failure, Heard, Instance, Libraries, System, Vector, take_heard};
use crate::ffi::text;

/// The releases whose C interface was the model, as `FMOD_VERSION` without the last part.
const RELEASES: [u32; 2] = [0x0002_0300, 0x0002_0200];

pub(crate) struct Fmod {
    system: System,
    banks: HashMap<String, Bank>,
    voices: HashMap<VoiceId, Voice>,
    by_instance: HashMap<usize, VoiceId>,
    places: HashMap<EmitterId, Attributes>,
    ears: Vec<Attributes>,
    suspended: bool,
}

struct Voice {
    instance: Instance,
    emitter: EmitterId,
}

/// "2.02.20" is 0x00020220: every part is written in hexadecimal digits.
fn number(version: &str) -> Option<u32> {
    let parts: Vec<&str> = version.split('.').collect();
    let [major, minor, patch] = parts[..] else { return None };
    let part = |p: &str| u32::from_str_radix(p, 16).ok().filter(|v| *v <= 0xff && p.bytes().all(|b| b.is_ascii_digit()));
    Some(part(major)? << 16 | part(minor)? << 8 | part(patch)?)
}

fn written(version: u32) -> String {
    format!("{:x}.{:02x}.{:02x}", version >> 16, version >> 8 & 0xff, version & 0xff)
}

/// What a number of `FMOD_RESULT` means, for the ones an author of a game meets.
fn meaning(f: Failure) -> String {
    let what = match f.0 {
        18 => "a file was not found",
        26 | 51 => "the output could not be started",
        28 => "an internal error",
        30 => "it is gone",
        31 => "a value it does not take",
        38 => "not enough memory",
        52 => "there is no output device",
        70 => "the bank is loaded already",
        74 => "there is none of that name (is its bank loaded, and Master.strings.bank for the names?)",
        _ => return format!("FMOD error {}", f.0),
    };
    format!("{what} (FMOD error {})", f.0)
}

fn vector(v: Vec3) -> Vector {
    Vector { x: v.x, y: v.y, z: v.z }
}

fn attributes(p: &Place) -> Attributes {
    Attributes { position: vector(p.position), velocity: vector(p.velocity), forward: vector(p.forward), up: vector(p.up) }
}

/// Paths of FMOD start with their kind; without it the usual one is meant.
fn path(kind: &str, name: &str) -> Result<std::ffi::CString, String> {
    let whole = name.starts_with('{') || name.contains(":/");
    text(&if whole { name.to_string() } else { format!("{kind}:/{}", name.trim_start_matches('/')) })
}

impl Fmod {
    pub(crate) fn open(folder: &Path, settings: &Settings, run: Run<'_>) -> Result<Self, String> {
        let libraries = Libraries::load(&folder.join(file_name("fmod")), &folder.join(file_name("fmodstudio")))?;
        let system = if settings.version.is_empty() {
            // The library takes only the version it is; asking costs nothing.
            let mut found = None;
            for version in RELEASES.iter().flat_map(|r| (0..100).map(move |patch| r | ((patch / 10) << 4) | (patch % 10))) {
                found = libraries.create(version).map_err(|e| format!("FMOD does not start: {}", meaning(e)))?;
                if found.is_some() {
                    break;
                }
            }
            found.ok_or("these FMOD libraries are neither 2.02 nor 2.03, the versions Spark knows")?
        } else {
            let version = number(&settings.version)
                .ok_or_else(|| format!("[middleware]: version must look like \"2.02.20\", got \"{}\"", settings.version))?;
            if !RELEASES.contains(&(version & !0xff)) {
                return Err(format!("[middleware]: Spark knows FMOD 2.02 and 2.03, not {}", settings.version));
            }
            libraries
                .create(version)
                .map_err(|e| format!("FMOD does not start: {}", meaning(e)))?
                .ok_or_else(|| format!("the FMOD libraries are not version {} (game.toml, [middleware])", settings.version))?
        };
        let live = settings.live_update && !run.built && !run.silent;
        system.initialize(settings.channels as i32, live, run.silent).map_err(|e| format!("FMOD does not start: {}", meaning(e)))?;
        Ok(Self {
            system,
            banks: HashMap::new(),
            voices: HashMap::new(),
            by_instance: HashMap::new(),
            places: HashMap::new(),
            ears: Vec::new(),
            suspended: false,
        })
    }

    fn voice(&self, voice: VoiceId) -> Result<Instance, String> {
        self.voices.get(&voice).map(|v| v.instance).ok_or_else(|| "the event has ended".into())
    }

    fn write(&self, i: Option<Instance>, name: &str, value: &Setting) -> Result<(), String> {
        let key = text(name)?;
        match value {
            Setting::Number(v) => self.system.set_number(i, &key, *v),
            Setting::Label(l) => self.system.set_label(i, &key, &text(l)?),
        }
        .map_err(|e| format!("parameter '{name}': {}", meaning(e)))
    }

    fn prepare(&self, i: Instance, emitter: EmitterId, first: &[(String, Setting)]) -> Result<(), String> {
        for (name, value) in first {
            self.write(Some(i), name, value)?;
        }
        // A 3D event that was put nowhere is where the first listener is.
        if let Some(at) = self.places.get(&emitter).or(self.ears.first()) {
            self.system.place(i, *at).map_err(meaning)?;
        }
        self.system.start(i).map_err(meaning)
    }
}

impl Backend for Fmod {
    fn engine(&self) -> Engine {
        Engine::Fmod
    }

    fn version(&self) -> String {
        written(self.system.version)
    }

    fn load_bank(&mut self, file: &str, bytes: Vec<u8>) -> Result<(), String> {
        let bank = self.system.load_bank(&bytes).map_err(meaning)?;
        self.banks.insert(file.to_string(), bank);
        Ok(())
    }

    fn unload_bank(&mut self, file: &str) -> Result<(), String> {
        self.banks.remove(file).map_or(Ok(()), |b| self.system.unload_bank(b).map_err(meaning))
    }

    fn place(&mut self, emitter: EmitterId, place: Option<&Place>) {
        let Some(place) = place else {
            self.places.remove(&emitter);
            return;
        };
        let at = attributes(place);
        self.places.insert(emitter, at);
        for v in self.voices.values().filter(|v| v.emitter == emitter) {
            // One that has just ended is found in `update`.
            let _ = self.system.place(v.instance, at);
        }
    }

    fn listeners(&mut self, places: &[Place]) -> Result<(), String> {
        self.ears.clear();
        self.ears.extend(places.iter().map(attributes));
        self.system.listeners(&self.ears).map_err(|e| format!("listeners: {}", meaning(e)))
    }

    fn start(&mut self, voice: VoiceId, event: &str, emitter: EmitterId, first: &[(String, Setting)]) -> Result<(), String> {
        let instance = self.system.instance(&path("event", event)?).map_err(meaning)?;
        if let Err(e) = self.prepare(instance, emitter, first) {
            let _ = self.system.release(instance);
            return Err(e);
        }
        self.by_instance.insert(instance.number(), voice);
        self.voices.insert(voice, Voice { instance, emitter });
        Ok(())
    }

    fn stop(&mut self, voice: VoiceId, now: bool) {
        if let Ok(i) = self.voice(voice) {
            let _ = self.system.stop(i, now);
        }
    }

    fn set_paused(&mut self, voice: VoiceId, paused: bool) {
        if let Ok(i) = self.voice(voice) {
            let _ = self.system.set_paused(i, paused);
        }
    }

    fn set_volume(&mut self, voice: VoiceId, volume: f32) -> Result<(), String> {
        self.system.set_volume(self.voice(voice)?, volume).map_err(meaning)
    }

    fn set_pitch(&mut self, voice: VoiceId, pitch: f32) -> Result<(), String> {
        self.system.set_pitch(self.voice(voice)?, pitch).map_err(meaning)
    }

    fn seek(&mut self, voice: VoiceId, seconds: f32) -> Result<(), String> {
        self.system.seek(self.voice(voice)?, (seconds * 1000.0) as i32).map_err(meaning)
    }

    fn time(&self, voice: VoiceId) -> Option<f32> {
        Some(self.system.time(self.voice(voice).ok()?).ok()? as f32 / 1000.0)
    }

    fn set(&mut self, target: Target, name: &str, value: &Setting) -> Result<(), String> {
        match target {
            Target::Game => self.write(None, name, value),
            Target::Voice(v) => self.write(Some(self.voice(v)?), name, value),
            // Not every event on an object has every parameter of the others.
            Target::Emitter(e) => {
                for v in self.voices.values().filter(|v| v.emitter == e) {
                    if let Err(why) = self.write(Some(v.instance), name, value) {
                        log::debug!("middleware: {why}");
                    }
                }
                Ok(())
            }
        }
    }

    fn bus(&mut self, name: &str, change: BusChange) -> Result<(), String> {
        let fail = |e| format!("'{name}': {}", meaning(e));
        if name.starts_with("vca:/") {
            let vca = self.system.find_vca(&text(name)?).map_err(fail)?;
            return match change {
                BusChange::Volume(v) => self.system.vca_volume(vca, v).map_err(fail),
                _ => Err(format!("'{name}': a VCA has only a volume")),
            };
        }
        let bus = self.system.find_bus(&path("bus", name)?).map_err(fail)?;
        match change {
            BusChange::Volume(v) => self.system.bus_volume(bus, v),
            BusChange::Paused(on) => self.system.bus_paused(bus, on),
            BusChange::Muted(on) => self.system.bus_muted(bus, on),
            BusChange::Stop { now } => self.system.bus_stop(bus, now),
        }
        .map_err(fail)
    }

    fn set_master(&mut self, volume: f32) {
        if let Err(e) = self.system.master_volume(volume) {
            log::warn!("middleware: volume: {}", meaning(e));
        }
    }

    fn suspend(&mut self, on: bool) {
        if on != std::mem::replace(&mut self.suspended, on)
            && let Err(e) = self.system.suspend(on)
        {
            log::warn!("middleware: suspend: {}", meaning(e));
        }
    }

    fn update(&mut self, notes: &mut Vec<(VoiceId, Note)>) -> Result<(), String> {
        if self.suspended {
            return Ok(());
        }
        let updated = self.system.update().map_err(|e| format!("update: {}", meaning(e)));
        for (instance, heard) in take_heard() {
            let Some(&voice) = self.by_instance.get(&instance) else { continue };
            notes.push((
                voice,
                match heard {
                    Heard::Marker { name, position } => Note::Marker { name, seconds: position as f32 / 1000.0 },
                    Heard::Beat { bar, beat, tempo } => Note::Beat { bar, beat, tempo },
                },
            ));
        }
        let Self { system, voices, by_instance, .. } = self;
        voices.retain(|&id, v| {
            // Unloading its bank ends an event too: its handle is gone then.
            let ended = system.stopped(v.instance).unwrap_or(true);
            if ended {
                let _ = system.release(v.instance);
                by_instance.remove(&v.instance.number());
                notes.push((id, Note::Ended));
            }
            !ended
        });
        updated
    }
}

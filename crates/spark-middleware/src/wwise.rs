//! Wwise, through the bridge the user compiled.

use std::collections::HashMap;
use std::path::Path;

use spark_core::audio::middleware::{
    Backend, BusChange, EmitterId, Engine, MAX_LISTENERS, Note, Place, Setting, Settings, Target, VoiceId,
};
use spark_core::native::file_name;

use crate::Run;
use crate::ffi::text;
use crate::ffi::wwise::{Failure, RawPlace, Wwise as Sound};

/// Objects of Wwise: the listeners, one for what has no place, then the emitters.
const EARS: u64 = 1;
const NOWHERE: u64 = 100;
const FIRST: u64 = 1000;
/// An event that is asked to end without a hurry, in milliseconds.
const FADE: i32 = 150;

pub(crate) struct Wwise {
    sound: Sound,
    banks: HashMap<String, u32>,
    voices: HashMap<VoiceId, Voice>,
    by_playing: HashMap<u32, VoiceId>,
    ears: usize,
    suspended: bool,
    silent: bool,
}

struct Voice {
    playing: u32,
    event: String,
    object: u64,
}

fn failed(f: Failure) -> String {
    format!("Wwise error (AKRESULT {})", f.0)
}

fn object(emitter: EmitterId) -> u64 {
    if emitter == 0 { NOWHERE } else { FIRST + emitter }
}

fn raw(p: &Place) -> RawPlace {
    RawPlace { position: p.position.into(), forward: p.forward.into(), up: p.up.into() }
}

impl Wwise {
    pub(crate) fn open(folder: &Path, settings: &Settings, run: Run<'_>) -> Result<Self, String> {
        let banks = run.banks.map(|p| text(&p.to_string_lossy())).transpose()?;
        let sound = Sound::start(&folder.join(file_name("spark_wwise")), settings.channels, banks.as_deref())?;
        sound.add(NOWHERE, &text("Spark")?).map_err(failed)?;
        Ok(Self {
            sound,
            banks: HashMap::new(),
            voices: HashMap::new(),
            by_playing: HashMap::new(),
            ears: 0,
            suspended: false,
            silent: run.silent,
        })
    }

    fn voice(&self, voice: VoiceId) -> Result<&Voice, String> {
        self.voices.get(&voice).ok_or_else(|| "the event has ended".into())
    }

    fn write(&self, object: u64, name: &str, value: &Setting) -> Result<(), String> {
        let key = text(name)?;
        match value {
            Setting::Number(v) => self.sound.parameter(&key, *v, object, 0),
            Setting::Label(l) if object == 0 => self.sound.state(&key, &text(l)?),
            Setting::Label(l) => self.sound.switch(&key, &text(l)?, object),
        }
        .map_err(|e| format!("'{name}': {}", failed(e)))
    }
}

impl Backend for Wwise {
    fn engine(&self) -> Engine {
        Engine::Wwise
    }

    fn version(&self) -> String {
        self.sound.version()
    }

    fn load_bank(&mut self, file: &str, bytes: Vec<u8>) -> Result<(), String> {
        let bank = self.sound.load_bank(&bytes).map_err(failed)?;
        self.banks.insert(file.to_string(), bank);
        Ok(())
    }

    fn unload_bank(&mut self, file: &str) -> Result<(), String> {
        self.banks.remove(file).map_or(Ok(()), |b| self.sound.unload_bank(b).map_err(failed))
    }

    fn place(&mut self, emitter: EmitterId, place: Option<&Place>) {
        let id = object(emitter);
        let Some(place) = place else {
            let _ = self.sound.remove(id);
            return;
        };
        // Adding what is there already changes nothing.
        let _ = self.sound.add(id, c"Spark object");
        let _ = self.sound.place(id, &raw(place));
    }

    fn listeners(&mut self, places: &[Place]) -> Result<(), String> {
        let ids: Vec<u64> = (0..places.len().min(MAX_LISTENERS) as u64).map(|i| EARS + i).collect();
        let fail = |e| format!("listeners: {}", failed(e));
        if ids.len() != self.ears {
            for &id in &ids {
                self.sound.add(id, c"Spark listener").map_err(fail)?;
            }
            self.sound.listeners(&ids).map_err(fail)?;
            self.ears = ids.len();
        }
        for (&id, place) in ids.iter().zip(places) {
            self.sound.place(id, &raw(place)).map_err(fail)?;
        }
        Ok(())
    }

    fn start(&mut self, voice: VoiceId, event: &str, emitter: EmitterId, first: &[(String, Setting)]) -> Result<(), String> {
        let id = object(emitter);
        // Switches and parameters of the object count from the first moment.
        for (name, value) in first {
            self.write(id, name, value)?;
        }
        let playing = self.sound.post(&text(event)?, id).map_err(|_| "there is no such event (is its bank loaded, and Init.bnk?)")?;
        self.by_playing.insert(playing, voice);
        self.voices.insert(voice, Voice { playing, event: event.to_string(), object: id });
        Ok(())
    }

    fn stop(&mut self, voice: VoiceId, now: bool) {
        if let Ok(v) = self.voice(voice) {
            self.sound.stop(v.playing, if now { 0 } else { FADE });
        }
    }

    fn set_paused(&mut self, voice: VoiceId, paused: bool) {
        if let Ok(v) = self.voice(voice) {
            self.sound.pause(v.playing, paused);
        }
    }

    fn set_volume(&mut self, _: VoiceId, _: f32) -> Result<(), String> {
        Err("an event of Wwise has no volume of its own: tie the volume to a game parameter in Wwise and set that".into())
    }

    fn set_pitch(&mut self, _: VoiceId, _: f32) -> Result<(), String> {
        Err("an event of Wwise has no pitch of its own: tie the pitch to a game parameter in Wwise and set that".into())
    }

    fn seek(&mut self, voice: VoiceId, seconds: f32) -> Result<(), String> {
        let v = self.voice(voice)?;
        self.sound.seek(&text(&v.event)?, v.object, v.playing, (seconds * 1000.0) as i32).map_err(failed)
    }

    fn time(&self, voice: VoiceId) -> Option<f32> {
        Some(self.sound.position(self.voice(voice).ok()?.playing).ok()? as f32 / 1000.0)
    }

    fn set(&mut self, target: Target, name: &str, value: &Setting) -> Result<(), String> {
        match (target, value) {
            (Target::Game, _) => self.write(0, name, value),
            (Target::Emitter(e), _) => self.write(object(e), name, value),
            (Target::Voice(v), Setting::Number(n)) => {
                self.sound.parameter(&text(name)?, *n, 0, self.voice(v)?.playing).map_err(|e| format!("'{name}': {}", failed(e)))
            }
            // A switch belongs to the object of the event.
            (Target::Voice(v), Setting::Label(_)) => self.write(self.voice(v)?.object, name, value),
        }
    }

    fn bus(&mut self, _: &str, _: BusChange) -> Result<(), String> {
        Err("Wwise changes a bus only by a game parameter or a state: tie the volume of the bus to one in Wwise and set that".into())
    }

    fn set_master(&mut self, volume: f32) {
        if let Err(e) = self.sound.volume(if self.silent { 0.0 } else { volume }) {
            log::warn!("middleware: volume: {}", failed(e));
        }
    }

    fn suspend(&mut self, on: bool) {
        if on != std::mem::replace(&mut self.suspended, on)
            && let Err(e) = self.sound.suspend(on)
        {
            log::warn!("middleware: suspend: {}", failed(e));
        }
    }

    fn update(&mut self, notes: &mut Vec<(VoiceId, Note)>) -> Result<(), String> {
        if self.suspended {
            return Ok(());
        }
        let updated = self.sound.update().map_err(|e| format!("update: {}", failed(e)));
        while let Some(n) = self.sound.next() {
            let Some(&voice) = self.by_playing.get(&n.playing) else { continue };
            notes.push((
                voice,
                match n.kind {
                    1 => {
                        self.by_playing.remove(&n.playing);
                        self.voices.remove(&voice);
                        Note::Ended
                    }
                    2 => Note::Marker { name: n.name(), seconds: self.sound.position(n.playing).unwrap_or(0) as f32 / 1000.0 },
                    3 => Note::Beat { bar: n.bar, beat: n.beat, tempo: n.tempo },
                    _ => continue,
                },
            ));
        }
        updated
    }
}

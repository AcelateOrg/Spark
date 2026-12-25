//! Plays a [`Source`]: volume, place, speed and pauses of a sound that is made while it is heard.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use kira::Frame;
use kira::info::Info;
use kira::sound::{PlaybackState, Sound, SoundData};
use spark_core::PlayParams;
use spark_core::audio::feed::Source;

/// Shortest change of the volume (s): a jump is a click.
const SHORTEST: f32 = 0.005;

#[derive(Default)]
struct Slot {
    to: AtomicU32,
    within: AtomicU32,
}

impl Slot {
    fn new(v: f32) -> Self {
        Self { to: AtomicU32::new(v.to_bits()), within: AtomicU32::new(0) }
    }

    fn set(&self, v: f32, within: f32) {
        self.within.store(within.to_bits(), Relaxed);
        self.to.store(v.to_bits(), Relaxed);
    }
}

struct Shared {
    volume: Slot,
    pan: Slot,
    pitch: Slot,
    /// 1 = goes on, 0 = holds.
    going: Slot,
    stop: AtomicBool,
    over: AtomicBool,
    /// Seconds played, as bits.
    position: AtomicU64,
}

/// A value on its way to what the game asked for.
struct Ramp {
    at: f32,
    to: f32,
    /// Per second.
    speed: f32,
}

impl Ramp {
    fn new(v: f32) -> Self {
        Self { at: v, to: v, speed: 0.0 }
    }

    fn follow(&mut self, slot: &Slot) {
        let to = f32::from_bits(slot.to.load(Relaxed));
        if to != self.to {
            self.to = to;
            self.speed = (to - self.at).abs() / f32::from_bits(slot.within.load(Relaxed)).max(SHORTEST);
        }
    }

    fn step(&mut self, dt: f32) -> f32 {
        let most = self.speed * dt;
        self.at += (self.to - self.at).clamp(-most, most);
        self.at
    }
}

pub(crate) struct FeedData {
    pub source: Box<dyn Source>,
    pub params: PlayParams,
}

pub(crate) struct FeedHandle(Arc<Shared>);

struct FeedSound {
    source: Box<dyn Source>,
    shared: Arc<Shared>,
    volume: Ramp,
    pan: Ramp,
    pitch: Ramp,
    going: Ramp,
    frames: Vec<[f32; 2]>,
    played: f64,
    ended: bool,
}

impl SoundData for FeedData {
    type Error = std::convert::Infallible;
    type Handle = FeedHandle;

    fn into_sound(self) -> Result<(Box<dyn Sound>, FeedHandle), Self::Error> {
        let p = self.params;
        let shared = Arc::new(Shared {
            volume: Slot::new(p.volume),
            pan: Slot::new(p.pan),
            pitch: Slot::new(p.pitch.max(0.01)),
            going: Slot::new(1.0),
            stop: AtomicBool::new(false),
            over: AtomicBool::new(false),
            position: AtomicU64::new(0),
        });
        shared.going.set(1.0, p.fade_in);
        let sound = FeedSound {
            source: self.source,
            shared: shared.clone(),
            volume: Ramp::new(p.volume),
            pan: Ramp::new(p.pan),
            pitch: Ramp::new(p.pitch.max(0.01)),
            going: Ramp::new(if p.fade_in > 0.0 { 0.0 } else { 1.0 }),
            frames: Vec::new(),
            played: 0.0,
            ended: false,
        };
        Ok((Box::new(sound), FeedHandle(shared)))
    }
}

impl Sound for FeedSound {
    fn process(&mut self, out: &mut [Frame], dt: f64, _: &Info) {
        let shared = &self.shared;
        self.volume.follow(&shared.volume);
        self.pan.follow(&shared.pan);
        self.pitch.follow(&shared.pitch);
        self.going.follow(&shared.going);
        let holds = self.going.at <= 0.0 && self.going.to <= 0.0;
        if holds && shared.stop.load(Relaxed) {
            self.ended = true;
        }
        if self.ended || holds {
            out.fill(Frame::ZERO);
            shared.over.store(self.ended, Relaxed);
            return;
        }
        self.frames.resize(out.len(), [0.0; 2]);
        let step = dt as f32;
        let pitch = self.pitch.step(step * out.len() as f32);
        let more = self.source.fill(&mut self.frames, (1.0 / dt).round() as u32, pitch);
        for (o, f) in out.iter_mut().zip(&self.frames) {
            let gain = self.volume.step(step) * self.going.step(step);
            // The middle keeps its level, a side takes it over.
            let pan = self.pan.step(step);
            *o = Frame::new(f[0] * gain * (1.0 - pan).min(1.0), f[1] * gain * (1.0 + pan).min(1.0));
        }
        self.played += dt * out.len() as f64 * f64::from(pitch);
        shared.position.store(self.played.to_bits(), Relaxed);
        self.ended = !more;
        shared.over.store(self.ended, Relaxed);
    }

    fn finished(&self) -> bool {
        self.ended
    }
}

impl FeedHandle {
    pub fn position(&self) -> f64 {
        f64::from_bits(self.0.position.load(Relaxed))
    }

    pub fn state(&self) -> PlaybackState {
        let going = f32::from_bits(self.0.going.to.load(Relaxed)) > 0.0;
        match (self.0.over.load(Relaxed), self.0.stop.load(Relaxed)) {
            (true, _) => PlaybackState::Stopped,
            (_, true) => PlaybackState::Stopping,
            _ if going => PlaybackState::Playing,
            _ => PlaybackState::Paused,
        }
    }

    pub fn stop(&self, fade: f32) {
        self.0.going.set(0.0, fade);
        self.0.stop.store(true, Relaxed);
    }

    pub fn hold(&self, on: bool, fade: f32) {
        if !self.0.stop.load(Relaxed) {
            self.0.going.set(if on { 0.0 } else { 1.0 }, fade);
        }
    }

    pub fn set_volume(&self, v: f32, fade: f32) {
        self.0.volume.set(v, fade);
    }

    pub fn set_pitch(&self, v: f32, fade: f32) {
        self.0.pitch.set(v, fade);
    }

    pub fn set_pan(&self, v: f32) {
        self.0.pan.set(v, 0.02);
    }
}

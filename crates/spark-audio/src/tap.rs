//! Listens to everything the game plays, for a recording. The main track ends in a [`TapBuilder`] effect that costs one
//! atomic read while nobody listens. The volume of the speakers comes after it and is not in the recording.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use kira::Frame;
use kira::effect::{Effect, EffectBuilder};
use kira::info::Info;

/// More than this (samples) waits for nobody: the listener is gone or stuck.
const MOST: usize = 48_000 * 4;

static ON: AtomicBool = AtomicBool::new(false);
static HEARD: Mutex<Heard> = Mutex::new(Heard { rate: 48_000, samples: Vec::new() });

/// Stereo samples since the last look.
pub struct Heard {
    pub rate: u32,
    pub samples: Vec<[f32; 2]>,
}

fn heard() -> std::sync::MutexGuard<'static, Heard> {
    HEARD.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Starts or stops listening; what was heard before is forgotten.
pub fn listen(on: bool) {
    heard().samples.clear();
    ON.store(on, Ordering::Release);
}

/// What was played since the last call.
pub fn take() -> Heard {
    let mut h = heard();
    Heard { rate: h.rate, samples: std::mem::take(&mut h.samples) }
}

pub(crate) struct TapBuilder;

struct Tap {
    rate: u32,
    /// Waits here while the listener holds the lock: the sound thread must not wait for it.
    late: Vec<[f32; 2]>,
}

impl EffectBuilder for TapBuilder {
    type Handle = ();

    fn build(self) -> (Box<dyn Effect>, ()) {
        (Box::new(Tap { rate: 48_000, late: Vec::with_capacity(8192) }), ())
    }
}

impl Effect for Tap {
    fn init(&mut self, sample_rate: u32, _: usize) {
        self.rate = sample_rate;
    }

    fn on_change_sample_rate(&mut self, sample_rate: u32) {
        self.rate = sample_rate;
        self.late.clear();
    }

    fn process(&mut self, input: &mut [Frame], _: f64, _: &Info) {
        if !ON.load(Ordering::Acquire) {
            self.late.clear();
            return;
        }
        self.late.extend(input.iter().map(|f| [f.left, f.right]));
        if let Ok(mut h) = HEARD.try_lock() {
            if h.rate != self.rate {
                h.samples.clear();
                h.rate = self.rate;
            }
            if h.samples.len() < MOST {
                h.samples.extend_from_slice(&self.late);
            }
            self.late.clear();
        }
    }
}

/// Gives back what a listener took and could not use: it is in front of the next [`take`].
pub fn put_back(mut old: Heard) {
    let mut h = heard();
    if old.rate == h.rate && old.samples.len() < MOST {
        old.samples.append(&mut h.samples);
        h.samples = old.samples;
    }
}

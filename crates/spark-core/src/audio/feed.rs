//! Sounds that are made while they are heard: synthesis, samples from a script, the voice of another player.

use std::sync::{Arc, Mutex};

/// Makes samples on the audio thread, so it must neither wait nor take long.
pub trait Source: Send {
    /// Overwrites `out` with the next frames (left, right) for a device of `rate` frames per second. `pitch` is the playback
    /// speed of the sound. False: this was the end.
    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32, pitch: f32) -> bool;
}

/// A [`Source`] on its way to the backend. The first one who asks gets it.
#[derive(Clone)]
pub struct Feed(Arc<Mutex<Option<Box<dyn Source>>>>);

impl Feed {
    pub fn new(source: Box<dyn Source>) -> Self {
        Self(Arc::new(Mutex::new(Some(source))))
    }

    pub fn take(&self) -> Option<Box<dyn Source>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Feed")
    }
}

impl PartialEq for Feed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Samples in memory, one channel.
pub struct Samples {
    samples: Arc<[f32]>,
    rate: f64,
    at: f64,
    looped: bool,
}

impl Samples {
    pub fn new(samples: impl Into<Arc<[f32]>>, rate: f64, looped: bool) -> Self {
        Self { samples: samples.into(), rate, at: 0.0, looped }
    }
}

impl Source for Samples {
    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32, pitch: f32) -> bool {
        let len = self.samples.len();
        if len == 0 {
            out.fill([0.0; 2]);
            return false;
        }
        let step = self.rate / f64::from(rate) * f64::from(pitch);
        let get = |i: usize| match self.looped {
            true => self.samples[i % len],
            false => self.samples.get(i).copied().unwrap_or(0.0),
        };
        for o in out {
            let i = self.at as usize;
            let t = (self.at - i as f64) as f32;
            *o = [get(i) + (get(i + 1) - get(i)) * t; 2];
            self.at += step;
            if self.looped && self.at >= len as f64 {
                self.at %= len as f64;
            }
        }
        self.looped || self.at < len as f64
    }
}

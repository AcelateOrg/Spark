//! A small synthesizer: a [`Patch`] says how a sound is made, [`Synth`] makes it.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use super::feed::Source;

/// Most oscillators of a patch.
pub const MAX_WAVES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wave {
    Sine,
    Triangle,
    Saw,
    Square,
    /// Every frequency equally loud.
    Noise,
    /// Less of the highs: rain, a waterfall.
    Pink,
    /// Even less: wind, distant thunder.
    Brown,
}

impl Wave {
    pub const NAMES: [(&'static str, Self); 7] = [
        ("sine", Self::Sine),
        ("triangle", Self::Triangle),
        ("saw", Self::Saw),
        ("square", Self::Square),
        ("noise", Self::Noise),
        ("pink", Self::Pink),
        ("brown", Self::Brown),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(n, _)| *n == name).map(|(_, w)| *w)
    }
}

/// One oscillator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oscillator {
    pub wave: Wave,
    /// Times the frequency of the patch.
    pub ratio: f32,
    pub volume: f32,
    /// Share of the period a square is up, 0..1.
    pub pulse: f32,
}

impl Default for Oscillator {
    fn default() -> Self {
        Self { wave: Wave::Sine, ratio: 1.0, volume: 1.0, pulse: 0.5 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    Lowpass,
    Highpass,
    Bandpass,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Filter {
    pub kind: FilterKind,
    /// Hz.
    pub cutoff: f32,
    /// 0.7 is neutral, more whistles at the cutoff.
    pub q: f32,
    /// Octaves the envelope opens it by.
    pub envelope: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub waves: Vec<Oscillator>,
    /// Hz.
    pub frequency: f32,
    /// Seconds up, down to `sustain` (0..1), and away after the end.
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    /// Seconds until the release begins; `None`: until told.
    pub length: Option<f32>,
    /// The frequency glides here (Hz) within so many seconds.
    pub sweep: Option<(f32, f32)>,
    /// Times a second, semitones.
    pub vibrato: (f32, f32),
    /// Times a second, 0..1.
    pub tremolo: (f32, f32),
    /// A sine bends the phase: its frequency as a multiple, how much, and seconds until half of it is left (0 = stays).
    pub fm: (f32, f32, f32),
    /// Semitones played one after another, and how many a second.
    pub arpeggio: (Vec<f32>, f32),
    pub filter: Option<Filter>,
    /// Overdrive in decibels.
    pub drive: f32,
    pub seed: u32,
}

impl Default for Patch {
    fn default() -> Self {
        Self {
            waves: vec![Oscillator::default()],
            frequency: 440.0,
            attack: 0.005,
            decay: 0.0,
            sustain: 1.0,
            release: 0.05,
            length: None,
            sweep: None,
            vibrato: (0.0, 0.0),
            tremolo: (0.0, 0.0),
            fm: (1.0, 0.0, 0.0),
            arpeggio: (Vec::new(), 0.0),
            filter: None,
            drive: 0.0,
            seed: 1,
        }
    }
}

/// What the game turns while the sound plays.
#[derive(Debug)]
pub struct Knobs {
    frequency: AtomicU32,
    cutoff: AtomicU32,
    fm: AtomicU32,
    released: AtomicBool,
}

macro_rules! knobs {
    ($($get:ident $set:ident)*) => {$(
        pub fn $get(&self) -> f32 {
            f32::from_bits(self.$get.load(Relaxed))
        }
        pub fn $set(&self, v: f32) {
            self.$get.store(v.to_bits(), Relaxed);
        }
    )*};
}

impl Knobs {
    knobs! { frequency set_frequency cutoff set_cutoff fm set_fm }

    /// The key is let go: the sound ends within the release time.
    pub fn release(&self) {
        self.released.store(true, Relaxed);
    }

    pub fn is_released(&self) -> bool {
        self.released.load(Relaxed)
    }
}

struct Tone {
    osc: Oscillator,
    phase: f32,
    noise: Noise,
}

pub struct Synth {
    patch: Patch,
    knobs: Arc<Knobs>,
    tones: Vec<Tone>,
    /// Seconds since the start.
    time: f64,
    /// The envelope, and what it was when the release began.
    level: f32,
    let_go: Option<(f64, f32)>,
    frequency: f32,
    cutoff: f32,
    fm: f32,
    fm_phase: f32,
    /// State of the filter.
    low: f32,
    band: f32,
    /// Coefficients, worked out every few samples.
    tuned: (f32, f32),
}

/// Samples between two looks at the filter.
const FILTER_EVERY: usize = 16;
/// Seconds a turned knob takes: no zipper noise.
const SMOOTH: f32 = 0.01;

impl Synth {
    pub fn new(patch: Patch) -> (Self, Arc<Knobs>) {
        let cutoff = patch.filter.map_or(20_000.0, |f| f.cutoff);
        let knobs = Arc::new(Knobs {
            frequency: AtomicU32::new(patch.frequency.to_bits()),
            cutoff: AtomicU32::new(cutoff.to_bits()),
            fm: AtomicU32::new(patch.fm.1.to_bits()),
            released: AtomicBool::new(false),
        });
        let seed = patch.seed;
        let tones = patch.waves.iter().take(MAX_WAVES).enumerate();
        let tones = tones.map(|(i, &osc)| Tone { osc, phase: 0.0, noise: Noise::new(seed.wrapping_add(i as u32 * 7919)) }).collect();
        let synth = Self {
            tones,
            time: 0.0,
            level: 0.0,
            let_go: None,
            frequency: patch.frequency,
            cutoff,
            fm: patch.fm.1,
            fm_phase: 0.0,
            low: 0.0,
            band: 0.0,
            tuned: (0.0, 1.0),
            knobs: knobs.clone(),
            patch,
        };
        (synth, knobs)
    }

    /// The whole sound at once, one channel; a patch without a length is let go after `seconds`.
    pub fn render(patch: Patch, seconds: f32, rate: u32) -> Vec<f32> {
        let mut patch = patch;
        let length = patch.length.unwrap_or(seconds).min(seconds);
        patch.length = Some(length);
        let total = ((length + patch.release) * rate as f32) as usize + 1;
        let (mut synth, _) = Self::new(patch);
        let mut frames = vec![[0.0; 2]; total];
        synth.fill(&mut frames, rate, 1.0);
        frames.into_iter().map(|f| f[0]).collect()
    }

    /// The envelope at the current time.
    fn envelope(&mut self) -> f32 {
        let (p, t) = (&self.patch, self.time as f32);
        if self.let_go.is_none() && (self.knobs.is_released() || p.length.is_some_and(|l| t >= l)) {
            self.let_go = Some((self.time, self.level));
        }
        self.level = match self.let_go {
            Some((since, from)) => {
                let t = (self.time - since) as f32;
                if t >= p.release { 0.0 } else { from * (1.0 - t / p.release).powi(2) }
            }
            None if t < p.attack => t / p.attack,
            // Down to a hundredth of the way within the decay.
            None if p.decay > 0.0 => p.sustain + (1.0 - p.sustain) * (-(t - p.attack) / p.decay * 4.6).exp(),
            None => p.sustain,
        };
        self.level
    }

    fn tune(&mut self, f: &Filter, rate: f32) {
        let cutoff = (self.cutoff * (f.envelope * self.level).exp2()).clamp(10.0, rate * 0.45);
        self.tuned = ((PI * cutoff / rate).tan(), 1.0 / f.q.max(0.05));
    }

    /// One step of a state variable filter that stays stable at any cutoff.
    fn filter(&mut self, x: f32, kind: FilterKind) -> f32 {
        let (g, k) = self.tuned;
        let high = (x - (k + g) * self.band - self.low) / (1.0 + g * (g + k));
        let band = g * high + self.band;
        let low = g * band + self.low;
        self.band = g * high + band;
        self.low = g * band + low;
        match kind {
            FilterKind::Lowpass => low,
            FilterKind::Highpass => high,
            FilterKind::Bandpass => band * k,
        }
    }
}

impl Source for Synth {
    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32, pitch: f32) -> bool {
        let rate = rate as f32;
        let dt = 1.0 / f64::from(rate);
        let smooth = 1.0 - (-1.0 / (SMOOTH * rate)).exp();
        let (frequency, cutoff, fm) = (self.knobs.frequency(), self.knobs.cutoff(), self.knobs.fm());
        let loudness = 1.0 / self.tones.iter().map(|t| t.osc.volume.abs()).sum::<f32>().max(1.0);
        let gain = 10f32.powf(self.patch.drive / 20.0);
        let release = f64::from(self.patch.release);
        for (i, frame) in out.iter_mut().enumerate() {
            let level = self.envelope();
            self.frequency += (frequency - self.frequency) * smooth;
            self.cutoff += (cutoff - self.cutoff) * smooth;
            self.fm += (fm - self.fm) * smooth;
            let t = self.time as f32;
            let p = &self.patch;
            let mut f = self.frequency * pitch;
            if let Some((to, within)) = p.sweep {
                let way = if within > 0.0 { (t / within).min(1.0) } else { 1.0 };
                // Even for the ear: the same time for every octave.
                f *= (to / p.frequency.max(1e-3)).max(1e-6).powf(way);
            }
            let mut semitones = p.vibrato.1 * (TAU * (p.vibrato.0 * t).fract()).sin();
            if !p.arpeggio.0.is_empty() {
                semitones += p.arpeggio.0[(t * p.arpeggio.1) as usize % p.arpeggio.0.len()];
            }
            if semitones != 0.0 {
                f *= (semitones / 12.0).exp2();
            }
            let bend = if self.fm != 0.0 {
                self.fm_phase = (self.fm_phase + f * p.fm.0 / rate).fract();
                let fade = if p.fm.2 > 0.0 { (-t / p.fm.2).exp2() } else { 1.0 };
                (TAU * self.fm_phase).sin() * self.fm * fade / TAU
            } else {
                0.0
            };
            let mut x = 0.0;
            for tone in &mut self.tones {
                let step = (f * tone.osc.ratio / rate).clamp(0.0, 0.5);
                tone.phase = (tone.phase + step).fract();
                x += tone.osc.volume * sample(&mut tone.noise, tone.osc, (tone.phase + bend).rem_euclid(1.0), step);
            }
            x *= loudness;
            if let Some(filter) = self.patch.filter {
                if i % FILTER_EVERY == 0 {
                    self.tune(&filter, rate);
                }
                x = self.filter(x, filter.kind);
            }
            if gain != 1.0 {
                x = (x * gain).tanh();
            }
            let (times, depth) = self.patch.tremolo;
            let tremble = 1.0 - depth * (0.5 - 0.5 * (TAU * (times * t).fract()).cos());
            *frame = [x * level * tremble; 2];
            self.time += dt;
        }
        !self.let_go.is_some_and(|(since, _)| self.time - since >= release)
    }
}

/// Rounds off the jump of a saw or a square, which would ring below its own tone otherwise (PolyBLEP).
fn blep(phase: f32, step: f32) -> f32 {
    if phase < step {
        let t = phase / step;
        t + t - t * t - 1.0
    } else if phase > 1.0 - step {
        let t = (phase - 1.0) / step;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

fn sample(noise: &mut Noise, osc: Oscillator, phase: f32, step: f32) -> f32 {
    match osc.wave {
        Wave::Sine => (TAU * phase).sin(),
        Wave::Triangle => 1.0 - 4.0 * ((phase + 0.25).fract() - 0.5).abs(),
        Wave::Saw => 2.0 * phase - 1.0 - blep(phase, step),
        Wave::Square => {
            let up = osc.pulse.clamp(0.01, 0.99);
            let raw = if phase < up { 1.0 } else { -1.0 };
            raw + blep(phase, step) - blep((phase - up).rem_euclid(1.0), step)
        }
        Wave::Noise => noise.white(),
        Wave::Pink => noise.pink(),
        Wave::Brown => noise.brown(),
    }
}

struct Noise {
    state: u32,
    pink: [f32; 3],
    brown: f32,
}

impl Noise {
    fn new(seed: u32) -> Self {
        Self { state: seed.wrapping_mul(0x9E37_79B9) | 1, pink: [0.0; 3], brown: 0.0 }
    }

    fn white(&mut self) -> f32 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        self.state as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// Paul Kellet's three poles.
    fn pink(&mut self) -> f32 {
        let w = self.white();
        self.pink[0] = 0.997_65 * self.pink[0] + w * 0.099_046;
        self.pink[1] = 0.963 * self.pink[1] + w * 0.296_516_4;
        self.pink[2] = 0.57 * self.pink[2] + w * 1.052_691_3;
        (self.pink.iter().sum::<f32>() + w * 0.1848) * 0.25
    }

    fn brown(&mut self) -> f32 {
        self.brown = (self.brown + self.white() * 0.02) / 1.02;
        self.brown * 3.5
    }
}

//! Effects of a bus: distortion, pitch shift, chorus, phaser and limiter. An effect nobody hears costs nothing. The
//! values come over lock-free, and memory is only allocated when the sample rate changes.
use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use kira::{
    Frame,
    effect::{Effect, EffectBuilder},
    info::Info,
};

/// Values of an effect; the first one is how much of it is heard.
struct Values<const N: usize> {
    to: [AtomicU32; N],
    fade: AtomicU32,
}

#[derive(Clone)]
pub(crate) struct EffectHandle<const N: usize>(Arc<Values<N>>);

impl<const N: usize> EffectHandle<N> {
    pub fn set(&self, to: [f32; N], fade: f32) {
        self.0.fade.store(fade.max(0.005).to_bits(), Ordering::Relaxed);
        for (slot, v) in self.0.to.iter().zip(to) {
            slot.store(v.to_bits(), Ordering::Relaxed);
        }
    }
}

/// What an effect makes of a sound.
pub(crate) trait Sound<const N: usize>: Default + Send + 'static {
    /// Starts anew with empty memory.
    fn reset(&mut self, rate: f32);
    /// Forgets what it has heard.
    fn clear(&mut self);
    fn next(&mut self, x: Frame, values: &[f32; N]) -> Frame;
}

/// Builds an effect that starts with these values.
pub(crate) struct Build<T, const N: usize>(pub [f32; N], std::marker::PhantomData<T>);

impl<T, const N: usize> Build<T, N> {
    pub fn new(values: [f32; N]) -> Self {
        Self(values, std::marker::PhantomData)
    }
}

impl<T: Sound<N>, const N: usize> EffectBuilder for Build<T, N> {
    type Handle = EffectHandle<N>;
    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        let values =
            Arc::new(Values { to: self.0.map(|v| AtomicU32::new(v.to_bits())), fade: AtomicU32::new(0.005f32.to_bits()) });
        (Box::new(Running { values: values.clone(), now: self.0, idle: true, sound: T::default() }), EffectHandle(values))
    }
}

struct Running<T, const N: usize> {
    values: Arc<Values<N>>,
    now: [f32; N],
    idle: bool,
    sound: T,
}

impl<T: Sound<N>, const N: usize> Effect for Running<T, N> {
    fn init(&mut self, sample_rate: u32, _: usize) {
        self.sound.reset(sample_rate.max(1) as f32);
    }
    fn on_change_sample_rate(&mut self, sample_rate: u32) {
        self.sound.reset(sample_rate.max(1) as f32);
    }
    fn process(&mut self, input: &mut [Frame], dt: f64, _: &Info) {
        let to: [f32; N] = std::array::from_fn(|i| f32::from_bits(self.values.to[i].load(Ordering::Relaxed)));
        if to[0] <= 0.0 && self.now[0] < 1e-4 {
            (self.now, self.idle) = (to, true);
            return;
        }
        if std::mem::take(&mut self.idle) {
            self.sound.clear();
        }
        let fade = f32::from_bits(self.values.fade.load(Ordering::Relaxed));
        let alpha = 1.0 - (-(dt as f32) / fade).exp();
        for x in input {
            for (now, to) in self.now.iter_mut().zip(to) {
                *now += (to - *now) * alpha;
            }
            let wet = self.sound.next(*x, &self.now);
            *x = *x * (1.0 - self.now[0]) + wet * self.now[0];
        }
    }
}

/// The last moments of a sound.
#[derive(Default)]
struct Memory {
    frames: Vec<Frame>,
    at: usize,
}

impl Memory {
    fn reset(&mut self, frames: f32) {
        *self = Self { frames: vec![Frame::ZERO; frames.ceil() as usize + 2], at: 0 };
    }
    fn clear(&mut self) {
        self.frames.fill(Frame::ZERO);
    }
    fn push(&mut self, x: Frame) {
        self.at = (self.at + 1) % self.frames.len();
        self.frames[self.at] = x;
    }
    /// The sound `delay` frames ago.
    fn past(&self, delay: f32) -> Frame {
        let len = self.frames.len();
        let delay = delay.clamp(0.0, (len - 2) as f32);
        let whole = delay as usize;
        let part = delay - whole as f32;
        let (a, b) = (self.frames[(self.at + len - whole) % len], self.frames[(self.at + len - whole - 1) % len]);
        a * (1.0 - part) + b * part
    }
}

/// `[mix, drive]`; the drive is a factor.
#[derive(Default)]
pub(crate) struct Distortion;

impl Sound<2> for Distortion {
    fn reset(&mut self, _: f32) {}
    fn clear(&mut self) {}
    fn next(&mut self, x: Frame, &[_, drive]: &[f32; 2]) -> Frame {
        // Overdrive makes everything loud; the root takes back about as much as was won.
        let level = 1.0 / drive.max(1.0).sqrt();
        Frame::new((x.left * drive).tanh() * level, (x.right * drive).tanh() * level)
    }
}

/// `[mix, ratio]`: two playheads take turns in the last moments of the sound, faster or slower than they were recorded.
#[derive(Default)]
pub(crate) struct PitchShift {
    memory: Memory,
    window: f32,
    phase: f32,
}

const PITCH_WINDOW: f32 = 0.06;

impl Sound<2> for PitchShift {
    fn reset(&mut self, rate: f32) {
        self.window = rate * PITCH_WINDOW;
        self.memory.reset(self.window);
    }
    fn clear(&mut self) {
        self.memory.clear();
    }
    fn next(&mut self, x: Frame, &[_, ratio]: &[f32; 2]) -> Frame {
        self.memory.push(x);
        self.phase = (self.phase + (1.0 - ratio) / self.window).rem_euclid(1.0);
        let other = (self.phase + 0.5).fract();
        let share = (PI * self.phase).sin().powi(2);
        self.memory.past(self.phase * self.window) * share + self.memory.past(other * self.window) * (1.0 - share)
    }
}

/// `[mix, rate, depth]`: three voices a little behind, each swaying in time.
#[derive(Default)]
pub(crate) struct Chorus {
    memory: Memory,
    rate: f32,
    phase: f32,
}

impl Sound<3> for Chorus {
    fn reset(&mut self, rate: f32) {
        self.rate = rate;
        self.memory.reset(rate * 0.05);
    }
    fn clear(&mut self) {
        self.memory.clear();
    }
    fn next(&mut self, x: Frame, &[_, rate, depth]: &[f32; 3]) -> Frame {
        self.memory.push(x);
        self.phase = (self.phase + rate / self.rate).fract();
        let mut out = Frame::ZERO;
        for voice in 0..3 {
            let turn = self.phase + voice as f32 / 3.0;
            let behind = |turn: f32| (0.014 + 0.005 * voice as f32 + 0.006 * depth * (TAU * turn).sin()) * self.rate;
            // The ears hear it at different moments: that makes it wide.
            out.left += self.memory.past(behind(turn)).left;
            out.right += self.memory.past(behind(turn + 0.25)).right;
        }
        out * 0.58
    }
}

/// `[mix, rate, feedback]`: notches that wander through the sound.
#[derive(Default)]
pub(crate) struct Phaser {
    rate: f32,
    phase: f32,
    /// What every stage remembers, for both ears.
    stages: [Frame; 6],
    last: Frame,
    turn: Frame,
    until: u32,
}

impl Sound<3> for Phaser {
    fn reset(&mut self, rate: f32) {
        *self = Self { rate, ..Self::default() };
    }
    fn clear(&mut self) {
        (self.stages, self.last) = Default::default();
    }
    fn next(&mut self, x: Frame, &[_, rate, feedback]: &[f32; 3]) -> Frame {
        self.phase = (self.phase + rate / self.rate).fract();
        if self.until == 0 {
            self.until = 16;
            let turn = |phase: f32| {
                let hz = 300.0 * 10f32.powf(0.5 + 0.5 * (TAU * phase).sin());
                let t = (PI * (hz / self.rate).min(0.45)).tan();
                (t - 1.0) / (t + 1.0)
            };
            self.turn = Frame::new(turn(self.phase), turn(self.phase + 0.2));
        }
        self.until -= 1;
        let mut y = x + self.last * feedback;
        for z in &mut self.stages {
            let out = Frame::new(self.turn.left * y.left + z.left, self.turn.right * y.right + z.right);
            *z = Frame::new(y.left - self.turn.left * out.left, y.right - self.turn.right * out.right);
            y = out;
        }
        self.last = y;
        (x + y) * 0.5
    }
}

/// `[mix, ceiling]`: turns loud moments down shortly before they come.
#[derive(Default)]
pub(crate) struct Limiter {
    memory: Memory,
    ahead: f32,
    fall: f32,
    rise: f32,
    held: f32,
    gain: f32,
    hold: u32,
}

const LIMITER_AHEAD: f32 = 0.004;

impl Sound<2> for Limiter {
    fn reset(&mut self, rate: f32) {
        self.ahead = (rate * LIMITER_AHEAD).floor();
        self.memory.reset(self.ahead);
        self.fall = 1.0 - (-5.0 / self.ahead.max(1.0)).exp();
        self.rise = 1.0 - (-1.0 / (0.12 * rate)).exp();
        (self.held, self.gain) = (1.0, 1.0);
    }
    fn clear(&mut self) {
        self.memory.clear();
        (self.held, self.gain) = (1.0, 1.0);
    }
    fn next(&mut self, x: Frame, &[_, ceiling]: &[f32; 2]) -> Frame {
        self.memory.push(x);
        let peak = x.left.abs().max(x.right.abs());
        let need = if peak > ceiling { ceiling / peak } else { 1.0 };
        if need <= self.held {
            (self.held, self.hold) = (need, self.ahead as u32);
        } else if self.hold > 0 {
            self.hold -= 1;
        } else {
            self.held = (self.held + (1.0 - self.held) * self.rise).min(need);
        }
        self.gain += (self.held - self.gain) * self.fall;
        let y = self.memory.past(self.ahead) * self.gain;
        Frame::new(y.left.clamp(-ceiling, ceiling), y.right.clamp(-ceiling, ceiling))
    }
}

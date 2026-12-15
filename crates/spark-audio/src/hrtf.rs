//! Analytic binaural filter with interaural delay and frequency-dependent head shadow.
//! The filter is intended for headphones and uses a generic head, rather than a measured individual HRIR.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use kira::{
    Frame,
    effect::{Effect, EffectBuilder},
    info::Info,
};

struct Direction {
    x: AtomicU32,
    y: AtomicU32,
    z: AtomicU32,
}

#[derive(Clone)]
pub(crate) struct HrtfHandle(Arc<Direction>);

impl HrtfHandle {
    pub fn set(&self, x: f32, y: f32, z: f32) {
        self.0.x.store(x.to_bits(), Ordering::Relaxed);
        self.0.y.store(y.to_bits(), Ordering::Relaxed);
        self.0.z.store(z.to_bits(), Ordering::Relaxed);
    }
}

pub(crate) struct HrtfBuilder;

impl EffectBuilder for HrtfBuilder {
    type Handle = HrtfHandle;

    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        let direction = Arc::new(Direction {
            x: AtomicU32::new(0.0f32.to_bits()),
            y: AtomicU32::new(0.0f32.to_bits()),
            z: AtomicU32::new(1.0f32.to_bits()),
        });
        (
            Box::new(Hrtf {
                direction: direction.clone(),
                history: vec![0.0; 2048],
                cursor: 0,
                rate: 48_000,
                x: 0.0,
                y: 0.0,
                z: 1.0,
                left: 0.0,
                right: 0.0,
            }),
            HrtfHandle(direction),
        )
    }
}

struct Hrtf {
    direction: Arc<Direction>,
    history: Vec<f32>,
    cursor: usize,
    rate: u32,
    x: f32,
    y: f32,
    z: f32,
    left: f32,
    right: f32,
}

impl Effect for Hrtf {
    fn init(&mut self, sample_rate: u32, _: usize) {
        self.rate = sample_rate.max(1);
    }
    fn on_change_sample_rate(&mut self, sample_rate: u32) {
        self.rate = sample_rate.max(1);
        self.history.fill(0.0);
        self.cursor = 0;
        self.left = 0.0;
        self.right = 0.0;
    }
    fn process(&mut self, input: &mut [Frame], dt: f64, _: &Info) {
        let read = |value: &AtomicU32| f32::from_bits(value.load(Ordering::Relaxed)).clamp(-1.0, 1.0);
        let (x, y, z) = (read(&self.direction.x), read(&self.direction.y), read(&self.direction.z));
        let smooth = 1.0 - (-(dt as f32) / 0.015).exp();
        let len = self.history.len();
        for sample in input {
            self.x += (x - self.x) * smooth;
            self.y += (y - self.y) * smooth;
            self.z += (z - self.z) * smooth;
            let mono = (sample.left + sample.right) * 0.5;
            self.history[self.cursor] = mono;
            let delay = (self.x.abs() * 0.00065 * self.rate as f32).min((len - 2) as f32);
            let whole = delay.floor() as usize;
            let fraction = delay - whole as f32;
            let delayed = self.history[(self.cursor + len - whole) % len] * (1.0 - fraction)
                + self.history[(self.cursor + len - whole - 1) % len] * fraction;
            let (left_input, right_input) = if self.x >= 0.0 { (delayed, mono) } else { (mono, delayed) };
            // The far ear loses more high frequencies; rear and elevated sources alter the spectrum too.
            let rear = (1.0 - self.z) * 0.5;
            let spectral = (1.0 - 0.18 * rear - 0.08 * self.y.abs()).clamp(0.5, 1.0);
            let shadow = self.x.abs();
            let cutoff_left = if self.x >= 0.0 { 1.0 - 0.8 * shadow } else { 1.0 };
            let cutoff_right = if self.x < 0.0 { 1.0 - 0.8 * shadow } else { 1.0 };
            let alpha_left = 1.0 - (-std::f32::consts::TAU * 18_000.0 * cutoff_left * spectral / self.rate as f32).exp();
            let alpha_right = 1.0 - (-std::f32::consts::TAU * 18_000.0 * cutoff_right * spectral / self.rate as f32).exp();
            self.left += (left_input - self.left) * alpha_left;
            self.right += (right_input - self.right) * alpha_right;
            sample.left = self.left * (1.0 - 0.28 * self.x.max(0.0));
            sample.right = self.right * (1.0 - 0.28 * (-self.x).max(0.0));
            self.cursor = (self.cursor + 1) % len;
        }
    }
}

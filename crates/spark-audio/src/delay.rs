//! Adjustable stereo feedback delay. Control updates are lock-free; the audio
//! callback allocates only when the device sample rate changes.
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use kira::{
    Frame,
    effect::{Effect, EffectBuilder},
    info::Info,
};

const MAX_SECONDS: f32 = 2.0;

struct Parameters {
    time: AtomicU32,
    feedback: AtomicU32,
    mix: AtomicU32,
    smoothing: AtomicU32,
}

#[derive(Clone)]
pub(crate) struct DelayHandle(Arc<Parameters>);

impl DelayHandle {
    pub fn set(&self, time: f32, feedback: f32, mix: f32, fade: f32) {
        self.0.smoothing.store(fade.max(0.005).to_bits(), Ordering::Relaxed);
        self.0.time.store(time.to_bits(), Ordering::Relaxed);
        self.0.feedback.store(feedback.to_bits(), Ordering::Relaxed);
        self.0.mix.store(mix.to_bits(), Ordering::Relaxed);
    }
}

pub(crate) struct DelayBuilder;

impl EffectBuilder for DelayBuilder {
    type Handle = DelayHandle;
    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        let parameters = Arc::new(Parameters {
            time: AtomicU32::new(0.5f32.to_bits()),
            feedback: AtomicU32::new(0.0f32.to_bits()),
            mix: AtomicU32::new(0.0f32.to_bits()),
            smoothing: AtomicU32::new(0.005f32.to_bits()),
        });
        (
            Box::new(Delay {
                parameters: parameters.clone(),
                buffer: Vec::new(),
                cursor: 0,
                rate: 48_000,
                time: 0.5,
                feedback: 0.0,
                mix: 0.0,
            }),
            DelayHandle(parameters),
        )
    }
}

struct Delay {
    parameters: Arc<Parameters>,
    buffer: Vec<Frame>,
    cursor: usize,
    rate: u32,
    time: f32,
    feedback: f32,
    mix: f32,
}

impl Effect for Delay {
    fn init(&mut self, sample_rate: u32, _: usize) {
        self.on_change_sample_rate(sample_rate);
    }
    fn on_change_sample_rate(&mut self, sample_rate: u32) {
        self.rate = sample_rate.max(1);
        self.buffer = vec![Frame::ZERO; (self.rate as f32 * MAX_SECONDS).ceil() as usize + 2];
        self.cursor = 0;
    }
    fn process(&mut self, input: &mut [Frame], dt: f64, _: &Info) {
        if self.buffer.is_empty() {
            return;
        }
        let get = |value: &AtomicU32| f32::from_bits(value.load(Ordering::Relaxed));
        let target_time = get(&self.parameters.time).clamp(0.001, MAX_SECONDS);
        let target_feedback = get(&self.parameters.feedback).clamp(0.0, 0.99);
        let target_mix = get(&self.parameters.mix).clamp(0.0, 1.0);
        let smooth = get(&self.parameters.smoothing).max(0.005);
        let alpha = 1.0 - (-(dt as f32) / smooth).exp();
        let len = self.buffer.len();
        for sample in input {
            self.time += (target_time - self.time) * alpha;
            self.feedback += (target_feedback - self.feedback) * alpha;
            self.mix += (target_mix - self.mix) * alpha;
            let delay = (self.time * self.rate as f32).clamp(1.0, (len - 2) as f32);
            let whole = delay.floor() as usize;
            let fraction = delay - whole as f32;
            let a = self.buffer[(self.cursor + len - whole) % len];
            let b = self.buffer[(self.cursor + len - whole - 1) % len];
            let delayed = a * (1.0 - fraction) + b * fraction;
            self.buffer[self.cursor] = *sample + delayed * self.feedback;
            *sample = *sample * (1.0 - self.mix) + delayed * self.mix;
            self.cursor = (self.cursor + 1) % len;
        }
    }
}

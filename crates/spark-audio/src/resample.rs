//! What a microphone hears, at the rate the engine works with.

use spark_core::audio::microphone::RATE;

/// To [`RATE`], in a straight line between samples; from a higher rate the average of what falls together.
pub struct Resample {
    step: f64,
    at: f64,
    last: f32,
    sum: f32,
    count: u32,
}

impl Resample {
    pub fn new(rate: u32) -> Self {
        Self { step: f64::from(rate) / f64::from(RATE), at: 0.0, last: 0.0, sum: 0.0, count: 0 }
    }

    pub fn push(&mut self, input: impl Iterator<Item = f32>, out: &mut Vec<f32>) {
        for x in input {
            if self.step > 1.0 {
                (self.sum, self.count) = (self.sum + x, self.count + 1);
                self.at += 1.0;
                if self.at >= self.step {
                    self.at -= self.step;
                    out.push(self.sum / self.count as f32);
                    (self.sum, self.count) = (0.0, 0);
                }
            } else {
                while self.at < 1.0 {
                    out.push(self.last + (x - self.last) * self.at as f32);
                    self.at += self.step;
                }
                self.at -= 1.0;
                self.last = x;
            }
        }
    }
}

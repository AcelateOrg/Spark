//! Dynamic resolution: the internal scale follows the time the GPU needs (`RenderSettings::dynamic_resolution`).
//!
//! Only frames drawn to a window steer it. Screenshots, tests and the editor's previews keep the game's own scale, so
//! their pictures do not depend on the machine.

use spark_core::render::{DynamicResolution, RenderSettings};

use crate::ViewProfiler;
use crate::renderer::Renderer;

/// Frames averaged before the scale may change.
const WINDOW: u32 = 20;

#[derive(Default)]
pub(crate) struct ResolutionControl {
    settings: Option<DynamicResolution>,
    scale: Option<f32>,
    sum_ms: f64,
    count: u32,
    /// The GPU reported times: the length of the frame, which includes waiting for the screen, is not needed.
    measured: bool,
    pub(crate) profiler: ViewProfiler,
}

impl ResolutionControl {
    /// At the start of a window frame. `frame_time` is the time since the last one, seconds.
    pub(crate) fn begin(&mut self, settings: &RenderSettings, frame_time: f32) {
        let wanted = settings.dynamic_resolution.filter(|_| settings.height.is_none());
        if wanted != self.settings {
            *self = Self { settings: wanted, scale: wanted.map(|d| d.max), ..Self::default() };
        }
        if self.settings.is_some() && !self.measured {
            self.add(f64::from(frame_time) * 1000.0);
        }
    }

    pub(crate) fn wants_gpu_time(&self) -> bool {
        self.settings.is_some()
    }

    pub(crate) fn sample(&mut self, gpu_ms: Option<f64>) {
        let Some(ms) = gpu_ms else { return };
        if !std::mem::replace(&mut self.measured, true) {
            (self.sum_ms, self.count) = (0.0, 0);
        }
        self.add(ms);
    }

    fn add(&mut self, ms: f64) {
        let (Some(settings), Some(scale)) = (self.settings, self.scale) else { return };
        self.sum_ms += ms;
        self.count += 1;
        if self.count < WINDOW {
            return;
        }
        let mut average = (self.sum_ms / f64::from(self.count)) as f32;
        (self.sum_ms, self.count) = (0.0, 0);
        // A frame that waits for the screen looks as long as the budget even when the GPU is idle: without GPU times
        // a frame rate that holds counts as spare time.
        if !self.measured && average <= 1050.0 / settings.fps.max(1.0) {
            average *= 0.65;
        }
        self.scale = Some(settings.next(scale, average));
    }
}

impl Renderer {
    /// The internal scale of this frame.
    pub(crate) fn scale(&self, settings: &RenderSettings) -> f32 {
        match (self.resolution.scale, settings.dynamic_resolution) {
            (Some(part), Some(_)) => settings.scale * part,
            _ => settings.scale,
        }
    }
}

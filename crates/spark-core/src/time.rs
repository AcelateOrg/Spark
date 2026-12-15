/// Frame timing: one clock for the whole engine.
///
/// A frame has a **real** delta (measured wall time) and a **simulation** delta (real time clamped to
/// [`Time::max_frame_time`] and scaled by [`Time::scale`]). Only the simulation delta feeds `update`, timers and the
/// fixed accumulator, so a hitch does not fast-forward the game, while `time.unscaled_dt` /
/// `time.unscaled_elapsed` still report what actually happened on the wall clock.
///
/// `fixed_dt` is the fixed step (`fixed_update`, physics). [`Time::fixed_steps`] consumes the simulation delta and
/// returns how many steps to run this frame; a pause never adds to the accumulator and a long frame is capped by
/// [`Time::max_fixed_steps`] (no spiral of death).
///
/// All fields are public because the Luau API exposes them; the accessors below are the named form used by the
/// engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Time {
    /// Simulation seconds since the previous frame (what `update` receives).
    pub dt: f32,
    /// Real seconds since the previous frame (ignores `scale` and the simulation clamp).
    pub unscaled_dt: f32,
    /// Simulation seconds since start.
    pub elapsed: f64,
    /// Real seconds since start.
    pub unscaled_elapsed: f64,
    /// Frames since start (1 during the first update).
    pub frame: u64,
    /// Frames per second (averaged over the last second, 0 in headless mode).
    pub fps: f32,
    /// Game speed: 1 = normal, 0.5 = slow motion, 0 = paused. Affects dt, timers, fixed updates.
    pub scale: f32,
    /// Fixed time step for `fixed_update` (physics), seconds. Default 1/60.
    pub fixed_dt: f32,
    /// Max fixed steps per frame (prevents the "spiral of death" after a hitch).
    pub max_fixed_steps: u32,
    /// Leftover simulation time not yet consumed by fixed steps.
    pub fixed_accumulator: f32,
    /// Longest real time a single frame may simulate, seconds. A longer frame is a hitch: the rest of the wall
    /// time is reported through [`Time::real_dt`] but is not simulated. Default 0.25 s (15 steps at 60 Hz).
    pub max_frame_time: f32,
    /// Scale restored by [`Time::set_paused`] when the game resumes. Kept public for `Default` / struct literals.
    pub resume_scale: f32,
}

impl Default for Time {
    fn default() -> Self {
        Self {
            dt: 0.0,
            unscaled_dt: 0.0,
            elapsed: 0.0,
            unscaled_elapsed: 0.0,
            frame: 0,
            fps: 0.0,
            scale: 1.0,
            fixed_dt: 1.0 / 60.0,
            // A 0.25 s hitch is 15 steps at 60 Hz; the cap leaves room for a smaller fixed step without allowing
            // an unbounded catch-up.
            max_fixed_steps: 32,
            fixed_accumulator: 0.0,
            max_frame_time: 0.25,
            resume_scale: 1.0,
        }
    }
}

impl Time {
    /// Starts a new frame from the measured real delta. The simulation delta is the real delta clamped to
    /// [`Time::max_frame_time`] and scaled by [`Time::scale`].
    pub fn advance(&mut self, real_dt: f32) {
        let real = Self::finite(real_dt);
        let sim = real.min(self.max_frame_time.max(0.0)) * self.scale.max(0.0);
        self.begin_frame(real, sim);
    }

    /// Starts a new frame with an explicit simulation delta, still recording the real delta. Deterministic headless
    /// runs use this to keep "one simulated step per frame" while `unscaled_*` reports the wall clock.
    pub fn advance_fixed(&mut self, real_dt: f32, sim_dt: f32) {
        let real = Self::finite(real_dt);
        let sim = Self::finite(sim_dt) * self.scale.max(0.0);
        self.begin_frame(real, sim);
    }

    fn finite(dt: f32) -> f32 {
        if dt.is_finite() { dt.max(0.0) } else { 0.0 }
    }

    fn begin_frame(&mut self, real: f32, sim: f32) {
        self.unscaled_dt = real;
        self.unscaled_elapsed += f64::from(real);
        self.dt = sim;
        self.elapsed += f64::from(sim);
        self.frame += 1;
    }

    /// Real seconds since the previous frame (`time.unscaled_dt`).
    pub fn real_dt(&self) -> f32 {
        self.unscaled_dt
    }

    /// Scaled, clamped seconds since the previous frame (`time.dt`).
    pub fn simulation_dt(&self) -> f32 {
        self.dt
    }

    /// Real seconds since start (`time.unscaled_elapsed`).
    pub fn real_elapsed(&self) -> f64 {
        self.unscaled_elapsed
    }

    /// Simulation seconds since start (`time.elapsed`).
    pub fn simulation_elapsed(&self) -> f64 {
        self.elapsed
    }

    /// The fixed step in seconds, at least 0.1 ms.
    pub fn fixed_step(&self) -> f32 {
        self.fixed_dt.max(1e-4)
    }

    /// Simulation seconds waiting for the next fixed step (always less than one step).
    pub fn accumulator(&self) -> f32 {
        self.fixed_accumulator
    }

    /// Frames started so far (1 during the first `update`).
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// True while the game is paused (`scale == 0`). A paused frame adds nothing to the fixed accumulator.
    pub fn is_paused(&self) -> bool {
        self.scale <= 0.0
    }

    /// Pauses or resumes the game. Pausing remembers the current scale; resuming restores it (so a pause during
    /// slow motion does not jump back to full speed).
    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            if self.scale > 0.0 {
                self.resume_scale = self.scale;
            }
            self.scale = 0.0;
        } else if self.scale <= 0.0 {
            self.scale = if self.resume_scale > 0.0 { self.resume_scale } else { 1.0 };
        }
    }

    /// How far the current frame is between the last fixed step and the next one (0..1).
    /// The renderer uses it to interpolate simulated bodies, so motion stays smooth when the
    /// refresh rate differs from the fixed rate (144 Hz monitor, 60 Hz physics).
    pub fn alpha(&self) -> f32 {
        (self.fixed_accumulator / self.fixed_step()).clamp(0.0, 1.0)
    }

    /// How many `fixed_update` steps to run this frame (consumes the accumulator).
    ///
    /// A pause leaves the accumulator untouched. A frame longer than `max_fixed_steps` steps drops the backlog but
    /// keeps the sub-step remainder, so interpolation stays smooth and the next frame cannot snowball.
    pub fn fixed_steps(&mut self) -> u32 {
        if self.is_paused() {
            return 0;
        }
        let step = self.fixed_step();
        self.fixed_accumulator += self.dt.max(0.0);
        // Small epsilon so dt == fixed_dt always gives exactly one step despite float error.
        let wanted = ((self.fixed_accumulator + step * 1e-3) / step).floor().max(0.0);
        let cap = self.max_fixed_steps.max(1) as f32;
        let steps = wanted.min(cap);
        self.fixed_accumulator = (self.fixed_accumulator - steps * step).max(0.0);
        // After a cap, fold any remaining full steps away without losing the fraction.
        if self.fixed_accumulator >= step {
            self.fixed_accumulator %= step;
        }
        steps as u32
    }
}

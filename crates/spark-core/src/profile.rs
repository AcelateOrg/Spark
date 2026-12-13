//! Per-system CPU frame timing.
//!
//! [`FrameProfile`] records, for every named phase, how many times it ran, its total time and its last time. It is
//! disabled by default: when it is off, [`FrameProfile::mark`] returns `None` and no clock is read, so a game that does
//! not ask for a profile pays nothing. A profiled run stores the numbers in a fixed array (no allocation per frame);
//! [`FrameProfile::report`] allocates the sorted [`FrameReport`] once, when the run is over.
//!
//! A phase's share counts all of its calls across the measured frames. The built-in timers cover separate
//! slices of `run_frame`. Shares are not normalized: gaps between markers and overlapping custom measurements
//! can make their sum differ from one.
//!
//! - `input`: input housekeeping (`begin_fixed_step`, `end_fixed_steps`)
//! - `scripts`: script callbacks that are not an update stage (`late_update`, `draw`)
//! - `fixed_update`: the `game.fixed_update` callback of each fixed step
//! - `update`: the `game.update` callback
//! - `physics`: event cleanup, 3D and 2D simulation, nav, cloth, ropes and spline followers
//! - `animation`: the animation/animation-graph update
//! - `audio`: sending queued sounds to the audio backend
//! - `render_submit`: CPU render submission, if timed by the runner (not part of `run_frame` itself)
//! - `scene`: camera sync and fixed-step interpolation bookkeeping
//! - `other`: canvas/branding/UI housekeeping, camera rig, atmosphere and particles
//!
//! Timing uses [`Instant`] only: on the desktop that is `std::time`; the browser target gets it from
//! [`crate::clock`], because `wasm32-unknown-unknown` has no clock in `std`.

use crate::clock::Instant;
use std::time::Duration;

/// One phase of a frame. The order is the order of the report when two phases have the same mean time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(usize)]
pub enum Phase {
    Input = 0,
    Scripts,
    FixedUpdate,
    Update,
    Physics,
    Animation,
    Audio,
    RenderSubmit,
    Scene,
    Other,
}

impl Phase {
    /// Every phase, in report order (`Phase::ALL[i] as usize == i`).
    pub const ALL: [Phase; 10] = [
        Phase::Input,
        Phase::Scripts,
        Phase::FixedUpdate,
        Phase::Update,
        Phase::Physics,
        Phase::Animation,
        Phase::Audio,
        Phase::RenderSubmit,
        Phase::Scene,
        Phase::Other,
    ];

    /// Number of phases in [`Phase::ALL`].
    pub const COUNT: usize = Phase::ALL.len();

    /// The stable name used in the report and in JSON.
    pub fn name(self) -> &'static str {
        match self {
            Phase::Input => "input",
            Phase::Scripts => "scripts",
            Phase::FixedUpdate => "fixed_update",
            Phase::Update => "update",
            Phase::Physics => "physics",
            Phase::Animation => "animation",
            Phase::Audio => "audio",
            Phase::RenderSubmit => "render_submit",
            Phase::Scene => "scene",
            Phase::Other => "other",
        }
    }
}

/// Calls, total time and last time of one phase. `Default` is the empty state.
#[derive(Clone, Copy, Debug, Default)]
struct PhaseStat {
    calls: u64,
    total: Duration,
    last: Duration,
}

/// Records CPU time per named phase. See the [module docs](self) for the phases.
#[derive(Clone, Debug)]
pub struct FrameProfile {
    enabled: bool,
    frames: u64,
    frame_total: Duration,
    stats: [PhaseStat; Phase::COUNT],
    timer_overhead: Duration,
}

impl Default for FrameProfile {
    fn default() -> Self {
        Self {
            enabled: false,
            frames: 0,
            frame_total: Duration::ZERO,
            stats: [PhaseStat::default(); Phase::COUNT],
            timer_overhead: Duration::ZERO,
        }
    }
}

impl FrameProfile {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether phases are being timed. A disabled profile reads no clock.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turns measurement on or off. Turning it off stops every `Instant` read; it does not clear the numbers.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Clears the counters. The enabled flag and the measured timer overhead are kept.
    pub fn reset(&mut self) {
        self.frames = 0;
        self.frame_total = Duration::ZERO;
        self.stats = [PhaseStat::default(); Phase::COUNT];
    }

    /// Measures the cost of one timed phase (two clock reads: `Instant::now` and `elapsed`) on this machine.
    /// A run calls this once at start, so the report can state its own overhead instead of guessing.
    pub fn calibrate(&mut self, iterations: u32) -> Duration {
        self.timer_overhead = Self::measure_timer_overhead(iterations);
        self.timer_overhead
    }

    /// The measured cost of timing one phase, or zero before [`FrameProfile::calibrate`].
    pub fn timer_overhead(&self) -> Duration {
        self.timer_overhead
    }

    /// Measures one `Instant::now` + `elapsed` pair, averaged over `iterations` (minimum 1).
    pub fn measure_timer_overhead(iterations: u32) -> Duration {
        let iterations = iterations.max(1);
        let mut total = Duration::ZERO;
        for _ in 0..iterations {
            let start = Instant::now();
            total += start.elapsed();
        }
        total / iterations
    }

    /// Starts a frame. Returns the timestamp to pass to [`FrameProfile::end_frame`], or `None` when disabled.
    pub fn begin_frame(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    /// Ends a frame started by [`FrameProfile::begin_frame`] and counts its wall time.
    pub fn end_frame(&mut self, start: Option<Instant>) {
        if let Some(start) = start {
            self.record_frame(start.elapsed());
        }
    }

    /// Records one frame of a known duration (tests, or a runner that already timed its own frame). Reads no clock.
    pub fn record_frame(&mut self, duration: Duration) {
        self.frames += 1;
        self.frame_total += duration;
    }

    /// A timestamp for the start of a phase, or `None` when disabled (then [`FrameProfile::record`] does nothing).
    pub fn mark(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    /// Records a phase that started at `start` (the value [`FrameProfile::mark`] returned).
    pub fn record(&mut self, phase: Phase, start: Option<Instant>) {
        if let Some(start) = start {
            self.record_duration(phase, start.elapsed());
        }
    }

    /// Records a known duration (tests, or a runner that already timed its own work). Reads no clock; a run that is
    /// driven by [`FrameProfile::mark`] records nothing while disabled, because `mark` returns `None`.
    pub fn record_duration(&mut self, phase: Phase, duration: Duration) {
        let stat = &mut self.stats[phase as usize];
        stat.calls += 1;
        stat.total += duration;
        stat.last = duration;
    }

    /// Frames measured by [`FrameProfile::begin_frame`] / [`FrameProfile::end_frame`].
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Mean wall time of a measured frame.
    pub fn frame_mean(&self) -> Duration {
        if self.frames == 0 { Duration::ZERO } else { self.frame_total.div_f64(self.frames as f64) }
    }

    /// Builds the report, ordered by descending mean time. This is the only allocation of a profiled run.
    pub fn report(&self) -> FrameReport {
        let frame_mean = self.frame_mean();
        let mut systems: Vec<SystemTiming> = Phase::ALL
            .iter()
            .map(|&phase| {
                let stat = self.stats[phase as usize];
                let mean = if stat.calls == 0 { Duration::ZERO } else { stat.total.div_f64(stat.calls as f64) };
                // Physics records event cleanup once per frame, then one simulation interval per fixed step.
                // Per-call means are useful for sorting, but only totals measure how much frame time a phase took.
                let share = if self.frame_total.is_zero() { 0.0 } else { stat.total.div_duration_f64(self.frame_total) };
                SystemTiming { name: phase.name(), calls: stat.calls, total: stat.total, mean, last: stat.last, share }
            })
            .collect();
        // Stable: phases with the same mean stay in `Phase::ALL` order (Reverse keeps it descending).
        systems.sort_by_key(|timing| std::cmp::Reverse(timing.mean));
        FrameReport { frames: self.frames, mean: frame_mean, systems, timer_overhead: self.timer_overhead }
    }
}

/// Time spent in one phase: how often it ran, its mean and last time, and its share of the measured frame time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SystemTiming {
    pub name: &'static str,
    pub calls: u64,
    /// Sum of every measured call.
    pub total: Duration,
    /// Mean time per call, not per frame.
    pub mean: Duration,
    /// Duration of the most recent call.
    pub last: Duration,
    /// Total time in this phase divided by total measured frame wall time (zero if no frame time was recorded).
    pub share: f64,
}

impl SystemTiming {
    pub fn mean_ms(&self) -> f64 {
        self.mean.as_secs_f64() * 1000.0
    }

    pub fn last_ms(&self) -> f64 {
        self.last.as_secs_f64() * 1000.0
    }
}

/// The result of a profiled run. This is the type the editor will read (W6-PROFILER); see [`FrameReport::to_json`]
/// for the same numbers in the shape the CLI and MCP export.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameReport {
    /// Frames whose wall time was measured.
    pub frames: u64,
    /// Mean wall time of a measured frame. System means, in contrast, are per call.
    pub mean: Duration,
    /// Every phase, ordered by descending mean time.
    pub systems: Vec<SystemTiming>,
    /// Measured cost of timing one phase (two clock reads), from [`FrameProfile::calibrate`].
    pub timer_overhead: Duration,
}

impl FrameReport {
    pub fn mean_ms(&self) -> f64 {
        self.mean.as_secs_f64() * 1000.0
    }

    /// The timing of one phase by its stable name.
    pub fn system(&self, name: &str) -> Option<&SystemTiming> {
        self.systems.iter().find(|s| s.name == name)
    }

    /// The timer cost charged to a mean frame: per-phase calibration times the mean number of phase calls per frame,
    /// plus the frame start/end pair.
    pub fn timer_overhead_per_frame(&self) -> Duration {
        if self.frames == 0 {
            return Duration::ZERO;
        }
        let calls: u64 = self.systems.iter().map(|s| s.calls).sum();
        self.timer_overhead.mul_f64(calls as f64 / self.frames as f64 + 1.0)
    }

    /// The JSON export used by `spark profile --json` and MCP `spark_profile`:
    ///
    /// ```text
    /// {"frames":N,"mean_ms":X,"systems":[{"name":"physics","calls":N,"mean_ms":X,"last_ms":Y,"share":0.42},...]}
    /// ```
    ///
    /// Systems are ordered by descending per-call `mean_ms`. Each `share` counts all calls against the entire
    /// measured frame time. System names and the JSON shape are stable.
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(64 + self.systems.len() * 96);
        out.push_str(&format!("{{\"frames\":{},\"mean_ms\":{:.4},\"systems\":[", self.frames, self.mean_ms()));
        for (i, system) in self.systems.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":\"{}\",\"calls\":{},\"mean_ms\":{:.4},\"last_ms\":{:.4},\"share\":{:.4}}}",
                system.name,
                system.calls,
                system.mean_ms(),
                system.last_ms(),
                system.share
            ));
        }
        out.push_str("]}");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn report_has_calls_mean_last_and_share_ordered_by_mean() {
        let mut profile = FrameProfile::new();
        profile.set_enabled(true);
        // Two 10 ms frames: the denominator of every share. Known durations, so the test never depends on the
        // speed of the machine.
        profile.record_frame(Duration::from_millis(10));
        profile.record_frame(Duration::from_millis(10));

        // The event queue and fixed step both count toward physics every frame.
        // Scripts only run once here: neither phase's call count equals the frame count.
        for _ in 0..2 {
            profile.record_duration(Phase::Physics, Duration::from_millis(1));
            profile.record_duration(Phase::Physics, Duration::from_millis(3));
        }
        profile.record_duration(Phase::Scripts, Duration::from_millis(5));
        profile.record_duration(Phase::Input, Duration::from_millis(1));

        let report = profile.report();
        assert_eq!(report.frames, 2);
        approx(report.mean_ms(), 10.0);
        assert_eq!(report.systems.len(), Phase::COUNT, "every named phase is reported, even with 0 calls");
        assert_eq!(report.systems[0].name, "scripts");
        assert_eq!(report.systems[1].name, "physics");
        assert_eq!(report.systems[2].name, "input");

        let physics = report.system("physics").expect("physics");
        assert_eq!(physics.calls, 4);
        approx(physics.total.as_secs_f64() * 1000.0, 8.0);
        approx(physics.mean_ms(), 2.0);
        approx(physics.last_ms(), 3.0);
        approx(physics.share, 0.4);
        approx(report.system("scripts").expect("scripts").share, 0.25);
        let audio = report.system("audio").expect("audio");
        assert_eq!(audio.calls, 0);
        approx(audio.mean_ms(), 0.0);
        approx(audio.share, 0.0);

        let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("valid JSON");
        assert_eq!(json["frames"], 2);
        approx(json["mean_ms"].as_f64().expect("mean_ms"), 10.0);
        let systems = json["systems"].as_array().expect("systems");
        assert_eq!(systems.len(), Phase::COUNT);
        assert_eq!(systems[0]["name"], "scripts");
        assert_eq!(systems[0]["calls"], 1);
        approx(systems[0]["mean_ms"].as_f64().expect("mean_ms"), 5.0);
        approx(systems[0]["last_ms"].as_f64().expect("last_ms"), 5.0);
        approx(systems[0]["share"].as_f64().expect("share"), 0.25);
        assert_eq!(systems[1]["name"], "physics");
        assert_eq!(systems[1]["calls"], 4);
        approx(systems[1]["share"].as_f64().expect("share"), 0.4);
    }

    #[test]
    fn disabled_profile_marks_return_none_and_record_nothing() {
        let mut profile = FrameProfile::new();
        assert!(profile.begin_frame().is_none());
        assert!(profile.mark().is_none());
        profile.record(Phase::Physics, None);
        profile.end_frame(None);
        let report = profile.report();
        assert_eq!((report.frames, report.system("physics").expect("physics").calls), (0, 0));
    }
}

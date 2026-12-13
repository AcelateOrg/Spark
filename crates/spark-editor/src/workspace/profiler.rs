//! Profiler panel: the frame report of the in-editor game, in the same shape `spark profile --json` exports
//! (W6-PROFILER).
//!
//! For game phases the panel reads `world.profile.report()`, which the engine fills once per frame.
//! The in-editor game measures its phases only while this tab is the visible one ([`ProfilerPanel::wants_profiling`]),
//! so a closed panel costs the game nothing.
//!
//! A report only covers frames that already ended, so the table never shows a half-filled frame. A paused or stopped
//! game keeps the last report on screen and says so, instead of showing the zeros of a game that is not measuring.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use engine::render::{ViewGpuSample, ViewProfiler};
use engine::{FrameProfile, FrameReport, FrameStats};

use super::Action;
use crate::i18n::{Lang, lang, t, tf};
use crate::theme::{self, icon};

/// How often a running game's report is read. Building one allocates (the report's one allocation), so the panel
/// reads it at a human pace instead of once per editor frame.
const REFRESH: Duration = Duration::from_millis(200);

/// Keep bounded samples only while the user is profiling. Recording includes command submission, not GPU completion.
const WINDOW: usize = 512;
// A tail needs at least one observation beyond its rank. Do not label the first, often
// shader-compiling, frame as the run's p99. Keep an actual sample count in exported reports.
const P95_MIN: usize = 20;
pub(super) const P99_MIN: usize = 100;

#[derive(serde::Serialize)]
struct Timing {
    samples: usize,
    p50: f64,
    p95: Option<f64>,
    p99: Option<f64>,
    max: f64,
}

impl Timing {
    fn summarize(values: &VecDeque<f64>) -> Option<Self> {
        let samples = values.len();
        if samples == 0 {
            return None;
        }
        let (p50, p95, p99, max) = engine::bench::distribution(&values.iter().copied().collect::<Vec<_>>());
        Some(Self { samples, p50, p95: (samples >= P95_MIN).then_some(p95), p99: (samples >= P99_MIN).then_some(p99), max })
    }

    fn label(&self, key: &'static str) -> String {
        let timing = match (self.p95, self.p99) {
            (Some(p95), Some(p99)) => format!("p95 {p95:.2} / p99 {p99:.2}"),
            (Some(p95), _) => format!("p50 {:.2} / p95 {p95:.2}", self.p50),
            _ => format!("p50 {:.2}", self.p50),
        };
        format!("{} · {timing} {} · n={}", t(key), t("profiler.ms"), self.samples)
    }
}

#[derive(serde::Serialize)]
struct RenderReport {
    cpu_submit_ms: Timing,
    gpu_supported: bool,
    gpu_enabled: bool,
    gpu_passes_ms: Option<Timing>,
    taa_velocity_ms: Option<Timing>,
    gpu_samples_skipped: u64,
    probe_latency_ms: Option<Timing>,
    draw_calls_3d: u32,
    draw_calls_2d: u32,
    instances: u32,
    probes_discarded: u64,
    probes_failed: u64,
    probe_pending: bool,
}

#[derive(Default)]
pub(super) struct RenderHistory {
    records: VecDeque<f64>,
    gpu: Option<ViewProfiler>,
    gpu_supported: Option<bool>,
    gpu_enabled: bool,
    passes: VecDeque<f64>,
    velocity: VecDeque<f64>,
    gpu_samples_skipped: u64,
    publications: VecDeque<f64>,
    contiguous: u64,
    last: FrameStats,
    failed: u64,
    stale: u64,
}

fn push_ms(samples: &mut VecDeque<f64>, ms: f64) {
    if samples.len() == WINDOW {
        samples.pop_front();
    }
    samples.push_back(ms);
}

impl RenderHistory {
    pub(super) fn interrupt(&mut self) {
        self.contiguous = 0;
        self.gpu = None; // discard the asynchronous queue, not the completed observations
    }

    pub(super) fn gpu_timer(&mut self, requested: bool, supported: bool) -> Option<&mut ViewProfiler> {
        self.gpu_supported = Some(supported);
        let enabled = requested && supported;
        if enabled != self.gpu_enabled {
            self.gpu_enabled = enabled;
            self.gpu = None;
            self.passes.clear();
            self.velocity.clear();
            self.gpu_samples_skipped = 0;
        }
        if enabled { Some(self.gpu.get_or_insert_default()) } else { None }
    }

    pub(super) fn record_gpu(&mut self, sample: ViewGpuSample) {
        self.gpu_samples_skipped += u64::from(sample.skipped);
        if let Some(ms) = sample.passes_ms {
            push_ms(&mut self.passes, ms);
            if let Some(velocity) = sample.taa_velocity_ms {
                push_ms(&mut self.velocity, velocity);
            }
        }
    }

    pub(super) fn record(&mut self, elapsed: Duration, stats: FrameStats) {
        push_ms(&mut self.records, elapsed.as_secs_f64() * 1_000.0);
        let refresh = stats.probe_refresh;
        // A probe spanning a pause or the time the tab was closed is not an observed latency.
        if let Some(duration) = refresh.async_latency
            && refresh.async_frames <= self.contiguous
        {
            push_ms(&mut self.publications, duration.as_secs_f64() * 1_000.0);
        }
        self.contiguous += 1;
        self.failed += u64::from(refresh.failed);
        self.stale += u64::from(refresh.stale);
        self.last = stats;
    }

    fn summary(&self) -> Option<RenderReport> {
        Some(RenderReport {
            cpu_submit_ms: Timing::summarize(&self.records)?,
            gpu_supported: self.gpu_supported.unwrap_or(false),
            gpu_enabled: self.gpu_enabled,
            gpu_passes_ms: Timing::summarize(&self.passes),
            taa_velocity_ms: Timing::summarize(&self.velocity),
            gpu_samples_skipped: self.gpu_samples_skipped,
            probe_latency_ms: Timing::summarize(&self.publications),
            draw_calls_3d: self.last.draw_calls,
            draw_calls_2d: self.last.canvas_draw_calls,
            instances: self.last.instances,
            probes_discarded: self.stale,
            probes_failed: self.failed,
            probe_pending: self.last.probe_refresh.pending,
        })
    }
}

impl RenderReport {
    fn lines(&self) -> Vec<String> {
        let mut lines = vec![self.cpu_submit_ms.label("profiler.record")];
        if self.gpu_enabled {
            lines.push(match &self.gpu_passes_ms {
                Some(timing) => timing.label("profiler.gpu_passes"),
                None => t("profiler.gpu_waiting").to_owned(),
            });
            if let Some(timing) = &self.taa_velocity_ms {
                lines.push(timing.label("profiler.velocity"));
            }
            if self.gpu_samples_skipped > 0 {
                lines.push(format!("{} {}", t("profiler.gpu_skipped"), self.gpu_samples_skipped));
            }
        }
        lines.push(format!(
            "{} · 3D {} / 2D {} · {} {}",
            t("stats.draw_calls"),
            self.draw_calls_3d,
            self.draw_calls_2d,
            self.instances,
            t("profiler.instances")
        ));
        if let Some(timing) = &self.probe_latency_ms {
            lines.push(timing.label("profiler.probes"));
        }
        if self.probes_discarded != 0 || self.probes_failed != 0 || self.probe_pending {
            let mut status = format!("{} {} · {} {}", t("profiler.stale"), self.probes_discarded, t("profiler.failed"), self.probes_failed);
            if self.probe_pending {
                status.push_str(" · ");
                status.push_str(t("profiler.pending"));
            }
            lines.push(status);
        }
        lines
    }
}

/// What the in-editor game is doing, from the report's point of view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameRun {
    /// Play: frames are being measured.
    Playing,
    /// Paused: the last completed frames stay.
    Paused,
    /// Edit mode, stopped or crashed: nothing is measured.
    #[default]
    Stopped,
}

impl GameRun {
    fn badge(self) -> (&'static str, egui::Color32) {
        match self {
            GameRun::Playing => (t("profiler.state_playing"), theme::OK),
            GameRun::Paused => (t("profiler.state_paused"), theme::WARN),
            GameRun::Stopped => (t("profiler.state_stopped"), theme::TEXT_DIM),
        }
    }
}

/// One table row: a phase, formatted. [`rows`] builds the whole table (order and formatting) and is the part that can
/// be tested without a window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub name: &'static str,
    pub calls: String,
    pub mean_ms: String,
    pub last_ms: String,
    pub share: String,
}

/// The rows of a report, biggest mean first. A tie keeps the report's phase order (`sort_by` is stable), so the
/// table order is deterministic.
pub(crate) fn rows(report: &FrameReport) -> Vec<Row> {
    let mut systems: Vec<_> = report.systems.iter().collect();
    systems.sort_by_key(|s| std::cmp::Reverse(s.mean));
    systems
        .into_iter()
        .map(|s| Row {
            name: s.name,
            calls: s.calls.to_string(),
            mean_ms: format!("{:.3}", s.mean_ms()),
            last_ms: format!("{:.3}", s.last_ms()),
            share: format!("{:.1}%", s.share * 100.0),
        })
        .collect()
}

#[derive(Default)]
pub struct ProfilerPanel {
    /// The tab is the visible one: the game times its phases only then.
    visible: bool,
    /// The last report read from the game; kept while the game pauses or stops.
    report: Option<FrameReport>,
    /// The table of that report: formatted once per read, not once per editor frame.
    rows: Vec<Row>,
    pub(super) profile_gpu: bool,
    render: Vec<String>,
    render_lang: Lang,
    render_report: Option<RenderReport>,
    /// Frames the cached report covers (a paused game is not read again).
    frames: u64,
    /// When the report was read; `None` = read on the next draw.
    read_at: Option<Instant>,
    run: GameRun,
}

impl ProfilerPanel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The Profiler tab is the visible one this frame.
    pub fn set_visible(&mut self, visible: bool) {
        if visible && !self.visible {
            // Something may have changed while the panel was closed: read one report right away.
            self.read_at = None;
        }
        self.visible = visible;
    }

    /// Whether the in-editor game should time its phases: only while this panel is open.
    pub fn wants_profiling(&self) -> bool {
        self.visible
    }

    pub fn report(&self) -> Option<&FrameReport> {
        self.report.as_ref()
    }

    pub fn run(&self) -> GameRun {
        self.run
    }

    /// The screenshot must show actual observations, not just 100 CPU frames while the GPU is warming up.
    pub(super) fn warming_up(&self) -> bool {
        self.report().is_none_or(|report| report.frames < P99_MIN as u64)
            || (self.profile_gpu
                && self
                    .render_report
                    .as_ref()
                    .is_none_or(|render| render.gpu_supported && render.gpu_passes_ms.as_ref().is_none_or(|time| time.samples < P99_MIN)))
    }

    /// Play started: the previous run's numbers are not this run's.
    pub fn on_play(&mut self) {
        self.clear();
        self.run = GameRun::Playing;
    }

    /// The user pressed Reset: the next draw shows the cleared counters, not the old ones.
    pub fn on_reset(&mut self) {
        self.clear();
    }

    fn clear(&mut self) {
        self.report = None;
        self.rows.clear();
        self.render.clear();
        self.render_report = None;
        self.frames = 0;
        self.read_at = None;
    }

    /// Reads the report of the last completed frames when one is due. `profile` is the game's own profile.
    ///
    /// A new report is read when there are new frames and the last read is [`REFRESH`] old, so a running game costs one
    /// report per interval instead of one per editor frame.
    pub fn observe(&mut self, profile: Option<&FrameProfile>, run: GameRun, now: Instant) {
        self.run = run;
        if run == GameRun::Stopped {
            // Nothing is measured now: the last report of the run stays on screen.
            return;
        }
        let Some(profile) = profile else { return };
        let frames = profile.frames();
        let due =
            self.report.is_none() || (frames != self.frames && self.read_at.is_none_or(|t| now.saturating_duration_since(t) >= REFRESH));
        if !due {
            return;
        }
        // `FrameProfile::report` only counts frames that ended: a partially filled frame is never shown.
        let report = profile.report();
        self.rows = rows(&report);
        self.report = Some(report);
        self.frames = frames;
        self.read_at = Some(now);
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        profile: Option<&FrameProfile>,
        render: &RenderHistory,
        run: GameRun,
        actions: &mut Vec<Action>,
    ) {
        let last = self.read_at;
        self.observe(profile, run, Instant::now());
        if self.read_at != last {
            self.render_report = render.summary();
        }
        if self.read_at != last || self.render_lang != lang() {
            self.render_lang = lang();
            self.render = self.render_report.as_ref().map(RenderReport::lines).unwrap_or_default();
        }
        ui.horizontal_wrapped(|ui| {
            let (label, color) = self.run().badge();
            ui.label(RichText::new(format!("{} {label}", icon::DOT)).color(color).strong());
            if let Some(report) = self.report() {
                let header = tf("profiler.frames", &[("frames", &report.frames), ("mean", &format!("{:.3}", report.mean_ms()))]);
                ui.label(RichText::new(header).monospace().small().color(theme::TEXT_DIM));
            }
            if render.gpu_supported == Some(false) {
                ui.label(RichText::new(t("profiler.gpu_unavailable")).small().color(theme::TEXT_DIM)).on_hover_text(t("profiler.gpu_hint"));
            } else {
                ui.checkbox(&mut self.profile_gpu, t("profiler.gpu")).on_hover_text(t("profiler.gpu_hint"));
            }
            let ready = self.report().is_some();
            if ui
                .add_enabled(ready, egui::Button::new(format!("{} {}", icon::RELOAD, t("profiler.reset"))))
                .on_hover_text(t("profiler.reset_hint"))
                .clicked()
            {
                actions.push(Action::ResetProfile);
            }
            if ui.add_enabled(ready, egui::Button::new(t("profiler.copy_json"))).on_hover_text(t("profiler.copy_hint")).clicked()
                && let Some(report) = self.report()
            {
                // The same string `spark profile --json` prints: an agent or a bug report gets the identical shape.
                ui.ctx().copy_text(report.to_json());
            }
            if let Some(render) = &self.render_report
                && ui.button(t("profiler.copy_render")).on_hover_text(t("profiler.render_hint")).clicked()
                && let Ok(json) = serde_json::to_string(render)
            {
                ui.ctx().copy_text(json);
            }
        });

        let Some(report) = self.report() else {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(t("profiler.no_data")).color(theme::TEXT_DIM)));
            return;
        };
        if report.frames == 0 {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(t("profiler.no_frames")).color(theme::TEXT_DIM)));
            return;
        }
        ui.add_space(4.0);
        let width = ui.available_width();
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            // The phase table may scroll sideways; the live metrics still fit a narrow dock.
            ui.scope(|ui| {
                ui.set_max_width((width - ui.spacing().item_spacing.x).max(1.0));
                for line in &self.render {
                    ui.add(egui::Label::new(RichText::new(line).monospace().small()).wrap()).on_hover_text(t("profiler.render_hint"));
                }
            });
            if report.timer_overhead > Duration::ZERO {
                let ms = report.timer_overhead_per_frame().as_secs_f64() * 1000.0;
                ui.label(RichText::new(tf("profiler.overhead", &[("ms", &format!("{:.4}", ms))])).small().color(theme::TEXT_DIM));
            }
            egui::Grid::new("profiler-table").num_columns(5).spacing([14.0, 3.0]).striped(true).show(ui, |ui| {
                for head in ["profiler.system", "profiler.calls", "profiler.mean", "profiler.last", "profiler.share"] {
                    ui.label(RichText::new(t(head)).small().color(theme::TEXT_DIM));
                }
                ui.end_row();
                for row in &self.rows {
                    ui.label(RichText::new(row.name).monospace());
                    ui.label(RichText::new(&row.calls).monospace());
                    ui.label(RichText::new(&row.mean_ms).monospace());
                    ui.label(RichText::new(&row.last_ms).monospace());
                    ui.label(RichText::new(&row.share).monospace());
                    ui.end_row();
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::Phase;

    #[test]
    fn live_render_window_does_not_report_a_probe_that_spanned_pause() {
        let mut history = RenderHistory::default();
        let ms = Duration::from_millis(1);
        let mut stats = FrameStats::default();
        stats.probe_refresh.async_latency = Some(2 * ms);
        stats.probe_refresh.async_frames = 1;
        history.record(ms, FrameStats::default());
        history.interrupt();
        history.record(ms, stats);
        assert!(history.publications.is_empty());
        history.record(ms, stats);
        assert_eq!(history.publications, [2.0]);
        let report = history.summary().unwrap();
        assert!(report.cpu_submit_ms.p95.is_none());
        assert!(report.probe_latency_ms.unwrap().p99.is_none());
        for _ in 0..WINDOW {
            history.record(3 * ms, FrameStats::default());
        }
        assert_eq!(history.records.len(), WINDOW);
        assert!(history.records.iter().all(|&value| value == 3.0));
        let report = history.summary().unwrap();
        assert_eq!(report.cpu_submit_ms.p99, Some(3.0));
        assert!(report.probe_latency_ms.unwrap().p99.is_none());
    }

    #[test]
    fn gpu_distributions_count_completed_samples_not_draws_or_missing_velocity() {
        let mut history = RenderHistory::default();
        assert!(history.gpu_timer(true, false).is_none());
        assert!(history.gpu_timer(true, true).is_some());
        for i in 0..P99_MIN {
            history.record(Duration::from_millis(2), FrameStats::default());
            if i < P95_MIN {
                history.record_gpu(ViewGpuSample { passes_ms: Some(5.0), taa_velocity_ms: (i == 0).then_some(0.0), skipped: 0 });
            } else {
                history.record_gpu(ViewGpuSample { skipped: 1, ..Default::default() });
            }
        }
        history.interrupt();
        assert!(history.gpu.is_none());
        let json = serde_json::to_value(history.summary().unwrap()).unwrap();
        assert_eq!(json["cpu_submit_ms"]["p99"], 2.0);
        assert_eq!(json["gpu_passes_ms"]["p95"], 5.0);
        assert!(json["gpu_passes_ms"]["p99"].is_null());
        assert_eq!(json["gpu_samples_skipped"], P99_MIN - P95_MIN);
        assert_eq!(json["taa_velocity_ms"]["samples"], 1);
        assert_eq!(json["taa_velocity_ms"]["p50"], 0.0);
        assert!(history.gpu_timer(false, true).is_none());
        assert!(history.summary().unwrap().gpu_passes_ms.is_none());
    }

    /// Two frames totalling 20 ms, with three phases that ran once each.
    fn profile() -> FrameProfile {
        let mut profile = FrameProfile::new();
        profile.set_enabled(true);
        profile.record_frame(Duration::from_millis(12));
        profile.record_frame(Duration::from_millis(8));
        profile.record_duration(Phase::Physics, Duration::from_millis(3));
        profile.record_duration(Phase::Scripts, Duration::from_millis(5));
        profile.record_duration(Phase::Input, Duration::from_millis(1));
        profile
    }

    #[test]
    fn rows_are_sorted_by_mean_and_formatted_like_the_cli() {
        let report = profile().report();
        let table = rows(&report);
        assert_eq!(table.len(), Phase::COUNT, "one row per phase, including the ones that did not run");
        assert_eq!(table[0].name, "scripts");
        assert_eq!(table[1].name, "physics");
        assert_eq!(table[2].name, "input");
        assert_eq!(table[0].calls, "1");
        assert_eq!(table[0].mean_ms, "5.000");
        assert_eq!(table[0].last_ms, "5.000");
        assert_eq!(table[0].share, "25.0%", "5 ms across 20 ms of frames");
        assert_eq!(table[1].share, "15.0%");
        assert_eq!(table[2].share, "5.0%");
        assert_eq!(table[3].share, "0.0%");

        // The panel sorts whatever order the report holds, so the largest per-call mean still comes first.
        let mut reversed = report.clone();
        reversed.systems.reverse();
        assert_eq!(rows(&reversed)[0].name, "scripts");
    }

    #[test]
    fn the_panel_turns_timing_on_when_opened_and_a_new_play_drops_the_old_report() {
        let mut panel = ProfilerPanel::new();
        assert!(!panel.wants_profiling(), "a closed panel costs the game nothing");
        panel.set_visible(true);
        assert!(panel.wants_profiling());

        let profile = profile();
        let now = Instant::now();
        panel.observe(Some(&profile), GameRun::Playing, now);
        assert_eq!(panel.report().expect("a report").frames, 2);

        // Play starts another run: the numbers of the previous one are gone, the open panel keeps timing.
        panel.on_play();
        assert!(panel.report().is_none());
        assert!(panel.wants_profiling());
        panel.set_visible(false);
        assert!(!panel.wants_profiling());
    }

    #[test]
    fn a_stopped_game_keeps_the_last_report() {
        let mut panel = ProfilerPanel::new();
        panel.set_visible(true);
        let profile = profile();
        let now = Instant::now();
        panel.observe(Some(&profile), GameRun::Playing, now);
        assert_eq!(panel.report().expect("a report").frames, 2);

        // Paused: no completed frame since the read, so the last one stays.
        panel.observe(Some(&profile), GameRun::Paused, now + REFRESH);
        assert_eq!(panel.run(), GameRun::Paused);
        assert_eq!(panel.report().expect("a report").frames, 2);

        // Stopped: the world is replaced by the edit preview, which measures nothing.
        panel.observe(None, GameRun::Stopped, now + REFRESH);
        assert_eq!(panel.run(), GameRun::Stopped);
        let report = panel.report().expect("the last report stays instead of zeros");
        assert_eq!(report.frames, 2);
        assert_eq!(report.systems[0].name, "scripts");
    }

    #[test]
    fn reports_are_read_at_a_human_pace_not_once_per_editor_frame() {
        let mut panel = ProfilerPanel::new();
        panel.set_visible(true);
        let start = Instant::now();
        let mut profile = FrameProfile::new();
        profile.set_enabled(true);
        profile.record_frame(Duration::from_millis(10));
        panel.observe(Some(&profile), GameRun::Playing, start);
        assert_eq!(panel.report().expect("a report").frames, 1);

        // A new frame arrived, but the last report is young: no second allocation.
        profile.record_frame(Duration::from_millis(10));
        panel.observe(Some(&profile), GameRun::Playing, start + REFRESH / 2);
        assert_eq!(panel.report().expect("a report").frames, 1);

        panel.observe(Some(&profile), GameRun::Playing, start + REFRESH);
        assert_eq!(panel.report().expect("a report").frames, 2);
    }
}

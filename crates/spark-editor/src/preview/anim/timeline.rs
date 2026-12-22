//! Clip-local viewport, non-destructive playback range and editable-time grid.
//! glTF stores seconds, not a frame rate. FPS here is a ruler preference only.
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, pos2, vec2};
use engine::model::{ModelData, Property};

use crate::i18n::t;
use crate::theme;

#[derive(Clone, Copy)]
pub(super) struct Grid {
    pub fps: u32,
    pub snap: bool,
    pub looping: bool,
    pub height: Option<f32>,
}

impl Default for Grid {
    fn default() -> Self {
        Self { fps: 60, snap: false, looping: true, height: None }
    }
}

impl Grid {
    pub fn quantize(&self, time: f32, duration: f32) -> f32 {
        let fps = self.fps as f32;
        if self.snap && time > 0.0 && time < duration {
            let frame = (time * fps).round() / fps;
            if (duration - time).abs() < (time - frame).abs() { duration } else { frame.min(duration) }
        } else {
            time.clamp(0.0, duration)
        }
    }

    pub fn step(&self, time: f32, duration: f32, forward: bool) -> f32 {
        let fps = self.fps as f32;
        let f = time * fps;
        let next = if forward { (f + 0.0001).floor() + 1.0 } else { (f - 0.0001).ceil() - 1.0 };
        (next / fps).clamp(0.0, duration)
    }

    pub fn rows(&self, height: f32) -> f32 {
        let natural = (height * 0.25).clamp(if height >= 306.0 { 110.0 } else { 82.0 }, 159.0);
        self.height.unwrap_or(natural).clamp(82.0, (height * 0.57).max(82.0))
    }

    pub fn grip(&mut self, ui: &mut egui::Ui, height: f32) {
        let (bar, response) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::click_and_drag());
        let response = response.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text(t("anim_track.resize"));
        let ink = if response.dragged() || response.hovered() { theme::ACCENT } else { theme::CHECKBOX_BORDER };
        ui.painter().line_segment([bar.left_center(), bar.right_center()], (1.0, theme::BORDER));
        ui.painter().rect_filled(Rect::from_center_size(bar.center(), vec2(48.0, 3.0)), 2, ink);
        if response.double_clicked() {
            self.height = None;
        } else if response.dragged() {
            self.height = Some((self.rows(height) - response.drag_delta().y).clamp(82.0, (height * 0.57).max(82.0)));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Span {
    pub start: f32,
    pub end: f32,
}

impl Span {
    pub fn size(self) -> f32 {
        self.end - self.start
    }
    pub fn contains(self, at: f32) -> bool {
        (self.start..=self.end).contains(&at)
    }
}

pub(super) struct Window {
    pub range: Option<Span>,
    pub anchor: Option<f32>,
    pub zoom: f32,
    offset: f32,
}

impl Default for Window {
    fn default() -> Self {
        Self { zoom: 1.0, offset: 0.0, range: None, anchor: None }
    }
}

impl Window {
    pub fn visible(&self, duration: f32) -> Span {
        let span = duration / self.zoom;
        let start = self.offset.clamp(0.0, duration - span);
        Span { start, end: (start + span).min(duration) }
    }

    pub fn magnify(&mut self, duration: f32, at: f32, factor: f32) {
        let previous = self.visible(duration);
        let fraction = ((at - previous.start) / previous.size()).clamp(0.0, 1.0);
        self.zoom = (self.zoom * factor).clamp(1.0, 64.0);
        self.offset = at - fraction * duration / self.zoom;
        self.offset = self.visible(duration).start;
    }

    pub fn reveal(&mut self, duration: f32, at: f32) {
        let span = self.visible(duration);
        if !span.contains(at) {
            self.offset = at - span.size() * 0.5;
            self.offset = self.visible(duration).start;
        }
    }

    pub fn select(&mut self, start: f32, end: f32, duration: f32) {
        let (start, end) = (start.min(end).max(0.0), start.max(end).min(duration));
        self.range = (end - start >= (duration * 0.00001).max(0.001)).then_some(Span { start, end });
    }

    pub fn fit_range(&mut self, duration: f32) {
        let span = self.range.unwrap_or(Span { start: 0.0, end: duration });
        self.zoom = (duration / span.size()).clamp(1.0, 64.0);
        self.offset = span.start;
        self.offset = self.visible(duration).start;
    }

    pub fn wheel(&mut self, ui: &egui::Ui, response: &egui::Response, layout: Layout, duration: f32) {
        let Some(pos) = response.hover_pos() else { return };
        let delta = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta));
        if delta.y != 0.0 {
            self.magnify(duration, layout.at(pos.x), (delta.y * 0.006).exp());
        }
        if delta.x != 0.0 {
            self.offset -= delta.x / layout.plot.width() * self.visible(duration).size();
            self.offset = self.visible(duration).start;
        }
    }
}

/// A measured root translation trace, not an implication that root motion is enabled in the game.
pub(super) struct Motion {
    pub node: String,
    samples: Vec<f32>,
    peak: f32,
}

impl Motion {
    pub fn read(model: &ModelData, name: &str) -> Option<Self> {
        let clip = model.clips.iter().find(|c| c.name == name)?;
        let channel = clip.channels.iter().find(|c| c.property == Property::Translation && model.roots.contains(&c.node))?;
        let origin = channel.sample(0.0).truncate();
        let samples: Vec<_> =
            (0..=192).map(|i| (channel.sample(clip.duration * (i as f32 / 192.0)).truncate() - origin).length()).collect();
        if samples.iter().any(|d| !d.is_finite()) {
            return None;
        }
        let peak = samples.iter().copied().fold(0.0, f32::max);
        Some(Self { node: model.nodes.get(channel.node)?.name.clone(), samples, peak })
    }

    fn trace(&self, p: &egui::Painter, rect: Rect, duration: f32, span: Span) {
        let samples = 1 + (rect.width() as usize).min(256);
        let mut points = Vec::with_capacity(samples + 1);
        for i in 0..=samples {
            let f = i as f32 / samples as f32;
            let source = ((span.start + span.size() * f) / duration).clamp(0.0, 1.0) * (self.samples.len() - 1) as f32;
            let n = source.floor() as usize;
            let a = self.samples[n];
            let b = self.samples.get(n + 1).copied().unwrap_or(a);
            let y = (a + (b - a) * source.fract()) / self.peak.max(0.00001);
            points.push(pos2(rect.left() + rect.width() * f, rect.bottom() - y * rect.height()));
        }
        p.add(egui::Shape::line(points, (1.5, theme::TEXT_DIM)));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub outer: Rect,
    pub plot: Rect,
    pub clip: Rect,
    pub events: Rect,
    motion: Option<Rect>,
    pub span: Span,
}

impl Layout {
    pub fn new(outer: Rect, span: Span, motion: bool) -> Self {
        let gutter = (outer.width() * 0.17).clamp(69.0, 102.0);
        let plot = Rect::from_min_max(outer.left_top() + vec2(gutter + 9.0, 0.0), outer.right_bottom() - vec2(10.0, 0.0));
        // Even the 82 pt minimum keeps the motion trace. Compact the
        // gutters, not the event hit boxes or the size of their labels.
        let compact = motion && outer.height() < 106.0;
        let (top, bottom, trace_top, trace_bottom, gap) = if compact { (20.0, 39.0, 20.0, 2.0, 1.0) } else { (25.0, 46.0, 26.0, 6.0, 3.0) };
        let clip = Rect::from_min_max(plot.left_top() + vec2(0.0, top), plot.right_top() + vec2(0.0, bottom));
        let motion =
            motion.then(|| Rect::from_min_max(plot.left_bottom() - vec2(0.0, trace_top), plot.right_bottom() - vec2(0.0, trace_bottom)));
        let events = Rect::from_min_max(
            clip.left_bottom() + vec2(0.0, gap),
            pos2(plot.right(), motion.map_or(outer.bottom() - 4.0, |r| r.top() - gap)),
        );
        Self { outer, plot, clip, events, motion, span }
    }
    pub fn x(self, t: f32) -> f32 {
        self.plot.left() + self.plot.width() * ((t - self.span.start) / self.span.size()).clamp(0.0, 1.0)
    }
    pub fn at(self, x: f32) -> f32 {
        self.span.start + self.span.size() * ((x - self.plot.left()) / self.plot.width()).clamp(0.0, 1.0)
    }
    pub fn motion_hint(self, pos: Pos2) -> bool {
        self.motion.is_some_and(|r| (r.top()..=r.bottom()).contains(&pos.y))
    }

    fn caption(self, p: &egui::Painter, text: &str, y: f32, primary: bool) {
        let rect = Rect::from_min_max(self.outer.min, pos2(self.plot.left() - 9.0, self.plot.bottom()));
        let p = p.with_clip_rect(rect);
        p.text(
            pos2(rect.left() + 7.0, y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(if primary { 13.0 } else { 12.0 }),
            if primary { theme::TEXT } else { theme::TEXT_DIM },
        );
    }

    pub fn paint(self, ui: &egui::Ui, name: &str, duration: f32, grid: Grid, range: Option<Span>, motion: Option<&Motion>) {
        let p = ui.painter_at(self.outer);
        p.rect_filled(self.outer, 0., theme::INPUT_BG);
        let ruler = Rect::from_min_max(self.outer.min, pos2(self.outer.right(), self.plot.top() + 19.));
        p.rect_filled(ruler, 0., theme::SURFACE);
        p.rect_filled(self.events, 0., theme::PANEL);
        p.vline(self.plot.left() - 5., self.outer.y_range(), (1., theme::BORDER));
        for row in [self.clip, self.events] {
            p.hline(self.outer.x_range(), row.bottom(), (1., theme::BORDER));
        }

        p.rect_filled(Rect::from_min_max(self.outer.min, pos2(self.plot.left() - 8.0, self.plot.bottom())), theme::RADIUS, theme::PANEL);
        self.caption(&p, &format!("{} FPS", grid.fps), self.plot.top() + 11.0, false);
        self.caption(&p, name, self.clip.center().y, true);
        self.caption(&p, t("anim_track.events"), self.events.center().y, false);
        if let (Some(row), Some(motion)) = (self.motion, motion) {
            self.caption(&p, t("anim_track.root"), row.center().y, false);
            motion.trace(&p, row.shrink2(vec2(0.0, 2.0)), duration, self.span);
        }
        p.rect_filled(self.clip, 1., theme::INFO.gamma_multiply(0.25));
        if self.clip.width() > 175. {
            let seconds = format!("{duration:.3} {}", t("anim_track.seconds"));
            p.text(self.clip.right_center() - vec2(7., 0.), Align2::RIGHT_CENTER, seconds, FontId::monospace(11.), theme::TEXT);
        }

        p.rect_filled(Rect::from_min_max(self.clip.left_top(), self.clip.right_top() + vec2(0.0, 2.0)), 1, theme::INFO);
        let num = (self.plot.width() / 72.0).floor().clamp(2.0, 18.0) as usize;
        let step = self.span.size() / num as f32;
        let scale = 10.0f32.powf(step.log10().floor());
        let tick = [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().map(|n| n * scale).find(|s| *s >= step).unwrap_or(step);
        // The same tenth-second tick can be 0.1 or 10 * 0.01 in f32.
        // Don't jump from 0.1 to 0.100 just because the panel was resized.
        let precision = [10.0, 100.0, 1000.0]
            .into_iter()
            .position(|scale| {
                let n = tick * scale;
                n > 0.5 && (n - n.round()).abs() < 0.0001
            })
            .unwrap_or(3)
            + 1;
        let axis = |x, y| pos2(x, self.plot.top() + y);
        let draw = |t: f32, align: Align2| {
            let x = self.x(t);
            p.text(axis(x, 10.0), align, format!("{t:.precision$}"), FontId::monospace(12.0), theme::TEXT_DIM);
            p.line_segment([axis(x, 19.0), pos2(x, self.plot.bottom() - 2.0)], (1.0, theme::CHECKBOX_BORDER.gamma_multiply(0.60)));
        };
        draw(self.span.start, Align2::LEFT_CENTER);
        draw(self.span.end, Align2::RIGHT_CENTER);
        let first = (self.span.start / tick).floor();
        for n in 0..=num + 1 {
            let t = (first + n as f32) * tick;
            if grid.snap {
                let px = self.plot.width() / (self.span.size() * grid.fps as f32);
                if px >= 4. {
                    let first_frame = (t * grid.fps as f32).ceil();
                    for i in 0..(tick * grid.fps as f32).ceil().min(128.) as usize {
                        let frame = (first_frame + i as f32) / grid.fps as f32;
                        if frame < t + tick && self.span.contains(frame) {
                            let x = self.x(frame);
                            p.vline(x, self.plot.top() + 15. ..=self.plot.top() + 19., (1., theme::TEXT_FAINT));
                        }
                    }
                }
            } else {
                for i in 1..5 {
                    let minor = t + tick * i as f32 / 5.;
                    if self.span.contains(minor) {
                        p.vline(self.x(minor), self.plot.top() + 15. ..=self.plot.top() + 19., (1., theme::TEXT_FAINT));
                    }
                }
            }
            let x = self.x(t);
            if x > self.plot.left() + 58.0 && x < self.plot.right() - 58.0 {
                draw(t, Align2::CENTER_CENTER);
            }
        }
        if let Some(span) = range
            && span.end >= self.span.start
            && span.start <= self.span.end
        {
            let a = self.x(span.start);
            let b = self.x(span.end);
            p.rect_filled(Rect::from_min_max(axis(a, 20.0), pos2(b, self.plot.bottom())), 0, theme::ACCENT.gamma_multiply(0.12));
            for x in [a, b] {
                p.line_segment([axis(x, 20.0), pos2(x, self.plot.bottom())], (1.0, theme::ACCENT_HOVER));
                p.rect_filled(Rect::from_center_size(axis(x, 22.0), vec2(6.0, 5.0)), 1, theme::ACCENT_HOVER);
            }
        }
    }

    pub fn playhead(self, ui: &egui::Ui, time: f32) {
        if !self.span.contains(time) {
            return;
        }
        let p = ui.painter_at(self.plot.expand2(vec2(6.0, 0.0)));
        let x = self.x(time);
        let top = self.plot.top() + 17.0;
        p.line_segment([pos2(x, top), pos2(x, self.plot.bottom())], (1.5, theme::ACCENT));
        p.add(egui::Shape::convex_polygon(
            vec![pos2(x - 5.0, top), pos2(x + 5.0, top), pos2(x, top + 7.0)],
            theme::ACCENT,
            egui::Stroke::NONE,
        ));
    }
}

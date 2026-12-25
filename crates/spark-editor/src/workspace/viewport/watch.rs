//! Session-only, read-only motion watches for the embedded game. Samples are made
//! at simulation boundaries, not at UI repaint time. No Lua evaluation or scene writes.
use std::collections::VecDeque;

use eframe::egui::{self, RichText};
use engine::{ObjectId, Vec3, World};

use crate::i18n::t;
use crate::theme::{self, icon};

const MAX_OBJECTS: usize = 8;
const HISTORY: usize = 180;

#[derive(Clone, Copy)]
struct Sample {
    frame: u64,
    time: f64,
    position: Vec3,
}

impl Sample {
    fn read(world: &World, id: ObjectId) -> Option<Self> {
        world.scene.get(id).filter(|object| !object.is_transient())?;
        let position = world.scene.world_position(id);
        (position.is_finite() && world.time.elapsed.is_finite()).then_some(Self {
            frame: world.time.frame,
            time: world.time.elapsed,
            position,
        })
    }
}

struct Trace {
    id: ObjectId,
    history: VecDeque<Sample>,
    axis: usize,
    above: bool,
    threshold: f32,
    armed: bool,
    triggered: Option<u64>,
}

impl Trace {
    fn new(id: ObjectId, first: Sample) -> Self {
        let mut history = VecDeque::with_capacity(HISTORY);
        history.push_back(first);
        Self { id, history, axis: 1, above: false, threshold: first.position.y, armed: false, triggered: None }
    }

    fn sample(&mut self, current: Sample) -> bool {
        let Some(last) = self.history.back().copied() else { return false };
        if current.frame == last.frame {
            return false;
        }
        let passed = |s: Sample| if self.above { s.position[self.axis] > self.threshold } else { s.position[self.axis] < self.threshold };
        let hit = self.armed && !passed(last) && passed(current) && current.frame > last.frame;
        if self.history.len() >= HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(current);
        if hit {
            self.armed = false;
            self.triggered = Some(current.frame);
        }
        hit
    }

    fn graph(&self, ui: &mut egui::Ui, height: f32) {
        let data = &self.history;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(1.0), height), egui::Sense::hover());
        if !ui.is_rect_visible(rect) || rect.width() < 60.0 || data.is_empty() {
            return;
        }
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 0., theme::INPUT_BG);
        let mut plot = rect.shrink(5.0);
        if rect.width() > 180. {
            plot.min.x += 55.;
        }
        let axis = self.axis;
        let ink = theme::AXES[axis];
        if plot.height() > 64. {
            plot.max.y -= 16.;
        }
        for i in 1..8 {
            let x = plot.left() + plot.width() * i as f32 / 8.;
            paint.vline(x, plot.y_range(), (1., theme::PANEL));
        }
        for i in [0.25, 0.75] {
            paint.hline(plot.x_range(), plot.top() + i * plot.height(), (1., theme::PANEL));
        }

        let mut low = data.iter().map(|p| p.position[axis]).fold(f32::INFINITY, f32::min);
        let mut high = data.iter().map(|p| p.position[axis]).fold(f32::NEG_INFINITY, f32::max);
        if self.armed || self.triggered.is_some() {
            low = low.min(self.threshold);
            high = high.max(self.threshold);
        }
        if rect.width() > 180. {
            let font = egui::FontId::monospace(11.);
            if (high - low).abs() < 0.00001 {
                paint.text(
                    egui::pos2(rect.left() + 4., plot.center().y),
                    egui::Align2::LEFT_CENTER,
                    format!("{high:.3}"),
                    font.clone(),
                    ink,
                );
            } else {
                paint.text(rect.left_top() + egui::vec2(4., 2.), egui::Align2::LEFT_TOP, format!("{high:.2}"), font.clone(), theme::TEXT);
                paint.text(
                    rect.left_bottom() + egui::vec2(4., -2.),
                    egui::Align2::LEFT_BOTTOM,
                    format!("{low:.2}"),
                    font.clone(),
                    theme::TEXT,
                );
            }
            if let (Some(first), Some(last)) = (data.front(), data.back()) {
                paint.text(
                    rect.right_bottom() - egui::vec2(5., 2.),
                    egui::Align2::RIGHT_BOTTOM,
                    format!("#{}–{} · {:.2} {}", first.frame, last.frame, last.time - first.time, crate::i18n::t("units.s")),
                    font,
                    theme::TEXT_DIM,
                );
            }
        }
        let span = (f64::from(high) - f64::from(low)).max(0.001);
        let mid = (f64::from(low) + f64::from(high)) * 0.5;
        let y = |v: f32| plot.center().y - ((f64::from(v) - mid) / span) as f32 * plot.height();
        let x = |i: usize| plot.left() + i as f32 * plot.width() / (data.len() - 1).max(1) as f32;
        paint.hline(plot.x_range(), plot.center().y, egui::Stroke::new(1.0, theme::BORDER));
        if self.armed || self.triggered.is_some() {
            paint.hline(plot.x_range(), y(self.threshold), egui::Stroke::new(1.0, theme::WARN));
        }
        let points: Vec<_> = data.iter().enumerate().map(|(i, p)| egui::pos2(x(i), y(p.position[axis]))).collect();
        if let Some(point) = points.last() {
            paint.circle_filled(*point, 5., ink.gamma_multiply(0.25));
            paint.circle_filled(*point, 2.8, ink);
        }
        if let Some(index) = self.triggered.and_then(|hit| data.iter().position(|sample| sample.frame == hit)) {
            paint.vline(x(index), plot.y_range(), egui::Stroke::new(1.0, theme::WARN));
        }
        if let Some(pointer) = response.hover_pos() {
            let at = (((pointer.x - plot.left()) / plot.width()).clamp(0.0, 1.0) * (data.len() - 1) as f32).round() as usize;
            let sample = data[at];
            let [x, y, z] = sample.position.to_array();
            paint.vline(points[at].x, plot.y_range(), (1., theme::TEXT_FAINT));
            paint.circle_filled(points[at], 3.0, theme::TEXT);
            response.on_hover_text(format!("#{}  ·  {:.3} s\nX {x:.3}   Y {y:.3}   Z {z:.3}", sample.frame, sample.time));
        }
        if points.len() > 1 {
            paint.add(egui::Shape::line(points, egui::Stroke::new(1.6, ink)));
        }
    }

    fn select_axis(&mut self, axis: usize, current: Sample) {
        if self.axis != axis {
            self.axis = axis;
            self.threshold = current.position[axis];
            self.armed = false;
            self.triggered = None;
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let Some(current) = self.history.back().copied() else { return };
        let axes = ["X", "Y", "Z"];
        let width = ui.clip_rect().width();
        if width >= 920. {
            ui.weak(t("watch.world"));
        }
        for (i, key) in axes.iter().enumerate() {
            if ui.selectable_label(self.axis == i, RichText::new(*key).color(theme::AXES[i])).clicked() {
                self.select_axis(i, current);
            }
        }
        ui.monospace(format!("{:.3}", current.position[self.axis]));
        ui.separator();
        if let Some(last) = self.history.iter().rev().nth(1) {
            let dt = current.time - last.time;
            let rate = (f64::from(current.position[self.axis]) - f64::from(last.position[self.axis])) / dt;
            if width >= 720. && dt > 0.0 && rate.is_finite() {
                ui.weak(format!("{rate:+.2} {}/s", axes[self.axis])).on_hover_text(t("watch.rate"));
            }
        }
        if width >= 920. {
            ui.weak(format!("#{}  ·  {:.2} {}", current.frame, current.time, crate::i18n::t("units.s")));
        }
        ui.separator();
        if ui.checkbox(&mut self.armed, t("watch.on_cross")).on_hover_text(t("watch.edge")).changed() {
            self.triggered = None;
        }
        ui.label(axes[self.axis]);
        let lower = ui.selectable_value(&mut self.above, false, "<").changed();
        let higher = ui.selectable_value(&mut self.above, true, ">").changed();
        let edited = ui.add(egui::DragValue::new(&mut self.threshold).speed(0.01).max_decimals(4)).changed();
        if lower || higher || edited {
            self.triggered = None;
        }
        if let Some(frame) = self.triggered {
            ui.label(RichText::new(format!("{} #{frame}", t("watch.hit"))).color(theme::WARN).strong());
        }
    }
}

#[derive(Default)]
pub(super) struct Watches {
    tabs: Vec<Trace>,
    current: Option<ObjectId>,
}

impl Watches {
    pub(super) fn watch(&mut self, world: &World, id: ObjectId) -> bool {
        if !self.tabs.iter().any(|trace| trace.id == id) {
            if self.tabs.len() >= MAX_OBJECTS {
                return false;
            }
            let Some(first) = Sample::read(world, id) else { return false };
            self.tabs.push(Trace::new(id, first));
        }
        self.current = Some(id);
        true
    }

    pub(super) fn capture(&mut self, world: &World) -> Option<ObjectId> {
        let mut hit = None;
        self.tabs.retain_mut(|trace| {
            let Some(sample) = Sample::read(world, trace.id) else { return false };
            if trace.sample(sample) && hit.is_none() {
                hit = Some(trace.id);
            }
            true
        });
        if let Some(id) = hit {
            self.current = Some(id);
        }
        hit
    }

    pub(super) fn button(&mut self, ui: &mut egui::Ui, world: &World, id: ObjectId) -> bool {
        let exists = self.tabs.iter().any(|trace| trace.id == id);
        let available = exists || self.tabs.len() < MAX_OBJECTS;
        let label = if exists { t("watch.show") } else { t("watch.add") };
        let help = if available { t("watch.hint") } else { t("watch.full") };
        ui.add_enabled(available, egui::Button::new(format!("{}  {label}", icon::PROFILER)).truncate())
            .on_hover_text(help)
            .on_disabled_hover_text(help)
            .clicked()
            && self.watch(world, id)
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, world: &World, selected: &mut Option<ObjectId>) {
        self.tabs.retain(|trace| world.scene.contains(trace.id));
        if !self.tabs.iter().any(|trace| Some(trace.id) == self.current) {
            self.current = self.tabs.first().map(|trace| trace.id);
        }
        ui.horizontal_wrapped(|ui| {
            let Some(active) = self.current else {
                ui.label(RichText::new(t("watch.title")).strong());
                if let Some(id) = *selected {
                    self.button(ui, world, id);
                }
                ui.weak(t("watch.empty"));
                return;
            };
            // A short bottom dock is the default, not an exception. Watch, axes and the
            // pause condition share one line. Extra targets never push the plot off-screen.
            let name = |id: ObjectId| {
                let name = world.scene.get(id).map(|o| o.name.as_str()).unwrap_or("?");
                format!("{name}  #{}", id.index())
            };
            let width = ui.available_width();
            if width > 1180.0 {
                ui.label(RichText::new(t("watch.title")).strong());
            }
            let current = name(active);
            if self.tabs.len() > 1 {
                egui::ComboBox::from_id_salt("watched-target")
                    .width(148.0)
                    .truncate()
                    .selected_text(&current)
                    .show_ui(ui, |ui| {
                        for trace in &self.tabs {
                            let text = name(trace.id);
                            let label = RichText::new(&text).color(if trace.triggered.is_some() { theme::WARN } else { theme::TEXT });
                            if ui.add(egui::Button::selectable(trace.id == active, label).truncate()).on_hover_text(text).clicked() {
                                *selected = Some(trace.id);
                                self.current = Some(trace.id);
                            }
                        }
                    })
                    .response
                    .on_hover_text(current);
            } else if ui
                .add_sized([width.clamp(64.0, 148.0), 22.0], egui::Button::selectable(true, &current).truncate())
                .on_hover_text(current)
                .clicked()
            {
                *selected = Some(active);
            }
            if theme::icon_button_sized(ui, icon::CLOSE, false, t("watch.remove"), 22.0).clicked() {
                self.tabs.retain(|trace| Some(trace.id) != self.current);
                self.current = self.tabs.first().map(|trace| trace.id);
                return;
            }
            if let Some(id) = *selected
                && !self.tabs.iter().any(|trace| trace.id == id)
            {
                let enabled = self.tabs.len() < MAX_OBJECTS;
                if ui
                    .add_enabled_ui(enabled, |ui| {
                        theme::icon_button_sized(ui, icon::PLUS, false, if enabled { t("watch.add") } else { t("watch.full") }, 22.0)
                    })
                    .inner
                    .clicked()
                {
                    self.watch(world, id);
                }
            }
            if let Some(trace) = self.tabs.iter_mut().find(|trace| Some(trace.id) == self.current) {
                trace.controls(ui);
            }
        });
        if let Some(trace) = self.tabs.iter_mut().find(|trace| Some(trace.id) == self.current) {
            let used = ui.next_widget_position().y - ui.min_rect().top();
            let height = (ui.clip_rect().height() - used - 6.0).clamp(28.0, 144.0);
            if ui.available_width() >= 540.
                && height >= 60.
                && let Some(sample) = trace.history.back().copied()
            {
                ui.horizontal_top(|ui| {
                    let w = ui.available_width() - 140.;
                    ui.allocate_ui_with_layout(egui::vec2(w, height), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(w);
                        trace.graph(ui, height);
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.spacing_mut().interact_size.y = 18.;
                        for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
                            let color = theme::AXES[i];
                            let row = egui::Button::selectable(trace.axis == i, RichText::new(*axis).color(color).size(12.))
                                .right_text(RichText::new(format!("{:.3}", sample.position[i])).monospace().size(12.).color(theme::TEXT));
                            if ui.add_sized([125., 18.], row).clicked() {
                                trace.select_axis(i, sample);
                            }
                        }
                    });
                });
            } else {
                trace.graph(ui, height);
            }
        }
    }
}

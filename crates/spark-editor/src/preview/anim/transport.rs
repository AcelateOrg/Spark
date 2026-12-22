//! Clip choice above the studio, local playback directly beside the timeline.
//! These commands never start the game. The only scene edit here begins a draft.
use super::{AnimationPreview, Choice, Clip, SceneDocument, SceneEvent, Target, markers};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use eframe::egui::{self, RichText, Ui, vec2};

impl AnimationPreview {
    /// Returns true only for the explicit transition rehearsal, not ordinary clip selection.
    pub(super) fn header(&mut self, ui: &mut Ui, target: &Target, doc: &SceneDocument) -> bool {
        let mut rehearse = false;
        let state = markers::machine(doc).map(|m| m.initial.as_str()).filter(|name| !name.is_empty());
        if self.choice == Choice::Machine && state.is_none() {
            self.choice = Choice::Clip(0);
        }
        let current = match self.choice {
            Choice::Clip(i) => target.clips.get(i).map_or("", |c| c.name.as_str()),
            Choice::Machine => markers::machine(doc).and_then(markers::initial).or(state).unwrap_or_default(),
        };
        let saved = tf("anim_track.saved", &[("state", &state.unwrap_or_default())]);
        ui.horizontal(|ui| {
            let wide = ui.available_width() >= 555.0;
            if wide && let Some(node) = doc.primary() {
                theme::symbol_label(ui, icon::ANIMATOR, 17.0, theme::TEXT_DIM);
                let name = doc.display_name(node);
                let width = ui.painter().layout_no_wrap(name.clone(), egui::FontId::proportional(13.0), theme::TEXT).size().x.min(140.0);
                ui.allocate_ui(vec2(width + 2.0, 26.0), |ui| {
                    ui.add(egui::Label::new(RichText::new(&name).size(13.0).strong()).truncate())
                        .on_hover_text(format!("{name}\n{}", target.model.display()));
                });
                ui.separator();
            }
            let w = (ui.available_width() * 0.40).clamp(180.0, 220.0);
            ui.allocate_ui(vec2(w, 26.0), |ui| {
                ui.add_enabled_ui(!self.track.editing(), |ui| {
                    egui::ComboBox::from_id_salt("preview-animation-clip")
                        .width(w)
                        .truncate()
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            ui.set_max_width(420.0);
                            if state.is_some() {
                                if ui
                                    .add(egui::Button::selectable(self.choice == Choice::Machine, &saved).truncate())
                                    .on_hover_text(&saved)
                                    .clicked()
                                {
                                    self.choice = Choice::Machine;
                                }
                                if markers::can_author(doc) {
                                    rehearse = ui.button(t("anim_probe.open")).on_hover_text(t("anim_probe.hint")).clicked();
                                }
                                ui.separator();
                            }
                            for (i, c) in target.clips.iter().enumerate() {
                                let label = format!("{} · {:.3} {}", c.name, c.duration, t("anim_track.seconds"));
                                if ui
                                    .add(egui::Button::selectable(self.choice == Choice::Clip(i), &label).truncate())
                                    .on_hover_text(&label)
                                    .clicked()
                                {
                                    self.choice = Choice::Clip(i);
                                }
                            }
                        })
                        .response
                        .on_hover_text(format!("{}: {current}", t("preview.clip")));
                });
            });
            if ui.available_width() > 224.0
                && let Some(clip) = self.active(doc, target)
            {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{:.2} {}", clip.duration, t("anim_track.seconds"))).size(12.0).color(theme::TEXT_DIM),
                    )
                    .truncate(),
                );
            }
            if let Some(stage) = &self.loaded.stage {
                let w = ui.available_width();
                let reserve = if w > 325.0 {
                    324.0
                } else if w > 164.0 {
                    162.0
                } else {
                    102.0
                };
                ui.add_space((w - reserve).max(0.0));
                self.studio.controls(ui, stage, &mut self.orbit, &mut self.turntable);
            }
        });
        rehearse
    }

    pub(super) fn begin_event(&mut self, doc: &SceneDocument, clip: &Clip, events: &mut Vec<SceneEvent>) {
        if let Err(e) = self.track.begin(doc, clip, self.time, None, true) {
            events.push(SceneEvent::Error(e));
        } else {
            self.time = self.grid.quantize(self.time, clip.duration);
        }
    }

    fn clock(&mut self, ui: &mut Ui, clip: &Clip) {
        let mut time = self.time;
        if ui
            .add(
                egui::DragValue::new(&mut time)
                    .speed(0.003)
                    .range(0.0..=clip.duration)
                    .fixed_decimals(3)
                    .custom_formatter(|n, _| {
                        let ms = (n * 1000.0).round() as u64;
                        format!("{:02}:{:02}.{:03}", ms / 60_000, (ms / 1000) % 60, ms % 1000)
                    })
                    .custom_parser(|s| {
                        let n = if let Some((m, s)) = s.split_once(':') {
                            m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?
                        } else {
                            s.parse::<f64>().ok()?
                        };
                        n.is_finite().then_some(n)
                    }),
            )
            .on_hover_text(t("anim_track.scrub_hint"))
            .changed()
        {
            self.time = self.grid.quantize(time, clip.duration);
        }
    }

    fn speed(&mut self, ui: &mut Ui) {
        ui.add(egui::DragValue::new(&mut self.speed).speed(0.02).range(0.0..=4.0).fixed_decimals(2).suffix("×"))
            .on_hover_text(t("preview.speed"));
    }

    fn options(&mut self, ui: &mut Ui, clip: &Clip, compact: bool, tiny: bool) {
        ui.spacing_mut().interact_size.y = 25.0;
        if compact {
            ui.horizontal(|ui| {
                ui.label(t("preview.speed"));
                self.speed(ui);
            });
            if ui.button(t("anim_track.rewind")).clicked() {
                self.time = 0.0;
            }
            if ui.button(t("anim_track.end")).clicked() {
                self.time = clip.duration;
            }
            if tiny {
                ui.checkbox(&mut self.grid.snap, t("anim_track.snap"));
            }
        }
        ui.horizontal(|ui| {
            ui.label("FPS").on_hover_text(t("anim_track.fps_hint"));
            for fps in [24, 30, 60, 120] {
                ui.selectable_value(&mut self.grid.fps, fps, fps.to_string()).on_hover_text(t("anim_track.fps_hint"));
            }
        });
        ui.separator();
        let window = &mut self.track.window;
        ui.label(t("anim_track.zoom"));
        ui.horizontal(|ui| {
            for zoom in [1, 2, 4, 8, 16] {
                if ui.selectable_label(window.zoom == zoom as f32, format!("{zoom}×")).clicked() {
                    let pivot = if window.visible(clip.duration).contains(self.time) {
                        self.time
                    } else {
                        let span = window.visible(clip.duration);
                        span.start + span.size() * 0.5
                    };
                    window.magnify(clip.duration, pivot, zoom as f32 / window.zoom);
                }
            }
        });
        ui.separator();
        if let Some(range) = window.range {
            ui.label(format!("{:.3} – {:.3} {}", range.start, range.end, t("anim_track.seconds")));
            if ui.button(t("anim_track.fit_range")).clicked() {
                window.fit_range(clip.duration);
            }
            if ui.button(t("anim_track.clear_range")).clicked() {
                window.range = None;
            }
        } else {
            ui.add(egui::Label::new(t("anim_track.range_hint")).wrap());
        }
    }

    pub(super) fn transport(&mut self, ui: &mut Ui, doc: &SceneDocument, clip: &Clip, events: &mut Vec<SceneEvent>) -> bool {
        let mut toggle = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let width = ui.available_width();
            let compact = width < 484.0;
            let tiny = width < 371.0;
            if !compact && theme::icon_button(ui, icon::RESTART, false, t("anim_track.rewind")).clicked() {
                self.time = 0.0;
            }
            if theme::icon_button(ui, icon::ARROW_LEFT, false, t("anim_track.previous")).clicked() {
                self.time = self.grid.step(self.time, clip.duration, false);
            }
            let (glyph, hint) =
                if self.playing { (icon::PAUSE, t("anim_track.pause_local")) } else { (icon::RUN, t("anim_track.play_local")) };
            toggle = ui.add_enabled_ui(!self.track.editing(), |ui| theme::tool_button(ui, glyph, "", theme::INFO, hint)).inner.clicked();
            if theme::icon_button(ui, icon::ARROW_RIGHT, false, t("anim_track.next")).clicked() {
                self.time = self.grid.step(self.time, clip.duration, true);
            }
            if !compact && theme::icon_button(ui, icon::STEP, false, t("anim_track.end")).clicked() {
                self.time = clip.duration;
            }
            if width > 580. {
                ui.separator();
            }
            if theme::icon_button(ui, icon::LOOP, self.grid.looping, t("anim_track.loop")).clicked() {
                self.grid.looping = !self.grid.looping;
            }
            if !compact {
                self.speed(ui);
            }
            self.clock(ui, clip);
            if width > 675. {
                ui.label(
                    RichText::new(format!(
                        "#{:04} / {:04}",
                        (self.time * self.grid.fps as f32).round() as u32,
                        (clip.duration * self.grid.fps as f32).round() as u32
                    ))
                    .monospace()
                    .color(theme::TEXT_DIM),
                );
                ui.separator();
            }
            if !tiny && theme::icon_button(ui, icon::SNAP, self.grid.snap, t("anim_track.snap")).clicked() {
                self.grid.snap = !self.grid.snap;
            }
            let label = if width > 635.0 { format!("{:.1}×", self.track.window.zoom) } else { String::new() };
            let options = theme::command_button(ui, icon::INSPECTOR, &label, self.track.window.range.is_some(), t("anim_track.options"));
            egui::Popup::menu(&options)
                .width(241.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.options(ui, clip, compact, tiny));
            if let Some(span) = self.track.window.range
                && ui.available_width() > 280.0
            {
                ui.label(
                    RichText::new(format!("{:.3} – {:.3} {}", span.start, span.end, t("anim_track.seconds")))
                        .size(12.0)
                        .color(theme::ACCENT_HOVER),
                );
                if theme::icon_button(ui, icon::CLOSE, false, t("anim_track.clear_range")).clicked() {
                    self.track.window.range = None;
                }
            }
            if markers::can_author(doc) {
                let text = t("anim_track.add");
                let label = if ui.available_width() > theme::command_width(ui, text) + 22.0 { text } else { "" };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled_ui(!self.track.editing(), |ui| {
                            theme::tool_button(ui, icon::PLUS, label, theme::ACCENT_HOVER, t("anim_track.new"))
                        })
                        .inner
                        .clicked()
                    {
                        self.begin_event(doc, clip, events);
                    }
                });
            }
        });
        toggle
    }
}

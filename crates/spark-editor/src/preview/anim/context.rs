//! Clip and event properties are shown exactly once: in the active Inspector,
//! or inline if the Inspector is pinned, hidden or showing a different tab.
use super::markers;
use super::track::{self, entries};
use super::{AnimationPreview, Blocked, Clip, SceneDocument, SceneEvent, Target};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use eframe::egui::{self, RichText, Ui, vec2};
use engine::anim_graph::EventArg;

impl AnimationPreview {
    pub(crate) fn inspector_ui(&mut self, ui: &mut Ui, doc: Option<&mut SceneDocument>, events: &mut Vec<SceneEvent>) {
        let Some(doc) = doc else {
            ui.weak(Blocked::NoScene.text());
            return;
        };
        // Dock traversal is not a contract: the side panel may paint before the canvas.
        self.sync_selection(doc);
        if let Some(probe) = &self.probe {
            ui.strong(t("anim_probe.open"));
            ui.weak(t("anim_probe.hint"));
            probe.history(ui);
            return;
        }
        let Some(target) = self.loaded.target.clone() else {
            ui.weak(t("anim_track.pick_rig"));
            return;
        };
        let Some(clip) = self.active(doc, &target).filter(|c| markers::unambiguous(&target, c)) else {
            ui.weak(t("anim_track.bad_clip"));
            return;
        };
        self.prepare_clip(clip, events);
        let before = self.time;
        let editable = markers::can_author(doc);
        let compact = editable && ui.available_height() < 310.0 && ui.available_width() >= 222.0;
        egui::ScrollArea::vertical().id_salt(("clip-properties", doc.primary(), &clip.name)).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 26.0;
            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
            ui.horizontal(|ui| {
                theme::symbol_label(ui, icon::ANIMATOR, 17.0, theme::INFO);
                let name = egui::Label::new(RichText::new(&clip.name).size(13.0).strong()).truncate();
                if compact {
                    // Reserve the action buttons even for a long imported name.
                    let w = (ui.available_width() - 144.0).max(36.0);
                    ui.allocate_ui(vec2(w, 26.0), |ui| {
                        ui.add(name).on_hover_text(&clip.name);
                    });
                    self.clip_actions(ui, doc, &target, clip, events);
                } else {
                    ui.add(name).on_hover_text(&clip.name);
                }
            });
            let duration = format!(
                "{:.3} {} · {} {}",
                clip.duration,
                t("anim_track.seconds"),
                (clip.duration * self.grid.fps as f32).round() as u64,
                t("anim_track.frames")
            );
            let details = |ui: &mut Ui| {
                ui.add(egui::Label::new(RichText::new(&duration).size(12.0).color(theme::TEXT_DIM)).truncate())
                    .on_hover_text(t("anim_track.fps_hint"));
            };
            if !compact {
                egui::Frame::new().fill(theme::INPUT_BG).inner_margin(8.).corner_radius(4.).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let total = (clip.duration * self.grid.fps as f32).round() as u64;
                    let current = (self.time * self.grid.fps as f32).round() as u64;
                    ui.horizontal_wrapped(|ui| {
                        theme::readout(ui, t("anim_track.frames"), format!("{current} / {total}"), theme::INFO);
                        ui.separator();
                        ui.weak(format!("{} FPS", self.grid.fps)).on_hover_text(t("anim_track.fps_hint"));
                    });
                    let (bar, response) = ui.allocate_exact_size(vec2(ui.available_width(), 14.), egui::Sense::click_and_drag());
                    if (response.clicked() || response.dragged())
                        && let Some(p) = response.interact_pointer_pos()
                    {
                        let time = clip.duration * ((p.x - bar.left()) / bar.width().max(1.)).clamp(0., 1.);
                        self.time = self.grid.quantize(time, clip.duration);
                    }
                    response.on_hover_text(t("anim_track.scrub_hint"));
                    let track = bar.shrink2(vec2(0., 5.));
                    let x = track.left() + track.width() * (self.time / clip.duration.max(f32::EPSILON)).clamp(0., 1.);
                    ui.painter().rect_filled(track, 2., theme::RAISED);
                    ui.painter().rect_filled(egui::Rect::from_min_max(track.min, egui::pos2(x, track.bottom())), 2., theme::INFO);
                    ui.painter().circle_filled(egui::pos2(x, bar.center().y), 4., theme::TEXT);
                    ui.horizontal(|ui| {
                        ui.monospace(format!("{:.3} {}", self.time, t("anim_track.seconds")));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(format!("{:.3} {}", clip.duration, t("anim_track.seconds")));
                        });
                    });
                });
                if !editable {
                    Self::select_root(ui, doc);
                    ui.weak(t("anim_track.root_required"));
                    return;
                }
                ui.horizontal(|ui| self.clip_actions(ui, doc, &target, clip, events));
                ui.separator();
            }
            let list = entries(doc, clip);
            let count = tf("anim_track.count", &[("n", &list.len())]);
            if compact {
                ui.horizontal(|ui| {
                    ui.strong(count);
                    ui.separator();
                    details(ui);
                });
            } else {
                ui.strong(count);
            }
            if self.track.editing() {
                self.fields(ui, doc, clip, events, false);
                return;
            }
            if list.is_empty() {
                if theme::tool_button(ui, icon::PLUS, t("anim_track.add"), theme::ACCENT_HOVER, t("anim_track.new")).clicked() {
                    self.begin_event(doc, clip, events);
                }
                return;
            }
            let mut action = None;
            if let Some((index, selected)) = list.iter().copied().find(|(i, _)| Some(*i) == self.track.selected) {
                ui.horizontal(|ui| {
                    action = edit_buttons(ui, true);
                    ui.add(egui::Label::new(RichText::new(&selected.name).color(theme::ACCENT_HOVER)).truncate())
                        .on_hover_text(track::label(selected));
                });
                for arg in &selected.payload {
                    let value = if let Some(s) = &arg.text {
                        s.clone()
                    } else if let Some(n) = arg.number {
                        n.to_string()
                    } else if let Some(b) = arg.flag {
                        t(if b { "anim_track.yes" } else { "anim_track.no" }).to_owned()
                    } else if let Some(v) = arg.vector {
                        format!("{:.3}, {:.3}, {:.3}", v.x, v.y, v.z)
                    } else {
                        String::new()
                    };
                    let text = format!("{} · {value}", arg.name);
                    ui.add(egui::Label::new(RichText::new(&text).size(12.0).color(theme::TEXT_DIM)).truncate()).on_hover_text(text);
                }
                if let Some(delete) = action {
                    self.edit_event(doc, clip, index, delete, events);
                    return;
                }
            }
            let mut chosen = None;
            egui::ScrollArea::vertical().id_salt("clip-events").max_height(280.0).auto_shrink([false, true]).show_rows(
                ui,
                25.0,
                list.len(),
                |ui, range| {
                    for row in range {
                        let (i, m) = list[row];
                        let label = track::label(m);
                        let response = ui
                            .push_id(i, |ui| {
                                ui.add_sized(
                                    [ui.available_width(), 25.0],
                                    egui::Button::selectable(self.track.selected == Some(i), &label).truncate(),
                                )
                            })
                            .inner
                            .on_hover_text(format!("#{} · {label}", i + 1));
                        if response.clicked() {
                            chosen = Some((i, m.time, response.double_clicked()));
                        }
                    }
                },
            );
            if let Some((i, time, edit)) = chosen {
                self.track.select(i);
                self.time = time.clamp(0.0, clip.duration);
                self.playing = false;
                if edit {
                    self.edit_event(doc, clip, i, false, events);
                }
            }
        });
        self.finish_edit(before, doc, clip, events);
    }

    pub(super) fn inline(&mut self, ui: &mut Ui, doc: &mut SceneDocument, target: &Target, clip: &Clip, events: &mut Vec<SceneEvent>) {
        if self.track.editing() {
            self.fields(ui, doc, clip, events, true);
            return;
        }
        ui.horizontal(|ui| {
            if !markers::can_author(doc) {
                Self::select_root(ui, doc);
                ui.add(egui::Label::new(t("anim_track.root_required")).truncate()).on_hover_text(t("anim_track.root_required"));
                return;
            }
            self.clip_actions(ui, doc, target, clip, events);
            let action = edit_buttons(ui, self.track.selected.is_some());
            if let (Some(i), Some(delete)) = (self.track.selected, action) {
                self.edit_event(doc, clip, i, delete, events);
                return;
            }
            let list = entries(doc, clip);
            if list.is_empty() {
                return;
            }
            let current = list
                .iter()
                .find(|(i, _)| Some(*i) == self.track.selected)
                .map(|(_, m)| track::label(m))
                .unwrap_or_else(|| tf("anim_track.count", &[("n", &list.len())]));
            let w = ui.available_width().clamp(72.0, 240.0);
            ui.allocate_ui(vec2(w, 26.0), |ui| {
                egui::ComboBox::from_id_salt("picked-event")
                    .width(w)
                    .truncate()
                    .selected_text(&current)
                    .show_ui(ui, |ui| {
                        ui.set_max_width(360.0);
                        for (i, m) in list {
                            let label = format!("#{}   {}", i + 1, track::label(m));
                            if ui
                                .add(egui::Button::selectable(self.track.selected == Some(i), &label).truncate())
                                .on_hover_text(&label)
                                .clicked()
                            {
                                self.track.select(i);
                                self.time = m.time.clamp(0.0, clip.duration);
                                self.playing = false;
                            }
                        }
                    })
                    .response
                    .on_hover_text(&current);
            });
        });
    }

    fn clip_actions(&mut self, ui: &mut Ui, doc: &mut SceneDocument, target: &Target, clip: &Clip, events: &mut Vec<SceneEvent>) {
        let start = markers::machine(doc).and_then(markers::initial) == Some(clip.name.as_str());
        let text = if start { t("anim_track.start") } else { t("anim_track.set_start") };
        let fits = theme::command_width(ui, text) + 26.0 + ui.spacing().item_spacing.x <= ui.available_width();
        let label = if fits { text } else { "" };
        ui.add_enabled_ui(!self.track.editing(), |ui| {
            if theme::command_button(ui, icon::FIRST_FRAME, label, start, t("anim_track.start_hint")).clicked()
                && !start
                && let Err(e) = markers::set_start(doc, target, clip)
            {
                events.push(SceneEvent::Error(e));
            }
            if ui
                .add_enabled_ui(doc.is_dirty(), |ui| theme::icon_button_sized(ui, icon::SAVE, false, t("anim_track.save"), 26.0))
                .inner
                .clicked()
            {
                events.push(SceneEvent::SaveScene);
            }
        });
    }

    fn edit_event(&mut self, doc: &mut SceneDocument, clip: &Clip, index: usize, delete: bool, events: &mut Vec<SceneEvent>) {
        if let Err(e) = self.track.begin(doc, clip, self.time, Some(index), true) {
            events.push(SceneEvent::Error(e));
        } else if delete {
            if let Err(e) = self.track.commit(doc, clip, true) {
                events.push(SceneEvent::Error(e));
            }
        } else if let Some(d) = &self.track.draft {
            self.time = d.time.clamp(0.0, clip.duration);
        }
    }

    fn fields(&mut self, ui: &mut Ui, doc: &mut SceneDocument, clip: &Clip, events: &mut Vec<SceneEvent>, inline: bool) {
        let Some(d) = &mut self.track.draft else { return };
        let mut accept = false;
        let mut cancel = false;
        let mut enter = false;
        let mut row = |ui: &mut Ui| {
            if inline {
                accept = ui
                    .add_enabled_ui(d.valid(clip), |ui| theme::icon_button(ui, icon::CHECK_MARK, true, t("anim_track.apply")))
                    .inner
                    .on_disabled_hover_text(t("anim_track.invalid"))
                    .clicked();
                cancel = theme::icon_button(ui, icon::CLOSE, false, t("anim_track.cancel")).clicked();
                if !d.payload.is_empty() {
                    let open = theme::icon_button(ui, icon::LIST, false, t("anim_track.payload"));
                    egui::Popup::menu(&open).width(240.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                        egui::ScrollArea::vertical().max_height(210.0).show(ui, |ui| payload(ui, &mut d.payload));
                    });
                }
            }
            let name = ui
                .add_sized(
                    [ui.available_width().clamp(36.0, 330.0), 26.0],
                    egui::TextEdit::singleline(&mut d.name)
                        .id(egui::Id::new(("clip-marker", doc.path(), doc.primary(), doc.revision(), d.index, &clip.name)))
                        .hint_text(t("anim_track.name")),
                )
                .on_hover_text(t("anim_track.name"));
            if std::mem::take(&mut d.focus) {
                name.request_focus();
                name.scroll_to_me(None);
            }
            enter = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter || cancel {
                name.surrender_focus();
            }
        };
        if inline {
            ui.horizontal(row);
        } else {
            row(ui);
            ui.horizontal(|ui| {
                ui.label(t("preview.scrub"));
                let mut time = d.time;
                if ui
                    .add(
                        egui::DragValue::new(&mut time)
                            .speed(0.002)
                            .range(0.0..=clip.duration)
                            .fixed_decimals(3)
                            .suffix(format!(" {}", t("anim_track.seconds"))),
                    )
                    .changed()
                {
                    self.time = self.grid.quantize(time, clip.duration);
                    d.time = self.time;
                }
            });
            ui.horizontal_wrapped(|ui| {
                cancel = ui.button(t("anim_track.discard")).on_hover_text(t("anim_track.cancel")).clicked();
                accept = ui
                    .add_enabled(d.valid(clip), theme::primary_button(t("anim_track.confirm")))
                    .on_hover_text(t("anim_track.apply"))
                    .on_disabled_hover_text(t("anim_track.invalid"))
                    .clicked();
            });
            if !d.payload.is_empty() {
                ui.separator();
                ui.strong(t("anim_track.payload"));
                payload(ui, &mut d.payload);
            }
        }
        if cancel || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.track.cancel(&mut self.time);
        } else if (accept || enter)
            && let Err(e) = self.track.commit(doc, clip, false)
        {
            events.push(SceneEvent::Error(e));
        }
    }
}

fn edit_buttons(ui: &mut Ui, enabled: bool) -> Option<bool> {
    ui.add_enabled_ui(enabled, |ui| {
        let edit = theme::icon_button(ui, icon::BROOM_NEW, false, t("anim_track.edit")).clicked();
        let delete = theme::icon_button(ui, icon::TRASH, false, t("anim_track.delete")).clicked();
        (edit || delete).then_some(delete)
    })
    .inner
}

fn payload(ui: &mut Ui, args: &mut [EventArg]) {
    for (i, arg) in args.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.add(egui::Label::new(&arg.name).truncate()).on_hover_text(&arg.name);
            if let Some(text) = &mut arg.text {
                ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width()));
            } else if let Some(flag) = &mut arg.flag {
                let key = if *flag { "anim_track.yes" } else { "anim_track.no" };
                ui.checkbox(flag, t(key));
            } else if let Some(number) = &mut arg.number {
                ui.add(egui::DragValue::new(number).speed(0.01));
            } else if let Some(v) = &mut arg.vector {
                ui.horizontal_wrapped(|ui| {
                    for (axis, value) in [("X ", &mut v.x), ("Y ", &mut v.y), ("Z ", &mut v.z)] {
                        ui.add(egui::DragValue::new(value).speed(0.01).prefix(axis));
                    }
                });
            }
        });
    }
}

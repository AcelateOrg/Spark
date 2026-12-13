//! One zoom-independent event lane. The marker index is the component index, not its
//! visual position. The menu can reach every marker even when several occupy one pixel.

use eframe::egui::{self, Align2, FontId, Key, Pos2, Rect, Response, Sense, pos2, vec2};
use engine::anim_graph::AnimMarker;

use super::Clip;
use super::markers::{self, Draft};
use crate::i18n::{t, tf};
use crate::scene::{SceneEvent, document::SceneDocument};
use crate::theme::{self, icon};

#[derive(Default)]
pub(super) struct Track {
    selected: Option<usize>,
    draft: Option<Draft>,
    return_time: f32,
}

type Entry<'a> = (usize, &'a AnimMarker);

fn label(marker: &AnimMarker) -> String {
    format!("{:.3} {} · {}", marker.time, t("anim_track.seconds"), marker.name)
}

fn hit(markers: &[Entry<'_>], rect: Rect, duration: f32, pos: Pos2) -> Option<usize> {
    if (pos.y - rect.center().y).abs() > 10.0 {
        return None;
    }
    markers
        .iter()
        .map(|(i, m)| (*i, (rect.left() + rect.width() * (m.time / duration).clamp(0.0, 1.0) - pos.x).abs()))
        .filter(|(_, dx)| *dx <= 8.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn lane(
    ui: &mut egui::Ui,
    markers: &[Entry<'_>],
    selected: Option<usize>,
    draft: Option<&Draft>,
    clip: &Clip,
    time: f32,
) -> (Response, Rect) {
    let (outer, response) = ui.allocate_exact_size(vec2(ui.available_width().max(40.0), 41.0), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), f64::from(time), t("preview.scrub")));
    let track = Rect::from_min_max(outer.left_top() + vec2(8.0, 18.0), outer.right_bottom() - vec2(8.0, 3.0));
    let x = |v: f32| track.left() + track.width() * (v / clip.duration).clamp(0.0, 1.0);
    let y = track.center().y;
    let p = ui.painter_at(outer);
    p.rect_filled(outer, theme::RADIUS, theme::BG);
    p.line_segment([track.left_center(), track.right_center()], (1.0, theme::BORDER));
    let ticks = if track.width() > 310.0 { 20 } else { 10 };
    for n in 0..=ticks {
        let f = n as f32 / ticks as f32;
        let pos = track.left() + track.width() * f;
        let major = n == 0 || n == ticks || n == ticks / 2;
        if major && (n != ticks / 2 || track.width() > 190.0) {
            let align = if n == 0 {
                Align2::LEFT_TOP
            } else if n == ticks {
                Align2::RIGHT_TOP
            } else {
                Align2::CENTER_TOP
            };
            p.text(pos2(pos, outer.top() + 1.0), align, format!("{:.2}", clip.duration * f), FontId::monospace(10.5), theme::TEXT_DIM);
        }
        let length = if major { 6.0 } else { 3.0 };
        p.line_segment([pos2(pos, y - length), pos2(pos, y + length)], (1.0, if major { theme::TEXT_DIM } else { theme::BORDER }));
    }
    let diamond = |at: f32, primary: bool| {
        let v = if primary { 6.0 } else { 4.5 };
        let center = pos2(x(at), y);
        let points = [vec2(0.0, -v), vec2(v, 0.0), vec2(0.0, v), vec2(-v, 0.0)].map(|d| center + d);
        p.add(egui::Shape::convex_polygon(points.to_vec(), if primary { theme::ACCENT } else { theme::TEXT_DIM }, (1.0, theme::BG)));
    };
    for &(i, m) in markers {
        if draft.is_none_or(|d| d.index != Some(i)) {
            diamond(m.time, false);
        }
    }
    if let Some(d) = draft {
        diamond(d.time, true);
    } else if let Some((_, m)) = markers.iter().find(|(i, _)| Some(*i) == selected) {
        diamond(m.time, true);
    }
    let head = x(time);
    p.line_segment([pos2(head, track.top()), pos2(head, track.bottom())], (1.5, theme::ACCENT_HOVER));
    p.line_segment([pos2(head - 3.0, track.top()), pos2(head + 3.0, track.top())], (2.0, theme::ACCENT_HOVER));
    if response.has_focus() {
        theme::focus_ring(ui, outer);
    }
    let tip = response
        .hover_pos()
        .and_then(|pos| hit(markers, track, clip.duration, pos))
        .and_then(|id| markers.iter().find(|(i, _)| id == *i))
        .map(|(_, m)| label(m));
    (response.on_hover_text(tip.unwrap_or_else(|| t("anim_track.scrub_hint").into())), track)
}

impl Track {
    pub(super) fn select(&mut self, index: usize) {
        self.selected = Some(index);
    }

    pub fn editing(&self) -> bool {
        self.draft.is_some()
    }

    fn begin(&mut self, doc: &SceneDocument, clip: &Clip, time: f32, index: Option<usize>, focus: bool) -> Result<(), String> {
        let mut draft = Draft::begin(doc, clip, time, index)?;
        draft.focus = focus;
        self.draft = Some(draft);
        self.return_time = time;
        self.selected = index;
        Ok(())
    }

    fn commit(&mut self, doc: &mut SceneDocument, clip: &Clip, delete: bool) -> Result<(), String> {
        if let Some(d) = &self.draft {
            self.selected = d.commit(doc, clip, delete)?;
            self.draft = None;
        }
        Ok(())
    }

    fn input(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, clip: &Clip, time: &mut f32, editable: bool) -> Result<(), String> {
        let markers: Vec<Entry<'_>> =
            markers::machine(doc).into_iter().flat_map(|m| m.events.iter().enumerate()).filter(|(_, m)| m.clip == clip.name).collect();
        let (response, rect) = lane(ui, &markers, self.selected, self.draft.as_ref(), clip, *time);
        if response.drag_started_by(egui::PointerButton::Primary)
            && editable
            && !self.editing()
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            && let Some(index) = hit(&markers, rect, clip.duration, origin)
        {
            self.begin(doc, clip, *time, Some(index), false)?;
        }
        if (response.clicked()
            || response.dragged_by(egui::PointerButton::Primary)
            || response.drag_stopped_by(egui::PointerButton::Primary))
            && let Some(pos) = response.interact_pointer_pos()
        {
            *time = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * clip.duration;
            if response.clicked() && !self.editing() {
                self.selected = hit(&markers, rect, clip.duration, pos);
                if let Some((_, m)) = markers.iter().find(|(i, _)| Some(*i) == self.selected) {
                    *time = m.time.clamp(0.0, clip.duration);
                }
            }
        }
        if response.has_focus() {
            ui.input_mut(|input| {
                for (key, sign) in [(Key::ArrowLeft, -1.0), (Key::ArrowRight, 1.0)] {
                    if input.consume_key(egui::Modifiers::NONE, key) {
                        *time = (*time + sign * 0.01).clamp(0.0, clip.duration);
                    }
                }
            });
        }
        if let Some(d) = &mut self.draft {
            d.time = *time;
        }
        Ok(())
    }

    fn fields(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, clip: &Clip, time: &mut f32) -> Result<(), String> {
        let Some(d) = &mut self.draft else { return Ok(()) };
        let valid = d.valid(clip);
        let save = ui
            .add_enabled_ui(valid, |ui| theme::icon_button_sized(ui, icon::CHECK_MARK, true, t("anim_track.apply"), 23.0))
            .inner
            .on_disabled_hover_text(t("anim_track.invalid"));
        let cancel = theme::icon_button_sized(ui, icon::CLOSE, false, t("anim_track.cancel"), 23.0);
        let name = ui
            .add(
                egui::TextEdit::singleline(&mut d.name)
                    .id_salt(("marker-name", d.index, doc.revision(), doc.primary(), &clip.name))
                    .desired_width(ui.available_width().max(40.0))
                    .hint_text(t("anim_track.name")),
            )
            .on_hover_text(t("anim_track.name"));
        if std::mem::take(&mut d.focus) {
            name.request_focus();
        }
        let enter = name.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if cancel.clicked() || ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            name.surrender_focus();
            self.draft = None;
            *time = self.return_time;
        } else if save.clicked() || enter {
            name.surrender_focus();
            self.commit(doc, clip, false)?;
        }
        Ok(())
    }

    fn tools(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, clip: &Clip, time: &mut f32) -> Result<(), String> {
        if self.editing() {
            return self.fields(ui, doc, clip, time);
        }
        if theme::icon_button_sized(ui, icon::PLUS, false, t("anim_track.new"), 23.0).clicked() {
            self.begin(doc, clip, *time, None, true)?;
            return Ok(());
        }
        let (edit, delete) = ui
            .add_enabled_ui(self.selected.is_some(), |ui| {
                let edit = theme::icon_button_sized(ui, icon::BROOM_NEW, false, t("anim_track.edit"), 23.0).clicked();
                let delete = theme::icon_button_sized(ui, icon::TRASH, false, t("anim_track.delete"), 23.0).clicked();
                (edit, delete)
            })
            .inner;
        if let Some(i) = self.selected
            && (edit || delete)
        {
            self.begin(doc, clip, *time, Some(i), true)?;
            if delete {
                self.commit(doc, clip, true)?;
            } else if let Some(d) = &self.draft {
                *time = d.time.clamp(0.0, clip.duration);
            }
            return Ok(());
        }
        let Some(machine) = markers::machine(doc) else { return Ok(()) };
        let mut entries: Vec<_> = machine.events.iter().enumerate().filter(|(_, m)| m.clip == clip.name).collect();
        entries.sort_by(|a, b| a.1.time.total_cmp(&b.1.time));
        let current = entries
            .iter()
            .find(|(i, _)| Some(*i) == self.selected)
            .map(|(_, m)| label(m))
            .unwrap_or_else(|| tf("anim_track.count", &[("n", &entries.len())]));
        if entries.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(t("anim_track.first")).color(theme::TEXT_DIM)).truncate())
                .on_hover_text(t("anim_track.new"));
        } else {
            egui::ComboBox::from_id_salt("marker-pick")
                .width(ui.available_width())
                .truncate()
                .selected_text(&current)
                .show_ui(ui, |ui| {
                    for (i, marker) in entries {
                        if ui.selectable_label(Some(i) == self.selected, format!("#{}  {}", i + 1, label(marker))).clicked() {
                            self.selected = Some(i);
                            *time = marker.time.clamp(0.0, clip.duration);
                        }
                    }
                })
                .response
                .on_hover_text(current);
        }
        Ok(())
    }

    /// The caller poses the model once after all edits in this frame, including keyboard ones.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        clip: &Clip,
        time: &mut f32,
        editable: bool,
        events: &mut Vec<SceneEvent>,
    ) {
        if !editable {
            self.draft = None;
        }
        if let Err(e) = self.input(ui, doc, clip, time, editable) {
            events.push(SceneEvent::Error(e));
        }
        if editable {
            let result = ui.horizontal(|ui| self.tools(ui, doc, clip, time)).inner;
            if let Err(e) = result {
                events.push(SceneEvent::Error(e));
            }
        }
    }
}

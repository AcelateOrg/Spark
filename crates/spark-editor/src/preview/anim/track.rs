//! Event identities always use the source component index, not a row number in
//! the sorted timeline. The Inspector list can disambiguate coincident events.
use eframe::egui::{self, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Sense, pos2, vec2};
use engine::anim_graph::AnimMarker;

use super::Clip;
use super::markers::{self, Draft};
use super::timeline::{Grid, Layout, Motion, Window};
use crate::i18n::{t, tf};
use crate::scene::document::SceneDocument;
use crate::theme;

#[derive(Default)]
pub(super) struct Track {
    pub selected: Option<usize>,
    pub draft: Option<Draft>,
    pub window: Window,
    pub motion: Option<Motion>,
    pub focus: Option<egui::Id>,
    drag_offset: f32,
    return_time: f32,
    return_selection: Option<usize>,
}

pub(super) type Entry<'a> = (usize, &'a AnimMarker);

pub(super) fn entries<'a>(doc: &'a SceneDocument, clip: &Clip) -> Vec<Entry<'a>> {
    let mut list: Vec<_> =
        markers::machine(doc).into_iter().flat_map(|m| m.events.iter().enumerate()).filter(|(_, m)| m.clip == clip.name).collect();
    list.sort_by(|a, b| a.1.time.total_cmp(&b.1.time));
    list
}

pub(super) fn label(marker: &AnimMarker) -> String {
    format!("{:.3} {} · {}", marker.time, t("anim_track.seconds"), marker.name)
}

struct Mark<'a> {
    index: Option<usize>,
    name: &'a str,
    time: f32,
    primary: bool,
    position: Pos2,
    hit: Rect,
    left_limit: f32,
}

impl Mark<'_> {
    fn paint(&self, ui: &egui::Ui, layout: Layout) {
        let p = ui.painter_at(layout.outer);
        let side = if self.primary { 6.5 } else { 5.0 };
        let points = [vec2(0.0, -side), vec2(side, 0.0), vec2(0.0, side), vec2(-side, 0.0)].map(|d| self.position + d);
        p.add(egui::Shape::convex_polygon(points.to_vec(), if self.primary { theme::ACCENT } else { theme::TEXT_DIM }, (1.0, theme::BG)));
        if self.hit.width() > 17.0 && !self.name.is_empty() {
            let ink = if self.primary { theme::ACCENT_HOVER } else { theme::TEXT };
            let text = p.layout_no_wrap(self.name.to_owned(), FontId::proportional(12.0), ink);
            let x = if self.hit.left() < self.position.x - 8.0 { self.position.x - 10.0 - text.size().x } else { self.position.x + 10.0 };
            p.with_clip_rect(self.hit).galley(pos2(x, self.position.y - text.size().y * 0.5), text, ink);
        }
    }
}

impl Track {
    pub fn select(&mut self, index: usize) {
        self.selected = Some(index);
    }

    pub fn editing(&self) -> bool {
        self.draft.is_some()
    }

    pub fn begin(&mut self, doc: &SceneDocument, clip: &Clip, time: f32, index: Option<usize>, focus: bool) -> Result<(), String> {
        let mut draft = Draft::begin(doc, clip, time, index)?;
        draft.focus = focus;
        self.draft = Some(draft);
        self.return_time = time;
        self.return_selection = self.selected;
        self.selected = index;
        Ok(())
    }

    pub fn cancel(&mut self, time: &mut f32) {
        self.draft = None;
        self.selected = self.return_selection;
        *time = self.return_time;
    }

    pub fn commit(&mut self, doc: &mut SceneDocument, clip: &Clip, delete: bool) -> Result<(), String> {
        if let Some(d) = &self.draft {
            self.selected = d.commit(doc, clip, delete)?;
            self.draft = None;
        }
        Ok(())
    }

    fn marks<'a>(&'a self, ui: &egui::Ui, layout: Layout, entries: &[Entry<'a>]) -> Vec<Mark<'a>> {
        let mut labels: Vec<_> = entries
            .iter()
            .filter(|(i, _)| self.draft.as_ref().is_none_or(|d| d.index != Some(*i)))
            .map(|&(i, m)| (Some(i), m.name.as_str(), m.time, self.draft.is_none() && self.selected == Some(i)))
            .chain(self.draft.iter().map(|d| (d.index, d.name.as_str(), d.time, true)))
            .filter(|(_, _, time, _)| layout.span.contains(*time))
            .collect();
        labels.sort_by(|a, b| a.2.total_cmp(&b.2));
        let rows = (layout.events.height() / 21.0).floor().clamp(1.0, 4.0) as usize;
        let mut ends = [layout.plot.left() - 10.0; 4];
        let mut left_limits = [layout.plot.left(); 4];
        let mut marks = Vec::with_capacity(labels.len());
        let h = layout.events.height() / rows as f32;
        let mut used = 0;
        for (index, name, time, primary) in labels {
            let x = layout.x(time);
            let row = (0..rows)
                .find(|&r| ends[r] <= x - 9.0)
                .unwrap_or_else(|| (0..rows).min_by(|&a, &b| ends[a].total_cmp(&ends[b])).unwrap_or(0));
            used = used.max(row + 1);
            let y = layout.events.top() + h * (row as f32 + 0.5);
            let width = ui.painter().layout_no_wrap(name.to_owned(), FontId::proportional(12.0), theme::TEXT).size().x;
            let left_limit = left_limits[row];
            left_limits[row] = x + 9.0;
            ends[row] = x + width + 11.0;
            let hit = Rect::from_min_max(pos2(x - 8.0, y - 10.0), pos2(ends[row], y + 10.0));
            marks.push(Mark { index, name, time, primary, position: pos2(x, y), hit, left_limit });
        }
        // Pack from the right edge so a final label can borrow space from
        // earlier labels, but never from a diamond's hit target.
        // Centre the stack of occupied lanes, not a row with room for
        // four more. Move hit targets and labels together.
        let shift = vec2(0.0, h * (rows - used) as f32 * 0.5);
        let mut next = [layout.outer.right() - 3.0; 4];
        for mark in marks.iter_mut().rev() {
            let row = (((mark.position.y - layout.events.top()) / h) as usize).min(rows - 1);
            if mark.hit.right() > next[row] {
                let left = mark.position.x - (mark.hit.right() - mark.position.x);
                mark.hit.max.x = mark.position.x + 8.0;
                if left >= mark.left_limit {
                    mark.hit.min.x = left;
                }
            }
            // Two adjacent captions facing each other need a visible word gap.
            next[row] = mark.hit.left() - if mark.hit.left() < mark.position.x - 8.0 { 8.0 } else { 1.0 };
            mark.position += shift;
            mark.hit = mark.hit.translate(shift);
        }
        marks
    }

    fn input(
        &mut self,
        ui: &mut egui::Ui,
        doc: &SceneDocument,
        clip: &Clip,
        time: &mut f32,
        grid: Grid,
        height: f32,
    ) -> Result<(), String> {
        let editable = markers::can_author(doc);
        let (outer, response) = ui.allocate_exact_size(vec2(ui.available_width().max(170.0), height), Sense::click_and_drag());
        self.focus = Some(response.id);
        response.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), f64::from(*time), t("preview.scrub")));
        let layout = Layout::new(outer, self.window.visible(clip.duration), self.motion.is_some());
        self.window.wheel(ui, &response, layout, clip.duration);
        let layout = Layout::new(outer, self.window.visible(clip.duration), self.motion.is_some());
        let events = entries(doc, clip);
        let marks = self.marks(ui, layout, &events);
        let hit = |pos: Pos2| {
            marks
                .iter()
                .filter(|m| m.hit.contains(pos))
                .min_by(|a, b| (a.position.x - pos.x).abs().total_cmp(&(b.position.x - pos.x).abs()).then(b.primary.cmp(&a.primary)))
        };
        layout.paint(ui, &clip.name, clip.duration, grid, self.window.range, self.motion.as_ref());
        layout.playhead(ui, *time);
        for marker in marks.iter().filter(|m| !m.primary).chain(marks.iter().filter(|m| m.primary)) {
            marker.paint(ui, layout);
        }
        if marks.is_empty() && events.is_empty() && self.draft.is_none() && editable && layout.plot.width() > 190.0 {
            ui.painter_at(layout.events).text(
                layout.events.left_center(),
                egui::Align2::LEFT_CENTER,
                t("anim_track.first"),
                FontId::proportional(12.0),
                theme::TEXT_FAINT,
            );
        }
        let tip = response.hover_pos().map(|p| {
            if let Some(m) = hit(p) {
                format!("{} · {:.3} {}", m.name, m.time, t("anim_track.seconds"))
            } else if layout.motion_hint(p)
                && let Some(motion) = &self.motion
            {
                tf("anim_track.root_hint", &[("name", &motion.node)])
            } else if layout.clip.contains(p) {
                t("anim_track.range_hint").into()
            } else {
                t("anim_track.scrub_hint").into()
            }
        });
        let response = if let Some(tip) = tip { response.on_hover_text(tip) } else { response };
        let active = ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx());
        let gesture = response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary);
        if active && gesture && !response.has_focus() {
            response.request_focus();
        }
        let focused = active && response.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        escape: self.window.range.is_some() || self.editing(),
                        ..Default::default()
                    },
                )
            });
            theme::focus_ring(ui, outer);
        }
        let dragged = response.dragged_by(PointerButton::Primary);
        let released = response.drag_stopped_by(PointerButton::Primary);
        let origin = ui.input(|i| i.pointer.press_origin());
        let begin_drag = response.drag_started_by(PointerButton::Primary);

        let origin_marker = origin.and_then(hit).and_then(|m| m.index);
        let selected = response.interact_pointer_pos().and_then(hit).map(|m| (m.index, m.time));
        drop(marks);
        let at = |x| grid.quantize(layout.at(x), clip.duration);
        if begin_drag && let Some(pos) = origin {
            if !self.editing() && (layout.clip.contains(pos) || ui.input(|i| i.modifiers.shift)) {
                self.window.anchor = Some(at(pos.x));
            } else if editable
                && !self.editing()
                && let Some(index) = origin_marker
            {
                self.begin(doc, clip, *time, Some(index), false)?;
                if let Some(draft) = &self.draft {
                    self.drag_offset = draft.time - layout.at(pos.x);
                }
            }
        }
        if (response.clicked() || dragged || released)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let value = if self.drag_offset != 0.0 { grid.quantize(layout.at(pos.x) + self.drag_offset, clip.duration) } else { at(pos.x) };
            if let Some(anchor) = self.window.anchor {
                self.window.select(anchor, value, clip.duration);
                *time = if released { anchor.min(value) } else { value };
            } else if response.clicked() && !self.editing() {
                if let Some((index, when)) = selected {
                    self.selected = index;
                    *time = when.clamp(0.0, clip.duration);
                    if response.double_clicked() && editable {
                        self.begin(doc, clip, *time, index, true)?;
                    }
                } else {
                    self.selected = None;
                    *time = value;
                    if response.double_clicked() && layout.clip.contains(pos) {
                        self.window.range = None;
                    }
                }
            } else {
                *time = value;
            }
        }
        if released || !ui.input(|i| i.pointer.primary_down()) {
            self.window.anchor = None;
            self.drag_offset = 0.0;
        }
        if focused {
            ui.input_mut(|input| {
                for (key, forward) in [(Key::ArrowLeft, false), (Key::ArrowRight, true)] {
                    if input.consume_key(Modifiers::NONE, key) {
                        *time = grid.step(*time, clip.duration, forward);
                    }
                }
                if input.consume_key(Modifiers::NONE, Key::Home) {
                    *time = 0.0;
                }
                if input.consume_key(Modifiers::NONE, Key::End) {
                    *time = clip.duration;
                }
                if !self.editing() && input.consume_key(Modifiers::NONE, Key::Escape) {
                    self.window.range = None;
                }
            });
        }
        Ok(())
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        doc: &SceneDocument,
        clip: &Clip,
        time: &mut f32,
        grid: Grid,
        height: f32,
    ) -> Result<(), String> {
        if !markers::can_author(doc) {
            self.draft = None;
        }
        self.input(ui, doc, clip, time, grid, height)
    }
}

#[cfg(test)]
mod tests {
    use super::super::timeline::Span;
    use super::*;

    #[test]
    fn small_ruler_preserves_motion_and_all_four_walk_captions() {
        let events = [(0.18, "footstep"), (0.36, "bag_rustle"), (0.58, "footstep"), (0.76, "bag_rustle")].map(|(time, name)| AnimMarker {
            time,
            name: name.into(),
            ..Default::default()
        });
        let entries = events.iter().enumerate().collect::<Vec<_>>();
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let outer = Rect::from_min_size(Pos2::ZERO, vec2(613.0, 82.0));
            let layout = Layout::new(outer, Span { start: 0.0, end: 0.8 }, true);
            assert!(layout.motion_hint(pos2(300.0, 70.0)));
            let track = Track::default();
            let marks = track.marks(ui, layout, &entries);
            assert_eq!(marks.len(), 4);
            for m in &marks {
                let w = ui.painter().layout_no_wrap(m.name.to_owned(), FontId::proportional(12.0), theme::TEXT).size().x;
                assert!(m.hit.width() >= w + 18.0 && layout.events.contains(m.position));
            }
            assert!(marks.windows(2).all(|pair| pair[0].hit.right() <= pair[1].hit.left()));
        });
        out.textures_delta.clear();
    }
}

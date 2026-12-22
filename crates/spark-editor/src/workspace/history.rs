//! The History panel: the undo stack of the open scene as a list. It owns no history of its own, a click only undoes
//! or redoes up to the chosen step.

use eframe::egui::{self, RichText, vec2};

use crate::i18n::{t, tf};
use crate::keys::Cmd;
use crate::scene::SceneEvent;
use crate::scene::document::{SceneDocument, Step};
use crate::theme::{self, icon};

const ROW: f32 = 27.;

#[derive(Default)]
pub(super) struct HistoryPanel {
    filter: String,
    /// Built once per change of the document.
    cache: Option<(std::path::PathBuf, u64, crate::i18n::Lang, Vec<Step>, usize)>,
    at: Option<usize>,
}

impl HistoryPanel {
    pub(super) fn ui(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let key = (doc.path(), doc.revision(), crate::i18n::lang());
        if self.cache.as_ref().is_none_or(|(path, revision, lang, ..)| (path.as_path(), *revision, *lang) != key) {
            let (steps, done) = doc.steps();
            self.cache = Some((doc.path().to_owned(), doc.revision(), crate::i18n::lang(), steps, done));
        }
        let Some((_, _, _, steps, done)) = &self.cache else { return };
        let (done, saved) = (*done, doc.saved_step());
        let mut target = None;
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.add_enabled_ui(doc.can_undo(), |ui| {
                if theme::icon_button_sized(ui, icon::UNDO, false, &Cmd::Undo.hint(), 24.).clicked() {
                    target = Some(done.saturating_sub(1));
                }
            });
            ui.add_enabled_ui(doc.can_redo(), |ui| {
                if theme::icon_button_sized(ui, icon::REDO, false, &Cmd::Redo.hint(), 24.).clicked() {
                    target = Some(done + 1);
                }
            });
            let width = (ui.available_width() - 28.).max(40.);
            theme::search_field(ui, &mut self.filter, t("history.search"), width);
            ui.add_enabled_ui(!steps.is_empty(), |ui| {
                let button = theme::icon_button_sized(ui, icon::TRASH, false, t("history.clear"), 24.);
                egui::Popup::menu(&button).width(250.).show(|ui| {
                    ui.set_max_width(250.);
                    ui.add(egui::Label::new(t("history.clear_confirm")).wrap());
                    ui.horizontal(|ui| {
                        if ui.button(t("inspect_ui.cancel")).clicked() {
                            ui.close();
                        }
                        if ui.button(RichText::new(t("history.clear")).color(theme::WARN)).clicked() {
                            clear = true;
                            ui.close();
                        }
                    });
                });
            });
        });
        ui.add_space(3.);
        // The state the scene was opened in is the first line: everything can be undone back to it.
        let needle = self.filter.trim().to_lowercase();
        let shown: Vec<usize> = (0..=steps.len())
            .filter(|i| needle.is_empty() || (*i > 0 && steps[*i - 1].caption().to_lowercase().contains(&needle)))
            .collect();
        let mut area = egui::ScrollArea::vertical().id_salt("scene-history").auto_shrink([false, false]);
        if self.at != Some(done) {
            self.at = Some(done);
            if let Some(row) = shown.iter().position(|i| *i == done) {
                area = area.vertical_scroll_offset((row as f32 * ROW - ui.available_height() * 0.5).max(0.));
            }
        }
        ui.spacing_mut().item_spacing.y = 0.;
        let mut reveal = None;
        area.show_rows(ui, ROW, shown.len(), |ui, range| {
            for &i in &shown[range] {
                let step = i.checked_sub(1).map(|n| &steps[n]);
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), egui::Sense::click());
                let paint = ui.painter_at(rect);
                let current = i == done;
                let undone = i > done;
                if current {
                    paint.rect_filled(rect, 1., theme::SELECT);
                    paint.rect_filled(egui::Rect::from_min_size(rect.min + vec2(0., 5.), vec2(2., ROW - 10.)), 1., theme::ACCENT);
                } else if response.hovered() {
                    paint.rect_filled(rect, 1., theme::RAISED);
                }
                let ink = if undone { theme::TEXT_FAINT } else { theme::TEXT };
                let (glyph, title) = step.map_or((icon::SCENE, t("history.opened").to_owned()), |s| (s.icon, s.title.clone()));
                theme::symbol(
                    &paint,
                    rect.left_center() + vec2(15., 0.),
                    glyph,
                    15.,
                    if undone { theme::TEXT_FAINT } else { theme::TEXT_DIM },
                );
                let mut right = rect.right() - 6.;
                if saved == Some(i) {
                    theme::symbol(&paint, egui::pos2(right - 8., rect.center().y), icon::SAVE, 13., theme::OK);
                    right -= 22.;
                }
                let font = egui::FontId::proportional(12.5);
                if let Some((old, new)) = step.and_then(|s| s.change.as_ref())
                    && rect.width() > 330.
                {
                    let text = format!("{old}  →  {new}");
                    let galley = paint.layout_no_wrap(text, egui::FontId::proportional(11.5), theme::TEXT_DIM);
                    let width = galley.size().x.min(rect.width() * 0.42);
                    let at = egui::pos2(right - width, rect.center().y - galley.size().y * 0.5);
                    let clip = egui::Rect::from_min_max(egui::pos2(right - width, rect.top()), egui::pos2(right, rect.bottom()));
                    paint.with_clip_rect(clip).galley(at, galley, theme::TEXT_DIM);
                    right -= width + 10.;
                }
                let clip = egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.bottom()));
                let paint = paint.with_clip_rect(clip);
                let end = paint.text(rect.left_center() + vec2(28., 0.), egui::Align2::LEFT_CENTER, title, font.clone(), ink).right();
                if let Some(step) = step.filter(|s| !s.target.is_empty()) {
                    let color = if undone { theme::TEXT_FAINT } else { theme::INFO };
                    paint.text(egui::pos2(end + 8., rect.center().y), egui::Align2::LEFT_CENTER, &step.target, font, color);
                }
                let caption = step.map_or_else(|| t("history.opened").to_owned(), Step::caption);
                response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, current, &caption));
                if response.clicked() {
                    target = Some(i);
                }
                if response.double_clicked()
                    && let Some(id) = step.and_then(|s| s.node.clone())
                {
                    reveal = Some(id);
                }
                response.on_hover_ui(|ui| {
                    ui.strong(&caption);
                    if let Some((old, new)) = step.and_then(|s| s.change.as_ref()) {
                        ui.label(format!("{}: {old}", t("history.before")));
                        ui.label(format!("{}: {new}", t("history.after")));
                    }
                    if saved == Some(i) {
                        ui.colored_label(theme::OK, t("history.saved"));
                    }
                    ui.weak(if current {
                        t("history.current").to_owned()
                    } else if undone {
                        tf("history.redo_to", &[("n", &(i - done))])
                    } else {
                        tf("history.undo_to", &[("n", &(done - i))])
                    });
                });
            }
        });
        if clear {
            doc.clear_history();
        } else if let Some(step) = target.filter(|step| *step != done)
            && let Err(e) = doc.go_to_step(step)
        {
            events.push(SceneEvent::Error(e));
        }
        if let Some(id) = reveal.filter(|id| doc.object(id).is_some()) {
            doc.select(id.clone());
            events.push(SceneEvent::Focus(id));
        }
    }
}

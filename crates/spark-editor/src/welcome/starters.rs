//! In-engine captures of the built-in projects, frame 10 at 384 × 216.
use super::*;

pub(super) fn preview(ui: &egui::Ui, rect: egui::Rect, template: Template) {
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 0., theme::INPUT_BG);
    let png: &[u8] = match template {
        Template::Scene => include_bytes!("../../assets/templates/scene.png"),
        Template::D3 => include_bytes!("../../assets/templates/3d.png"),
        Template::D2 => include_bytes!("../../assets/templates/2d.png"),
        Template::Platformer => include_bytes!("../../assets/templates/platformer.png"),
        Template::ThirdPerson => include_bytes!("../../assets/templates/thirdperson.png"),
        Template::Racing => include_bytes!("../../assets/templates/racing.png"),
        Template::Puzzle => include_bytes!("../../assets/templates/puzzle.png"),
        Template::TopDown => include_bytes!("../../assets/templates/topdown.png"),
        Template::Fps => include_bytes!("../../assets/templates/fps.png"),
        Template::Multiplayer => include_bytes!("../../assets/templates/multiplayer.png"),
        Template::App => include_bytes!("../../assets/templates/app.png"),

        Template::Empty => {
            for (i, line) in ["function start()", "end", "", "function update(dt)", "end"].iter().enumerate() {
                paint.text(
                    rect.center() + vec2(-72., (i as f32 - 2.) * 17.),
                    Align2::LEFT_CENTER,
                    *line,
                    FontId::monospace(12.),
                    if i % 3 == 0 { theme::INFO } else { theme::TEXT_DIM },
                );
            }
            return;
        }
    };
    if let Some(tex) = crate::brand::texture(ui.ctx(), template_info(template).2, png) {
        let height = rect.height().max(rect.width() * 9. / 16.);
        paint.image(
            tex.id(),
            egui::Rect::from_center_size(rect.center(), vec2(height * 16. / 9., height)),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::WHITE,
        );
    }
}

pub(super) fn gallery(ui: &mut egui::Ui, genre: Genre) -> Option<Template> {
    let mut choice = None;
    let gap = 12.;
    let cols = ((ui.available_width() + gap) / 242.).floor().clamp(1., 4.) as usize;
    let w = ((ui.available_width() + gap) / cols as f32 - gap).floor();
    let h = (w * 9. / 16.).min(232.);
    let items: Vec<_> = TEMPLATES.into_iter().filter(|&t| genre == Genre::All || template_info(t).0 == genre).collect();
    egui::ScrollArea::vertical().id_salt(("gallery", genre as u8)).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for group in items.chunks(cols) {
            ui.horizontal(|ui| {
                for &template in group {
                    let (_, glyph, title, hint) = template_info(template);
                    let (rect, hit) = ui.allocate_exact_size(vec2(w, h + 36.), Sense::click());
                    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), title));
                    let hot = hit.hovered() || hit.has_focus();
                    let paint = ui.painter_at(rect);
                    paint.rect_filled(rect, 0., if hot { theme::RAISED } else { theme::SURFACE });
                    preview(ui, egui::Rect::from_min_size(rect.min, vec2(w, h)), template);
                    let base = rect.left_bottom() + vec2(17., -18.);
                    theme::symbol(&paint, base, glyph, 16., if hot { theme::ACCENT } else { theme::TEXT_DIM });
                    paint.text(base + vec2(16., 0.), Align2::LEFT_CENTER, title, FontId::proportional(13.), theme::TEXT);
                    if hot {
                        theme::focus_ring(ui, rect);
                    }
                    if hit.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hint).clicked() {
                        choice = Some(template);
                    }
                }
            });
        }
    });
    choice
}

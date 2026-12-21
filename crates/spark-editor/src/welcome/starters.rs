//! In-engine captures of the built-in projects, frame 10 at the project aspect ratio.
use super::*;

pub(super) fn preview(ui: &egui::Ui, rect: egui::Rect, template: Template) {
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 0., theme::INPUT_BG);
    let png: &[u8] = match template {
        Template::D3 => include_bytes!("../../assets/templates/scene.png"),
        Template::D2 => include_bytes!("../../assets/templates/2d.png"),
        Template::App => include_bytes!("../../assets/templates/app.png"),

        Template::Empty => {
            if rect.width() < 160. {
                theme::symbol(&paint, rect.center(), icon::CODE, rect.height().min(28.), theme::INFO);
                return;
            }
            for (i, line) in
                ["function start()", "end", "", "function update(dt)", "end", "", "function render()", "end"].iter().enumerate()
            {
                let step = (rect.height() / 9.).clamp(11., 19.);
                let font = FontId::monospace((step * 0.8).min(14.));
                let at = rect.center() + vec2(-step * 3.9, (i as f32 - 3.5) * step);
                paint.text(at - vec2(13., 0.), Align2::RIGHT_CENTER, (i + 1).to_string(), font.clone(), theme::TEXT_FAINT);
                let keyword = line.split_whitespace().next().unwrap_or("");
                let head = paint.text(at, Align2::LEFT_CENTER, keyword, font.clone(), theme::token_color(crate::syntax::Token::Keyword));
                if let Some(tail) = line.strip_prefix("function ") {
                    paint.text(
                        head.right_center() + vec2(step * 0.42, 0.),
                        Align2::LEFT_CENTER,
                        tail,
                        font,
                        theme::token_color(crate::syntax::Token::Function),
                    );
                }
            }
            return;
        }
    };
    if let Some(tex) = crate::brand::texture(ui.ctx(), template_info(template).1, png) {
        let height = match template {
            Template::D3 => rect.height().max(rect.width() * 9. / 16.),
            Template::App => (rect.height() * 1.14).min(rect.width() * 0.658),
            _ => rect.height(),
        };
        if matches!(template, Template::App | Template::D2) {
            paint.rect_filled(rect, 0., Color32::from_rgb(21, 23, 31));
        }
        paint.image(
            tex.id(),
            egui::Rect::from_center_size(rect.center(), vec2(height * 16. / 9., height)),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::WHITE,
        );
    }
}

pub(super) fn gallery(ui: &mut egui::Ui) -> Option<Template> {
    let mut choice = None;
    let cols = if ui.available_width() > 660. { 2 } else { 1 };
    let gap = 16.;
    let width = ui.available_width();
    let w = ((width + gap) / cols as f32 - gap).floor();
    let h = ((ui.available_height() - gap) * 0.5 - 72.).clamp(115., (w * 0.56).max(115.));
    egui::ScrollArea::vertical().id_salt("templates").show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for pair in TEMPLATES.chunks(cols) {
            ui.horizontal(|ui| {
                for &template in pair {
                    let (glyph, title, hint) = template_info(template);
                    let (rect, hit) = ui.allocate_exact_size(vec2(w, h + 70.), Sense::click());
                    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), title));
                    let hot = hit.hovered() || hit.has_focus();
                    let p = ui.painter_at(rect);
                    p.rect_filled(rect, 2., if hot { theme::RAISED } else { theme::SURFACE });
                    let art = egui::Rect::from_min_size(rect.min, vec2(w, h));
                    preview(ui, art, template);
                    let at = art.left_bottom() + vec2(18., 19.);
                    theme::symbol(&p, at, glyph, 18., if hot { theme::ACCENT } else { theme::TEXT });
                    p.text(at + vec2(17., 0.), Align2::LEFT_CENTER, title, FontId::proportional(15.), theme::TEXT);
                    theme::symbol(
                        &p,
                        art.right_bottom() + vec2(-20., 19.),
                        icon::ARROW_RIGHT,
                        16.,
                        if hot { theme::ACCENT } else { theme::TEXT_DIM },
                    );
                    let mut job =
                        egui::text::LayoutJob::simple(hint.to_owned(), FontId::proportional(12.), theme::TEXT_DIM, (w - 46.).max(1.));
                    job.wrap.max_rows = 2;
                    p.galley(at + vec2(17., 13.), p.layout_job(job), theme::TEXT_DIM);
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

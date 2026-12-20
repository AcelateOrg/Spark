//! Direct project creation for the two visual starter templates.
use super::{Color32, FontId, Sense, Stroke, Template, egui, icon, t, theme, vec2};

pub(super) fn choose(ui: &mut egui::Ui) -> Option<Template> {
    let mut choice = None;
    let width = ((ui.available_width() - 10.) * 0.5).floor();
    if width < 132. {
        return None;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.;
        for (template, title, tint, scene) in
            [(Template::Scene, t("hub.scene"), theme::ACCENT_HOVER, true), (Template::D2, t("hub.d2"), theme::INFO, false)]
        {
            let height = (width * 0.68).clamp(110., 205.);
            let (rect, hit) = ui.allocate_exact_size(vec2(width, height + 58.), Sense::click());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), title));
            let paint = ui.painter_at(rect);
            let hot = hit.hovered() || hit.has_focus();
            paint.rect_filled(rect, 8., if hot { theme::RAISED } else { theme::SURFACE });
            let mut art = rect.shrink(1.);
            art.max.y = rect.top() + height;
            let p = ui.painter_at(art);
            p.rect_filled(
                art,
                egui::CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 },
                if scene { Color32::from_rgb(39, 34, 40) } else { Color32::from_rgb(24, 36, 59) },
            );
            let center = art.center();
            let scale = height / 156.;
            let point = |x, y| center + vec2(x, y) * scale;
            if scene {
                let grid = Stroke::new(1., Color32::from_white_alpha(17));
                for k in -10..=10 {
                    for side in [-1., 1.] {
                        let y = k as f32 * 17. + 20.;
                        p.line_segment([point(-190., y - side * 95.), point(190., y + side * 95.)], grid);
                    }
                }
                let cube = |x: f32, y: f32, r: f32| {
                    let top = point(x, y - r);
                    let left = point(x - r, y - 0.5 * r);
                    let right = point(x + r, y - 0.5 * r);
                    let mid = point(x, y);
                    let down = vec2(0., r * scale);
                    for (polygon, color) in [
                        (vec![left, top, right, mid], Color32::from_rgb(255, 195, 120)),
                        (vec![left, mid, mid + down, left + down], Color32::from_rgb(236, 113, 48)),
                        (vec![mid, right, right + down, mid + down], Color32::from_rgb(163, 66, 34)),
                    ] {
                        p.add(egui::Shape::convex_polygon(polygon, color, Stroke::NONE));
                    }
                };
                cube(46., -15., 14.);
                cube(-14., -3., 38.);
                cube(34., 31., 16.);
            } else {
                let tile = |x, y, w, h, color| {
                    p.rect_filled(egui::Rect::from_min_max(point(x, y), point(x + w, y + h)), 1., color);
                };
                for k in 0..28 {
                    let x = (k * 47 % 214) as f32 - 107.;
                    let y = (k * 73 % 119) as f32 - 69.;
                    tile(x, y, 1.8, 1.8, Color32::from_white_alpha(140));
                }
                for (x, y, n) in [(-104., 21., 5), (-8., 4., 3), (62., -15., 4)] {
                    for k in 0..n {
                        let left = x + k as f32 * 15.;
                        tile(left, y, 14., 14., Color32::from_rgb(51, 92, 155));
                        tile(left, y, 14., 4., Color32::from_rgb(116, 213, 225));
                    }
                }
                for (x, y) in [(-25., -23.), (11., -41.), (53., -49.)] {
                    tile(x, y, 10., 13., Color32::from_rgb(241, 147, 49));
                    tile(x + 2., y - 2., 6., 13., Color32::from_rgb(255, 221, 107));
                }
                let white = Color32::from_rgb(220, 238, 255);
                tile(-67., -7., 22., 22., white);
                tile(-64., -11., 16., 6., white);
                tile(-53., -1., 4., 6., theme::BG);
                for x in [-67., -53.] {
                    tile(x, 15., 8., 5., theme::ACCENT_HOVER);
                }
            }
            let mut text = egui::text::LayoutJob::simple(title.to_owned(), FontId::proportional(14.), theme::TEXT, width - 38.);
            text.wrap.max_rows = 2;
            let label = paint.layout_job(text);
            paint.galley(rect.left_bottom() + vec2(12., -29. - label.size().y * 0.5), label, theme::TEXT);
            theme::symbol(&paint, rect.right_bottom() + vec2(-16., -29.), icon::PLUS, 17., tint);
            if hot {
                paint.rect_stroke(rect, 8., (1.5, tint), egui::StrokeKind::Inside);
            }
            if hit.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t("welcome.new_project")).clicked() {
                choice = Some(template);
            }
        }
    });
    choice
}

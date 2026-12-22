//! Curves and gradients are edited as pictures, not as lists of numbers.
use super::{Cx, Meta, Value, t, theme};
use eframe::egui::{self, Color32, Mesh, Rect, Sense, Shape, Stroke, pos2, vec2};
use engine::{Color, ColorStop, Curve, Ease, gradient};
use spark_reflect::ReflectField;

pub(super) fn is_curve(path: &str) -> bool {
    path == "particles.size_curve"
}

pub(super) fn is_gradient(path: &str) -> bool {
    path == "particles.colors"
}

/// Shapes a curve can start from.
const SHAPES: [(&str, &[[f32; 2]]); 5] = [
    ("curve.grow", &[[0., 0.], [1., 1.]]),
    ("curve.shrink", &[[0., 1.], [1., 0.]]),
    ("curve.pop", &[[0., 0.], [0.15, 1.], [1., 0.]]),
    ("curve.swell", &[[0., 0.], [0.5, 1.], [1., 0.]]),
    ("curve.none", &[]),
];

fn header(ui: &mut egui::Ui, title: &str, hint: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(title).on_hover_text(hint);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
    });
}

pub(super) fn curve(ui: &mut egui::Ui, cx: &mut Cx, path: &str, title: &str, value: &Value, meta: &Meta) {
    let curve = Curve::from_val(value).unwrap_or_default();
    let editable = !meta.read_only && !cx.multiple;
    let mut points: Vec<[f32; 2]> = curve.keys().iter().map(|k| [k.time, k.value]).collect();
    let (mut changed, mut dragged) = (false, false);
    header(ui, title, t("curve.hint"), |ui| {
        ui.add_enabled_ui(editable, |ui| {
            ui.menu_button(t("curve.shapes"), |ui| {
                for (name, shape) in SHAPES {
                    if ui.button(t(name)).clicked() {
                        points = shape.to_vec();
                        changed = true;
                        ui.close();
                    }
                }
            });
        });
    });
    if cx.multiple {
        ui.weak(t("studio.one"));
        return;
    }
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 110.), if editable { Sense::click() } else { Sense::hover() });
    let id = response.id;
    let top = points.iter().fold(1f32, |top, p| top.max(p[1])) * 1.15;
    // The scale stays while a point is dragged.
    let top = if ui.input(|i| i.pointer.any_down()) { ui.data(|d| d.get_temp(id)).unwrap_or(top) } else { top };
    ui.data_mut(|d| d.insert_temp(id, top));
    let area = rect.shrink2(vec2(8., 8.));
    let to = |p: [f32; 2]| pos2(area.left() + p[0] * area.width(), area.bottom() - p[1] / top * area.height());
    let from = |p: egui::Pos2| {
        [((p.x - area.left()) / area.width()).clamp(0., 1.), ((area.bottom() - p.y) / area.height() * top).clamp(0., 1000.)]
    };
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, theme::RADIUS, theme::INPUT_BG);
    for i in 0..=4 {
        paint.vline(area.left() + area.width() * i as f32 / 4., area.y_range(), (1., theme::BORDER));
    }
    paint.hline(area.x_range(), to([0., 1.]).y, (1., theme::CHECKBOX_BORDER));
    let shown = Curve::from_points(&points, Ease::Smooth);
    let value = |x: f32| if points.is_empty() { 1. } else { shown.at(x) };
    let line = (0..=96).map(|i| i as f32 / 96.).map(|x| to([x, value(x)])).collect();
    paint.add(Shape::line(line, (1.75, if points.is_empty() { theme::TEXT_FAINT } else { theme::ACCENT })));
    let mut gone = None;
    let mut on_point = false;
    for i in 0..points.len() {
        let dot = ui.interact(
            Rect::from_center_size(to(points[i]), vec2(14., 14.)),
            id.with(i),
            if editable { Sense::click_and_drag() } else { Sense::hover() },
        );
        on_point |= dot.contains_pointer();
        if let Some(p) = dot.interact_pointer_pos().filter(|_| dot.dragged()) {
            // A point stays between its neighbours, so its number never changes on the way.
            let [x, y] = from(p);
            let low = i.checked_sub(1).map_or(0., |n| points[n][0] + 0.001);
            let high = points.get(i + 1).map_or(1., |n| n[0] - 0.001);
            points[i] = [x.clamp(low, high.max(low)), y];
            (changed, dragged) = (true, true);
        }
        if dot.secondary_clicked() || dot.double_clicked() {
            gone = Some(i);
        }
        cx.end |= dot.drag_stopped();
        paint.circle(to(points[i]), 4.5, if dot.hovered() || dot.dragged() { theme::ACCENT_HOVER } else { theme::ACCENT }, (1., theme::BG));
        dot.on_hover_text(format!("{:.2}  ·  × {:.2}", points[i][0], points[i][1]));
    }
    if let Some(i) = gone {
        points.remove(i);
        changed = true;
    } else if response.double_clicked()
        && !on_point
        && let Some(p) = response.interact_pointer_pos()
    {
        let point = from(p);
        let at = points.partition_point(|q| q[0] <= point[0]);
        points.insert(at, point);
        changed = true;
    }
    if changed {
        cx.push(path, points.to_val(), dragged);
    }
}

fn ink(c: Color) -> Color32 {
    let [r, g, b, a] = super::color_to_u8([c.r, c.g, c.b, c.a]);
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub(super) fn colors(ui: &mut egui::Ui, cx: &mut Cx, path: &str, title: &str, value: &Value, meta: &Meta) {
    let mut stops = Vec::<ColorStop>::from_val(value).unwrap_or_default();
    let editable = !meta.read_only && !cx.multiple;
    let (mut changed, mut dragged) = (false, false);
    header(ui, title, t("curve.color_hint"), |ui| {
        ui.add_enabled_ui(editable, |ui| {
            if stops.is_empty() {
                if ui.button(t("curve.color_add")).clicked() {
                    let clear = Color { a: 0., ..Color::WHITE };
                    stops = vec![ColorStop::default(), ColorStop { at: 1., color: clear }];
                    changed = true;
                }
            } else if ui.button(t("curve.none")).clicked() {
                stops.clear();
                changed = true;
            }
        });
    });
    if cx.multiple {
        ui.weak(t("studio.one"));
        return;
    }
    if stops.is_empty() {
        if changed {
            cx.push(path, stops.to_val(), false);
        }
        return;
    }
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.), if editable { Sense::click() } else { Sense::hover() });
    let bar = Rect::from_min_max(rect.min + vec2(8., 2.), rect.max - vec2(8., 16.));
    let paint = ui.painter_at(rect);
    // Squares behind it show how much can be seen through.
    let cells = (bar.width() / 6.).ceil() as usize;
    for i in 0..cells {
        for row in 0..4 {
            let cell = Rect::from_min_size(bar.min + vec2(i as f32 * 6., row as f32 * 6.), vec2(6., 6.)).intersect(bar);
            paint.rect_filled(cell, 0., if (i + row) % 2 == 0 { Color32::from_gray(90) } else { Color32::from_gray(60) });
        }
    }
    let mut mesh = Mesh::default();
    for i in 0..=64u32 {
        let k = i as f32 / 64.;
        let color = ink(gradient(&stops, k).unwrap_or(Color::WHITE));
        let x = bar.left() + bar.width() * k;
        mesh.colored_vertex(pos2(x, bar.top()), color);
        mesh.colored_vertex(pos2(x, bar.bottom()), color);
        if i > 0 {
            let n = i * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    paint.add(Shape::mesh(mesh));
    let id = response.id;
    let mut chosen: usize = ui.data(|d| d.get_temp(id)).unwrap_or(0).min(stops.len() - 1);
    let place = |x: f32| ((x - bar.left()) / bar.width()).clamp(0., 1.);
    let mut gone = None;
    let mut on_stop = false;
    for i in 0..stops.len() {
        let x = bar.left() + bar.width() * stops[i].at;
        let mark = Rect::from_center_size(pos2(x, bar.bottom() + 8.), vec2(13., 14.));
        let handle = ui.interact(mark, id.with(i), if editable { Sense::click_and_drag() } else { Sense::click() });
        on_stop |= handle.contains_pointer();
        if handle.clicked() || handle.drag_started() {
            chosen = i;
        }
        if let Some(p) = handle.interact_pointer_pos().filter(|_| handle.dragged()) {
            let low = i.checked_sub(1).map_or(0., |n| stops[n].at);
            let high = stops.get(i + 1).map_or(1., |n| n.at);
            stops[i].at = place(p.x).clamp(low, high);
            (changed, dragged) = (true, true);
        }
        if handle.secondary_clicked() && editable {
            gone = Some(i);
        }
        cx.end |= handle.drag_stopped();
        let edge = Stroke::new(if chosen == i { 2. } else { 1. }, if chosen == i { theme::ACCENT } else { theme::TEXT_DIM });
        let c = ink(stops[i].color);
        paint.rect(mark.shrink(2.), 2., Color32::from_rgb(c.r(), c.g(), c.b()), edge, egui::StrokeKind::Inside);
        paint.vline(x, bar.y_range(), (1., edge.color));
    }
    if let Some(i) = gone.filter(|_| stops.len() > 1) {
        stops.remove(i);
        chosen = chosen.min(stops.len() - 1);
        changed = true;
    } else if response.double_clicked()
        && !on_stop
        && let Some(p) = response.interact_pointer_pos()
    {
        let at = place(p.x);
        let color = gradient(&stops, at).unwrap_or(Color::WHITE);
        chosen = stops.partition_point(|s| s.at <= at);
        stops.insert(chosen, ColorStop { at, color });
        changed = true;
    }
    ui.data_mut(|d| d.insert_temp(id, chosen));
    ui.add_enabled_ui(editable, |ui| {
        ui.horizontal(|ui| {
            let stop = &mut stops[chosen];
            let mut srgba = super::color_to_u8([stop.color.r, stop.color.g, stop.color.b, stop.color.a]);
            let picker = ui.color_edit_button_srgba_unmultiplied(&mut srgba);
            if picker.changed() {
                let [r, g, b, a] = super::color_from_u8(srgba);
                stop.color = Color { r, g, b, a };
                (changed, dragged) = (true, true);
            }
            let field = ui.add(egui::DragValue::new(&mut stop.at).range(0. ..=1.).speed(0.005).max_decimals(3).update_while_editing(false));
            changed |= field.changed();
            dragged |= field.dragged();
            cx.end |= field.drag_stopped();
        });
    });
    if changed {
        stops.sort_by(|a, b| a.at.total_cmp(&b.at));
        cx.push(path, stops.to_val(), dragged);
    }
}

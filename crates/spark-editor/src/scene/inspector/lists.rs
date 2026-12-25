//! A list replacement is one SetProperty. Row edits never address an index in a different selection.
use super::{Cx, FieldType, Meta, Value, default_value, has_fields, nested_fields, set_inside, simple_widget, struct_fields, t, theme};
use eframe::egui;
use spark_reflect::Reflect;

pub(super) fn title(path: &str) -> Option<&'static str> {
    Some(t(match path {
        "spline.points" => "studio.points",
        "vehicle.wheels" => "studio.wheels",
        "vehicle.thrusters" => "property.thrusters",
        "vehicle.wings" => "property.wings",
        "cloth.pins" | "soft_body.pins" => "studio.pins",
        "animator.states" => "studio.states",
        "animator.transitions" => "studio.transitions",
        "animator.events" => "studio.events",
        "animator.triggers" => "studio.triggers",
        "animator.springs" => "property.springs",
        "animator.constraints" => "property.constraints",
        "particles.forces" => "property.forces",
        "particles.children" => "property.children",
        "solid.paints" => "property.paints",
        _ => return None,
    }))
}

enum Change {
    Add,
    Remove(usize),
    Move(usize, usize),
}

pub(super) fn draw(ui: &mut egui::Ui, cx: &mut Cx, path: &str, title: &str, inner: &FieldType, items: &[Value], meta: &Meta) {
    let editable =
        !meta.read_only && !cx.multiple && (!path.starts_with("animator.") || matches!(path, "animator.springs" | "animator.constraints"));
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("{title}  ·  {}", items.len()));
        if editable && ui.button(format!("{}  {}", theme::icon::PLUS, t("inspector.add"))).clicked() {
            action = Some(Change::Add);
        }
    });
    if cx.multiple {
        ui.weak(t("studio.one"));
        return;
    }
    let mut changed = None;
    let mut continuous = true;
    for (index, item) in items.iter().enumerate() {
        let prefix = format!("{path}.{index}");
        let start = cx.edits.len();
        let name = match ["name", "clip", "bone", "emitter"].iter().find_map(|k| item.field(k)) {
            Some(Value::Str(s)) if !s.is_empty() => s.clone(),
            _ => format!("{title}  {}", index + 1),
        };
        ui.push_id(&prefix, |ui| {
            if let FieldType::Struct(info) = inner {
                egui::CollapsingHeader::new(name).default_open(editable && items.len() <= 3).show_unindented(ui, |ui| {
                    struct_fields(ui, cx, info(), &prefix, item, !editable);
                });
            } else {
                let mut m = *meta;
                m.read_only = !editable;
                simple_widget(ui, cx, inner, &m, &prefix, item);
                if has_fields(inner, item) {
                    ui.indent("fields", |ui| nested_fields(ui, cx, inner, &m, &prefix, item));
                }
            }
            if editable {
                ui.horizontal(|ui| {
                    ui.weak(format!("#{}", index + 1));
                    if index > 0 && theme::icon_button(ui, theme::icon::ARROW_LEFT, false, t("studio.previous")).clicked() {
                        action = Some(Change::Move(index, index - 1));
                    }
                    if index + 1 < items.len() && theme::icon_button(ui, theme::icon::ARROW_RIGHT, false, t("studio.next")).clicked() {
                        action = Some(Change::Move(index, index + 1));
                    }
                    if (path != "spline.points" || items.len() > 2)
                        && theme::icon_button(ui, theme::icon::TRASH, false, t("studio.remove")).clicked()
                    {
                        action = Some(Change::Remove(index));
                    }
                });
            }
        });
        if cx.menu.as_ref().is_some_and(|menu| menu.inside(&prefix)) {
            let _ = super::property::Menu::show(cx, None);
        }
        for edit in cx.edits.drain(start..) {
            if !editable {
                continue;
            }
            let values = changed.get_or_insert_with(|| items.to_vec());
            if edit.path == prefix {
                values[index] = edit.value;
            } else if let Some(inside) = edit.path.strip_prefix(&prefix).and_then(|p| p.strip_prefix('.')) {
                set_inside(&mut values[index], inside, edit.value);
            }
            continuous &= edit.continuous;
        }
    }
    if let Some(action) = action {
        continuous = false;
        cx.text.retain(|key, _| !key.starts_with(path));
        let values = changed.get_or_insert_with(|| items.to_vec());
        match action {
            Change::Add => values.push(match path {
                "vehicle.wheels" => engine::Wheel::default().to_value(),
                "vehicle.thrusters" => engine::Thruster::default().to_value(),
                "vehicle.wings" => engine::Wing::default().to_value(),
                "spline.points" => match values.last() {
                    Some(Value::Vec3([x, y, z])) => Value::Vec3([x + 1., *y, *z]),
                    _ => Value::Vec3([0.; 3]),
                },
                _ => default_value(inner, meta),
            }),
            Change::Remove(i) => {
                values.remove(i);
            }
            Change::Move(i, j) => values.swap(i, j),
        }
    }
    if let Some(values) = changed {
        cx.push(path, Value::List(values), continuous);
    }
}

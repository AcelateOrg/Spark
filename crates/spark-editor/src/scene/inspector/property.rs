//! Right-click actions share the same edit/undo path as the control itself.
//! Keep raw typed values in this editor only. The system clipboard receives
//! text for other apps, but untrusted text is never parsed as a scene value.
use super::{
    Cx, FieldInfo, FieldOwner, FieldType, Meta, NodeId, SceneDocument, Unit, Value, egui, identity, is_unit_enum, prefab_root,
    prefab_value, t, value_text,
};

#[derive(Clone)]
struct Copied {
    value: Value,
    unit: Option<Unit>,
    path: String,
    enumeration: Option<&'static str>,
}

fn base(ty: FieldType) -> FieldType {
    if let FieldType::Option(inner) = ty { *inner } else { ty }
}

fn leaf(ty: FieldType) -> bool {
    match base(ty) {
        FieldType::Bool
        | FieldType::Int
        | FieldType::Float
        | FieldType::Str
        | FieldType::Vec2
        | FieldType::Vec3
        | FieldType::Vec4
        | FieldType::Color => true,
        FieldType::Enum(info) => is_unit_enum(info()),
        _ => false,
    }
}

impl Copied {
    fn new(path: String, ty: FieldType, value: Value, unit: Option<Unit>) -> Self {
        let enumeration = match base(ty) {
            FieldType::Enum(info) => Some(info().name),
            _ => None,
        };
        Self { path, unit, value, enumeration }
    }

    fn accepts(&self, ty: FieldType, meta: &Meta) -> bool {
        if meta.read_only || self.unit != meta.unit {
            return false;
        }
        let valid = |n: f64| n.is_finite() && meta.range.is_none_or(|(min, max)| n >= min && n <= max);
        let all_valid = |ns: &[f32]| ns.iter().all(|n| valid((*n).into()));
        match (base(ty), &self.value) {
            (FieldType::Bool, Value::Bool(_)) | (FieldType::Str, Value::Str(_)) => true,
            (FieldType::Float, Value::Float(x)) => valid(*x),
            (FieldType::Int, Value::Int(x)) => valid(*x as f64),
            (FieldType::Vec2, Value::Vec2(x)) => all_valid(x),
            (FieldType::Vec3, Value::Vec3(x)) => all_valid(x),
            (FieldType::Vec4, Value::Vec4(x)) | (FieldType::Color, Value::Color(x)) => all_valid(x),
            (FieldType::Enum(info), Value::Enum { variant, fields }) => {
                self.enumeration == Some(info().name) && fields.is_empty() && is_unit_enum(info()) && info().variant(variant).is_some()
            }
            _ => false,
        }
    }
}

pub(super) struct Menu {
    target: egui::Response,
    opening: bool,
    path: String,
    meta: Meta,
    ty: FieldType,
    value: Value,
    default: Value,
    mixed: bool,
    help: &'static str,
}

impl Menu {
    pub(super) fn inside(&self, prefix: &str) -> bool {
        self.path.strip_prefix(prefix).is_some_and(|s| s.starts_with('.'))
    }

    pub(super) fn offer(ui: &egui::Ui, cx: &mut Cx, row: egui::Response, field: &FieldInfo, meta: &Meta, path: &str, value: &Value) {
        if !ui.is_enabled() || !leaf(field.ty) {
            return;
        }
        let opening = ui.input(|i| i.pointer.secondary_clicked()) && ui.rect_contains_pointer(row.rect);
        if !opening && !egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        // Do not steal a primary press from DragValue/TextEdit, or an axis
        // badge's own secondary press. Vectors pass their caption only.
        let id = ui.make_persistent_id(("property-actions", path));
        let target = ui.interact(row.rect, id, egui::Sense::hover());
        if !opening && !target.context_menu_opened() {
            return;
        }
        let mixed = cx.mixed.contains(path) || (0..4).any(|axis| cx.mixed.contains(&format!("{path}#{axis}")));
        let display = match cx.owner {
            FieldOwner::Mesh => format!("mesh.{path}"),
            FieldOwner::Environment => format!("environment.{path}"),
            FieldOwner::Component => path.to_owned(),
        };
        cx.menu = Some(Self {
            target,
            opening,
            path: display,
            meta: *meta,
            ty: field.ty,
            value: value.clone(),
            default: identity(path).unwrap_or_else(|| (field.default)()),
            mixed,
            help: field.doc,
        });
    }

    /// The potentially expensive prefab comparison belongs to an open menu
    /// only. A whole-component replacement is never reverted as a leaf.
    pub(super) fn show(cx: &mut Cx, target: Option<(&mut SceneDocument, &[NodeId])>) -> Result<(), String> {
        let Some(menu) = cx.menu.take() else { return Ok(()) };
        let mut popup = egui::Popup::context_menu(&menu.target);
        if menu.opening {
            popup = popup.open_memory(Some(true.into()));
        }
        let mut result = Ok(());
        popup.show(|ui| {
            let buffer = egui::Id::new("spark-inspector-property-value");
            let path = &menu.path;
            let stored = ui.data(|d| d.get_temp::<Copied>(buffer));
            ui.add(egui::Label::new(egui::RichText::new(path).small()).truncate()).on_hover_text(path);
            let copyable = !menu.mixed && menu.value != Value::None;
            if ui.add_enabled(copyable, egui::Button::new(t("inspect_ui.copy_value"))).clicked() {
                ui.ctx().copy_text(value_text(&menu.value));
                ui.data_mut(|d| d.insert_temp(buffer, Copied::new(path.clone(), menu.ty, menu.value.clone(), menu.meta.unit)));
                ui.close();
            }
            if ui.button(t("inspect_ui.copy_property")).clicked() {
                ui.ctx().copy_text(path.clone());
                ui.close();
            }
            let mut next = None;
            let compatible = stored.as_ref().is_some_and(|v| v.accepts(menu.ty, &menu.meta));
            let paste = ui.add_enabled(compatible, egui::Button::new(t("inspect_ui.paste_value")));
            if let Some(source) = stored {
                let hint = format!("{} · {}", source.path, value_text(&source.value));
                if paste.on_hover_text(&hint).on_disabled_hover_text(hint).clicked() && compatible {
                    next = Some(source.value);
                    ui.close();
                }
            }
            let reset = !menu.meta.read_only && (menu.mixed || menu.default != menu.value);
            if ui.add_enabled(reset, egui::Button::new(t("inspect_ui.reset_value"))).on_hover_text(value_text(&menu.default)).clicked() {
                next = Some(menu.default.clone());
                ui.close();
            }
            if !menu.meta.read_only
                && let Some((doc, [id])) = target
                && let Some(root) = prefab_root(doc, id)
                && let Ok(diff) = doc.prefab_diff(&root)
                && let Some(change) = diff.rows.iter().find(|row| row.node == *id && row.property() == Some(path.as_str())).cloned()
                && ui.button(t("inspect_ui.revert_value")).on_hover_text(prefab_value(&change.inherited)).clicked()
            {
                result = doc.revert_override(&root, &change);
                ui.close();
            }
            if let Some(value) = next
                && (menu.mixed || value != menu.value)
            {
                let key = match cx.owner {
                    FieldOwner::Component => path.as_str(),
                    _ => path.split_once('.').map_or(path.as_str(), |(_, key)| key),
                };
                cx.push(key, value, false);
            }
            ui.collapsing(t("inspect_ui.field_help"), |ui| {
                ui.set_max_width(260.);
                if !menu.help.is_empty() {
                    ui.label(menu.help);
                }
                let unit = menu.meta.unit.map_or_else(String::new, |u| format!(" {}", u.symbol()));
                ui.label(format!("{}: {}{unit}", t("inspect_ui.default_value"), value_text(&menu.default)));
            });
        });
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_checks_units_bounds_mixed_shapes_and_readonly() {
        let copied = Copied::new("body.mass".into(), FieldType::Float, Value::Float(2.), Some(Unit::Kilograms));
        let weight = Meta { unit: Some(Unit::Kilograms), ..Meta::PLAIN };
        assert!(copied.accepts(FieldType::Option(&FieldType::Float), &weight));
        assert!(!copied.accepts(FieldType::Float, &Meta::PLAIN));
        assert!(!copied.accepts(FieldType::Float, &Meta { range: Some((0., 1.)), ..weight }));
        assert!(!copied.accepts(FieldType::Float, &Meta { read_only: true, ..weight }));
        let copied = Copied::new("material.color".into(), FieldType::Color, Value::Color([1.; 4]), None);
        assert!(copied.accepts(FieldType::Color, &Meta::PLAIN));
        assert!(!copied.accepts(FieldType::Vec4, &Meta::PLAIN));
    }
}

//! Body fields and search aliases. Only captions are localized; reflected
//! field paths and enum keys are also shared with scripts and saved scenes.
use super::{ComponentInfo, Cx, NodeId, SceneDocument, Value, egui};
use crate::i18n::t;
use engine::ColliderPart2d;
use spark_reflect::{Reflect, ReflectEnum};

pub(super) fn query(component: &str, query: &str) -> bool {
    let dimension = match component {
        "body" => "3d 3д sphere сфера cylinder цилиндр",
        "body2d" => "2d 2д circle круг rectangle прямоугольник",
        _ => return false,
    };
    const COMMON: &str = concat!(
        "physics physical body rigidbody rigid-body rigid collider collision collisions trigger sensor shape box capsule ",
        "static kinematic dynamic физика физическое тело твердое твёрдое коллайдер колайдер столкновения коллизия триггер ",
        "датчик форма коробка параллелепипед капсула статическое динамическое кинематическое"
    );
    query
        .split_whitespace()
        .all(|word| COMMON.split_ascii_whitespace().chain(dimension.split_ascii_whitespace()).any(|term| term.starts_with(word)))
}

pub(super) fn label(key: &str) -> Option<&'static str> {
    Some(match key {
        "kind" => t("physics_fields.kind"),
        "shape" => t("physics_fields.shape"),
        "colliders" => t("physics_fields.colliders"),
        "mass" => t("physics_fields.mass"),
        "friction" => t("physics_fields.friction"),
        "bounciness" => t("physics_fields.bounciness"),
        "layer" => t("physics_fields.layer"),
        "sensor" => t("physics_fields.sensor"),
        "lock_rotation" => t("physics_fields.lock_rotation"),
        "gravity_scale" => t("physics_fields.gravity_scale"),
        "linear_damping" => t("physics_fields.linear_damping"),
        "angular_damping" => t("physics_fields.angular_damping"),
        "ccd" => t("physics_fields.ccd"),
        "solver_iterations" => t("physics_fields.solver_iterations"),
        "velocity" => t("physics_fields.velocity"),
        "angular_velocity" => t("physics_fields.angular_velocity"),
        "impulse" => t("physics_fields.impulse"),
        "torque_impulse" => t("physics_fields.torque_impulse"),
        "force" => t("physics_fields.force"),
        "in_water" => t("physics_fields.in_water"),
        "size" => t("physics_fields.size"),
        "radius" => t("physics_fields.radius"),
        "height" => t("physics_fields.height"),
        "position" => t("physics_fields.position"),
        "rotation" => t("physics_fields.rotation"),
        "dynamic" => t("physics_fields.dynamic"),
        "static" => t("physics_fields.static"),
        "kinematic" => t("physics_fields.kinematic"),
        "auto" => t("physics_fields.auto"),
        "box" => t("physics_fields.box"),
        "circle" => t("physics_fields.circle"),
        "sphere" => t("physics_fields.sphere"),
        "capsule" => t("physics_fields.capsule"),
        "cylinder" => t("physics_fields.cylinder"),
        "surface" => t("physics_fields.surface"),
        "conveyor" => t("physics_fields.conveyor"),
        "one_way" => t("physics_fields.one_way"),
        "climbable" => t("physics_fields.climbable"),
        "zone" => t("physics_fields.zone"),
        "gravity" => t("physics_fields.gravity"),
        "wind" => t("physics_fields.wind"),
        "grip" => t("physics_fields.grip"),
        "damping" => t("physics_fields.damping"),
        "priority" => t("physics_fields.priority"),
        "strength" => t("physics_fields.strength"),
        "pieces" => t("physics_fields.pieces"),
        "convex" => t("physics_fields.convex"),
        "world" => t("physics_fields.world"),
        "direction" => t("physics_fields.direction"),
        "point" => t("physics_fields.point"),
        _ => return None,
    })
}

pub(super) fn field(path: &str) -> Option<&'static str> {
    let (parent, field) = path.split_once('.')?;
    if !matches!(parent, "body" | "body2d") {
        return None;
    }
    label(field.rsplit('.').next()?)
}

/// The two engines share the key "box", not the shape it describes.
/// Translations are display-only: the selected variant remains "box".
pub(super) fn variant(path: &str, name: &str) -> Option<&'static str> {
    if path.starts_with("body2d.") && name == "box" {
        return Some(t("physics_fields.rectangle"));
    }
    if name == "polygon" {
        return Some(t("property.polygon"));
    }
    label(name)
}

/// A 2D compound is a list of authored values, not separate writable
/// properties in the registry. Never feed an indexed display path into
/// the scene command or clipboard menu.
fn planar_parts(ui: &mut egui::Ui, parts: &[ColliderPart2d]) {
    if parts.is_empty() {
        return;
    }
    ui.add(egui::Label::new(egui::RichText::new(t("physics_fields.planar_preview")).small()).wrap());
    for (index, part) in parts.iter().enumerate() {
        let path = format!("body2d.colliders.{index}");
        let caption = super::variant_caption(&path, part.shape.variant_name());
        egui::CollapsingHeader::new(format!("{} {}: {caption}", t("inspector.collider_part"), index + 1))
            .id_salt(&path)
            .default_open(parts.len() == 1)
            .show(ui, |ui| {
                let (mut text, mut dirty) = (super::TextBuffer::default(), false);
                let mut preview = Cx::new(&mut text, &mut dirty);
                ui.add_enabled_ui(false, |ui| {
                    super::struct_fields(ui, &mut preview, ColliderPart2d::type_info(), &path, &part.to_value(), true);
                });
            });
    }
}

pub(super) fn fields(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    doc: &SceneDocument,
    selection: &[NodeId],
    component: &'static ComponentInfo,
    value: &Value,
    term: &str,
) -> Result<(), String> {
    let Some(oid) = super::inspected_object(doc, selection) else {
        return Ok(());
    };
    let scene = &doc.world.scene;
    let planar = component.name == "body2d";
    // A group change must never edit a dormant shape behind an active
    // compound, even if the primary inspected node is still a primitive.
    let compound = selection.iter().filter_map(|id| doc.object(id)).any(|id| {
        if planar {
            scene[id].body2d.as_ref().is_some_and(|b| !b.colliders.is_empty())
        } else {
            scene[id].body.as_ref().is_some_and(|b| !b.colliders.is_empty())
        }
    });
    let single = selection.len() == 1;
    let group = |name: &str| match name {
        "kind" | "shape" | "colliders" => 0,
        "mass" | "friction" | "bounciness" | "surface" => 1,
        "sensor" | "layer" | "ccd" | "one_way" | "climbable" => 2,
        _ => 3,
    };
    let mut fields: Vec<_> = component.info().fields.iter().filter(|f| super::matches_field(component.name, f, term)).collect();
    fields.sort_by_key(|f| group(f.name));
    let mut previous = None;
    let mut open = true;
    for field in fields {
        let section = group(field.name);
        if previous != Some(section) {
            if previous.is_some() {
                ui.add_space(4.);
            }
            open = crate::theme::property_group(
                ui,
                (component.name, section),
                t(["studio.geometry", "studio.surface", "studio.contact", "studio.motion"][section]),
                !term.is_empty(),
            );
            previous = Some(section);
        }
        if !open {
            continue;
        }
        if field.name == "colliders" && !planar {
            if let Some(body) = &scene[oid].body {
                super::collider_widgets(ui, cx, field, &body.colliders, single)?;
            }
            continue;
        }
        let inactive = field.name == "shape" && compound;
        let parts = field.name == "colliders" && planar;
        if inactive {
            let why = if single { t("physics_fields.inactive") } else { t("physics_fields.mixed_inactive") };
            ui.add(egui::Label::new(egui::RichText::new(why).small()).wrap());
        }
        if parts && !single {
            ui.label(t("physics_fields.one_planar"));
            continue;
        }
        super::field_row(
            ui,
            cx,
            field,
            inactive || parts,
            &super::join_path(component.name, field.name),
            value.field(field.name).unwrap_or(&Value::None),
        );
        if parts && let Some(body) = &scene[oid].body2d {
            planar_parts(ui, &body.colliders);
        }
    }
    Ok(())
}

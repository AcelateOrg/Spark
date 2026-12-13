//! Body search terms are independent of the UI language and of serialized field names.
use crate::i18n::t;

pub(super) fn query(component: &str, query: &str) -> bool {
    let dimension = match component {
        "body" => "3d 3д sphere сфера cylinder цилиндр",
        "body2d" => "2d 2д circle круг",
        _ => return false,
    };
    const COMMON: &str = concat!(
        "physics physical body rigidbody rigid-body rigid collider collision collisions trigger sensor shape box capsule ",
        "static kinematic dynamic физика физическое тело твердое твёрдое коллайдер колайдер столкновения коллизия триггер ",
        "датчик форма коробка капсула статическое динамическое кинематическое"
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

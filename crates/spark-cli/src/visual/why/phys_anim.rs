//! Physics and animation verdicts of `spark diagnose --why`: why the object did not move.
//!
//! Both read the state the runner dumps next to the scene: `body`/`body2d` per object, the `physics`/
//! `physics2d` members (gravity, enabled, recent collisions) and the `sim` member (gravity scale and the animator
//! state of every model instance).
//!
//! The rules are ordered and the first match wins: one system never reports two causes. A malformed or missing field
//! makes a rule fall through instead of guessing, so the answer is never a panic and never a wrong verdict.
use serde_json::Value;

use super::{Issue, Severity, field, name, number};

/// Why did the object not move? `None` when physics is not the cause.
pub fn physics(dump: &Value, object: &Value) -> Option<Issue> {
    let scripted = field(object, "script").and_then(Value::as_str).is_some();
    let body = field(object, "body");
    let body2d = field(object, "body2d");
    // 1. A script that writes a velocity or an impulse needs a body to write it to.
    if scripted && body.is_none() && body2d.is_none() {
        return Some(Issue::new(
            "SPK-PHYS-NO-BODY",
            Severity::Warn,
            "body",
            Value::Null,
            "the object has a script, but no body, so any velocity or impulse it writes is ignored",
            "spark inspect . --json (read sim.objects[].gravity_scale)",
        ));
    }
    // A static or kinematic body is meant to sit still and a bodyless object moves by its transform: neither is a
    // physics problem, so only a dynamic body reaches the rules below.
    let (world, solid) = match (body, body2d) {
        (Some(b), _) if is_dynamic(b) => ("physics", b),
        (_, Some(b)) if is_dynamic(b) => ("physics2d", b),
        _ => return None,
    };
    let id = object.get("id").and_then(Value::as_i64);
    let enabled_field: &'static str = if world == "physics" { "physics.enabled" } else { "physics2d.enabled" };
    let gravity_field: &'static str = if world == "physics" { "physics.gravity" } else { "physics2d.gravity" };
    // 2. A dynamic body that no gravity reaches never falls and never gains speed.
    if field(dump, &format!("{world}.enabled")).and_then(Value::as_bool) == Some(false) {
        return Some(Issue::new(
            "SPK-PHYS-NO-GRAVITY",
            Severity::Error,
            enabled_field,
            Value::from(false),
            format!("physics is disabled ({world}.enabled is false), so the body is never integrated"),
            "spark inspect . --json",
        ));
    }
    if let Some(gravity) = field(dump, &format!("{world}.gravity")).and_then(Value::as_array)
        && !gravity.is_empty()
        && gravity.iter().all(|c| c.as_f64() == Some(0.0))
    {
        return Some(Issue::new(
            "SPK-PHYS-NO-GRAVITY",
            Severity::Error,
            gravity_field,
            Value::Array(gravity.clone()),
            format!("{world}.gravity is zero on every axis, so nothing pulls the body down"),
            "spark inspect . --json",
        ));
    }
    if let Some(scale) = id.and_then(|id| sim_entry(dump, id)).and_then(|e| number(e, "gravity_scale"))
        && scale == 0.0
    {
        return Some(Issue::new(
            "SPK-PHYS-NO-GRAVITY",
            Severity::Error,
            "gravity_scale",
            Value::from(0.0),
            "the body's gravity_scale is 0, so physics never pulls it",
            "spark inspect . --json",
        ));
    }
    // Without a collision tail the dump says nothing about contacts at all: that is missing data, not "no contact".
    if !tails_present(dump) {
        return None;
    }
    let speed = speed_of(solid)?;
    let velocity = field(solid, "velocity").cloned().unwrap_or(Value::Null);
    let now = field(dump, "time.frame").and_then(Value::as_u64);
    // The contact tails of both worlds, the object's own first.
    let mut members = ["physics", "physics2d"];
    if world != members[0] {
        members.swap(0, 1);
    }
    let mut touched = false; // the tail names this object in a contact
    let mut rested = false; // one of those contacts came from an earlier frame
    let mut resting_on: Option<&Value> = None; // and this is the last object it was held against
    if let Some(id) = id {
        for member in members {
            for collision in collisions(dump, member) {
                let (named, other) = sides(collision, id);
                if !named {
                    continue;
                }
                touched = true;
                let at = collision.get("frame").and_then(Value::as_u64);
                if now.is_some() && at == now {
                    // 3. A contact this frame at almost no speed is what holds the body where it is.
                    let contact = number(collision, "speed").unwrap_or(speed);
                    if contact < 0.05 {
                        return Some(Issue::new(
                            "SPK-PHYS-BLOCKED",
                            Severity::Warn,
                            if member == "physics" { "physics.recent_collisions" } else { "physics2d.recent_collisions" },
                            contact_value(other, collision),
                            format!("a contact this frame holds it against {}", other_name(other)),
                            "spark inspect . --json",
                        ));
                    }
                } else {
                    rested = true;
                    resting_on = other;
                }
            }
        }
    }
    if speed < 1e-4 {
        // 4. A body already resting on something is asleep until a contact or a script wakes it.
        if rested {
            return Some(Issue::new(
                "SPK-PHYS-SLEEPING",
                Severity::Info,
                "body.velocity",
                velocity,
                format!("the body is at rest against {}, so the solver skips it until something wakes it", other_name(resting_on)),
                "spark inspect . --json",
            ));
        }
        // 5. Nothing ever pushed it and nothing can: no script, no contact.
        if !scripted && !touched {
            return Some(Issue::new(
                "SPK-PHYS-NO-IMPULSE",
                Severity::Warn,
                "body.velocity",
                velocity,
                "nothing this frame pushed it: no script and no contact",
                "spark inspect . --json",
            ));
        }
    }
    None
}

/// Why did the skeleton not move? `None` when animation is not the cause.
pub fn animation(dump: &Value, object: &Value) -> Option<Issue> {
    let id = object.get("id").and_then(Value::as_i64)?;
    let entry = sim_entry(dump, id)?;
    let animator = field(entry, "animator");
    // 1. An authored animator that never became an instance runs no clip and no machine.
    if field(entry, "authored_animator").and_then(Value::as_bool) == Some(true) {
        match animator.map(|a| field(a, "instantiated").and_then(Value::as_bool)) {
            None => {
                return Some(Issue::new(
                    "SPK-ANIM-NO-INSTANCE",
                    Severity::Error,
                    "sim.animator",
                    Value::Null,
                    "the animator component never became a model instance, so no clip or machine runs",
                    "spark inspect . --json",
                ));
            }
            Some(Some(false)) => {
                return Some(Issue::new(
                    "SPK-ANIM-NO-INSTANCE",
                    Severity::Error,
                    "sim.animator",
                    Value::from(false),
                    "the animator component never became a model instance, so no clip or machine runs",
                    "spark inspect . --json",
                ));
            }
            _ => {}
        }
    }
    // A plain mesh carries no animator and a malformed one is not a verdict: only an instance has the rules below.
    let animator = animator.filter(|a| field(a, "instantiated").and_then(Value::as_bool) == Some(true))?;
    // 2. A paused game advances no clip, whatever the animator says.
    if number(dump, "time.scale") == Some(0.0) {
        return Some(Issue::new(
            "SPK-ANIM-PAUSED",
            Severity::Error,
            "time.scale",
            Value::from(0.0),
            "the game is paused (time scale 0), so no animation advances",
            "spark inspect . --json",
        ));
    }
    // 3. An animator - or the state it is in - at speed 0 holds its clip still while the game runs.
    if number(animator, "speed") == Some(0.0) {
        return Some(Issue::new(
            "SPK-ANIM-SPEED-ZERO",
            Severity::Error,
            "sim.animator.speed",
            Value::from(0.0),
            "the animator speed is 0, so its clips play frozen",
            "spark inspect . --json",
        ));
    }
    if number(animator, "state_speed") == Some(0.0) {
        return Some(Issue::new(
            "SPK-ANIM-SPEED-ZERO",
            Severity::Error,
            "sim.animator.state_speed",
            Value::from(0.0),
            "the current state's speed is 0, so its clip never advances",
            "spark inspect . --json",
        ));
    }
    // 4. An instance with no clip anywhere has nothing to play.
    if field(animator, "clip").and_then(Value::as_str).is_none() && field(animator, "state_clip").and_then(Value::as_str).is_none() {
        return Some(Issue::new(
            "SPK-ANIM-NO-CLIP",
            Severity::Error,
            "sim.animator.clip",
            Value::Null,
            "no clip is playing: the machine is in a state with no clip, or the clip has no tracks",
            "spark inspect . --json",
        ));
    }
    None
}

/// Whether a body is simulated: anything that is not a static or a kinematic one.
fn is_dynamic(body: &Value) -> bool {
    matches!(field(body, "kind").and_then(Value::as_str), Some(kind) if kind != "static" && kind != "kinematic")
}

/// The speed of a body: the length of its velocity. `None` when the dump has no readable velocity.
fn speed_of(body: &Value) -> Option<f64> {
    let mut sum = 0.0;
    for component in field(body, "velocity").and_then(Value::as_array)? {
        let n = component.as_f64()?;
        sum += n * n;
    }
    Some(sum.sqrt())
}

/// The runner's simulation state for one object; `None` for a dump without `sim` or an object it does not list.
fn sim_entry(dump: &Value, id: i64) -> Option<&Value> {
    field(dump, "sim.objects")?.as_array()?.iter().find(|o| o.get("id").and_then(Value::as_i64) == Some(id))
}

/// Whether the dump carries a collision tail to read. A missing tail is unknown contact state, never "no contact".
fn tails_present(dump: &Value) -> bool {
    ["physics", "physics2d"].iter().any(|world| field(dump, &format!("{world}.recent_collisions")).is_some_and(Value::is_array))
}

/// The collision tail of one physics world, in the order the runner recorded it.
fn collisions<'a>(dump: &'a Value, world: &str) -> &'a [Value] {
    match field(dump, &format!("{world}.recent_collisions")).and_then(Value::as_array) {
        Some(list) => list.as_slice(),
        None => &[],
    }
}

/// `(named this object, the other side)` for one contact.
///
/// A collision that does not name the object gives `(false, None)`; one whose other side is `null` (that object is
/// gone) gives `(true, None)`, so the two cases stay apart.
fn sides(collision: &Value, id: i64) -> (bool, Option<&Value>) {
    let of = |which: &str| collision.get(which).and_then(|e| e.get("id")).and_then(Value::as_i64);
    let other = |which: &str| collision.get(which).filter(|v| !v.is_null());
    if of("a") == Some(id) {
        return (true, other("b"));
    }
    if of("b") == Some(id) {
        return (true, other("a"));
    }
    (false, None)
}

/// What to call the object on the other side of a contact: its name, else its id, else nothing.
fn other_name(other: Option<&Value>) -> String {
    match other {
        Some(e) if !name(e).is_empty() => name(e).to_string(),
        Some(e) => match e.get("id").and_then(Value::as_i64) {
            Some(id) => format!("object #{id}"),
            None => "another object".to_string(),
        },
        None => "another object".to_string(),
    }
}

/// The value a contact verdict shows: the other object's name, or the frame when it has none.
fn contact_value(other: Option<&Value>, collision: &Value) -> Value {
    match other {
        Some(e) if !name(e).is_empty() => Value::from(name(e)),
        _ => collision.get("frame").cloned().unwrap_or(Value::Null),
    }
}

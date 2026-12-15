//! Render and script verdicts of `spark diagnose --why`: why the object is not on screen and why its code did not run.
//!
//! Both read the state the runner dumps: `visible`, `in_view`, bounds, scale, `render` (instances and occluded
//! counts) and the `sim` member (material alpha, LOD list, animator and script state).
//!
//! `render` is silent for an object without a mesh: a light or an empty node has nothing to draw, and the `visible`
//! and `mesh` fields already explain that. `script` is silent for an object whose script ran: only a failure, a
//! failure left behind by a replaced script, or a missing script says anything.
use serde_json::{Value, json};

use super::{Issue, Severity, ancestry, field, name, number};

/// The `sim` entry of this object: the runner dumps one per object that simulates, keyed by the dump's object id.
fn sim<'a>(dump: &'a Value, object: &'a Value) -> Option<&'a Value> {
    let id = object.get("id")?.as_i64()?;
    field(dump, "sim.objects")?.as_array()?.iter().find(|o| o.get("id").and_then(Value::as_i64) == Some(id))
}

/// A recorded failure as a verdict value shows it: its code, or its message when it carries no code.
fn failure_code(failure: &Value) -> Value {
    let code = failure.get("code").and_then(Value::as_str).filter(|c| !c.is_empty());
    code.or_else(|| failure.get("message").and_then(Value::as_str)).map_or(Value::Null, |t| Value::String(t.to_string()))
}

/// The message of a failure, capped: one Luau error can carry a long traceback and a report stays bounded.
fn failure_message(failure: &Value) -> String {
    const MAX: usize = 200;
    let Some(text) = failure.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()) else {
        return String::new();
    };
    if text.chars().count() > MAX { text.chars().take(MAX).collect::<String>() + "..." } else { text.to_string() }
}

/// Why is the object not on screen? `None` when rendering is not the cause.
pub fn render(dump: &Value, object: &Value) -> Option<Issue> {
    // A light or an empty node has nothing to draw: that is the `visible` field's business, not render's.
    field(object, "mesh")?;
    let entry = sim(dump, object);
    // Hidden and collapsed objects draw nothing, whatever the camera and culling say. Both are the cause before
    // alpha, bounds or the frustum: without them the agent fixes the wrong field.
    if object.get("visible").and_then(Value::as_bool) == Some(false) {
        return Some(Issue::new(
            "SPK-VIS-HIDDEN",
            Severity::Error,
            "visible",
            json!(false),
            "the object is hidden (visible = false), so nothing of it is drawn",
            "spark inspect . --json",
        ));
    }
    let collapsed = field(object, "scale")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3 && a.iter().any(|s| s.as_f64().is_some_and(|s| s.abs() < 1e-6)));
    if let Some(scale) = collapsed {
        return Some(Issue::new(
            "SPK-TRS-ZERO-SCALE",
            Severity::Error,
            "scale",
            json!(scale),
            "a scale component is 0, so the object collapses to a point and nothing draws",
            "spark inspect . --json",
        ));
    }
    // A fully transparent material draws nothing, even when the object is in view and every other field is right.
    if let Some(alpha) = entry.and_then(|s| number(s, "material_alpha"))
        && alpha.abs() < 1e-6
    {
        return Some(Issue::new(
            "SPK-RENDER-ALPHA",
            Severity::Error,
            "sim.objects[].material_alpha",
            json!(0.0),
            "the material is fully transparent, so nothing draws even though it is in view",
            "spark inspect . --json",
        ));
    }
    // A mesh without bounds cannot be culled and nothing guarantees it draws; a null `in_view` says the same thing
    // from the scene side (an empty local bound is what makes both null).
    if field(object, "bounds").is_none() && field(object, "in_view").is_none() {
        return Some(Issue::new(
            "SPK-DRAW-NOTHING",
            Severity::Error,
            "bounds",
            Value::Null,
            "the mesh has no bounds, so culling cannot place it and the draw is not guaranteed",
            "spark inspect . --json",
        ));
    }
    // Visible, drawable and not in view. A hidden ancestor is SPK-VIS-PARENT-HIDDEN; a hidden object was reported above.
    let visible = object.get("visible").and_then(Value::as_bool) != Some(false);
    let shown_by_parents = ancestry(dump, object).into_iter().skip(1).all(|a| a.get("visible").and_then(Value::as_bool) != Some(false));
    if visible && !shown_by_parents {
        return Some(Issue::new(
            "SPK-VIS-PARENT-HIDDEN",
            Severity::Error,
            "visible",
            json!(false),
            "the object is visible, but one of its parents is hidden, so nothing of it is drawn",
            "spark inspect . --json",
        ));
    }
    if visible && shown_by_parents && object.get("in_view").and_then(Value::as_bool) == Some(false) {
        // One verdict per condition, the same code plain `spark diagnose` gives: outside the frustum is SPK-CAM-OUTSIDE;
        // SPK-RENDER-CULLED is only the occlusion case, which plain diagnose cannot see.
        let occluded = number(dump, "render.occluded").unwrap_or(0.0);
        let issue = if occluded > 0.0 {
            let problem = format!(
                "the object is visible and drawable but out of view: occlusion culling removed {occluded:.0} \
                 objects this frame, so something in front of it hides it"
            );
            Issue::new("SPK-RENDER-CULLED", Severity::Warn, "in_view", json!(false), problem, "spark inspect . --json")
        } else {
            let problem = "the object is visible and drawable but outside the camera frustum, so it is not drawn".to_string();
            Issue::new("SPK-CAM-OUTSIDE", Severity::Info, "in_view", json!(false), problem, "spark inspect . --json")
        };
        return Some(issue);
    }
    // An LOD list whose level at this distance has nothing in it: the object draws nothing at this range. The level
    // that applies is the entry with the longest `distance` the object has already reached; when no entry is reached
    // the base mesh draws, and its emptiness is a null `bounds` in the scene dump.
    let lod = entry.and_then(|s| field(s, "lod")).and_then(Value::as_array).filter(|l| !l.is_empty());
    if let Some(list) = lod {
        match camera_distance(dump, object).and_then(|d| level_at(list, d)) {
            Some((level, distance)) if empty_level(level) => {
                return Some(Issue::new(
                    "SPK-RENDER-LOD",
                    Severity::Warn,
                    "sim.objects[].lod",
                    json!(distance),
                    format!(
                        "the level of detail drawn at {distance:.1} m has no geometry, so the object draws nothing \
                         at this distance"
                    ),
                    "spark inspect . --json",
                ));
            }
            Some(_) => {}
            None if field(object, "bounds").is_none() => {
                return Some(Issue::new(
                    "SPK-RENDER-LOD",
                    Severity::Warn,
                    "sim.objects[].lod",
                    Value::Null,
                    "no level of detail is reached at this distance and the base mesh has no bounds, so the draw is \
                     not guaranteed",
                    "spark inspect . --json",
                ));
            }
            None => {}
        }
    }
    None
}

/// The camera-to-object distance of the dump, when both positions are in it.
fn camera_distance(dump: &Value, object: &Value) -> Option<f64> {
    let three = |v: Option<&Value>| -> Option<[f64; 3]> {
        let a = v?.as_array()?;
        if a.len() != 3 {
            return None;
        }
        Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
    };
    let (camera, object) = (three(field(dump, "camera.position"))?, three(field(object, "world_position"))?);
    Some(((camera[0] - object[0]).powi(2) + (camera[1] - object[1]).powi(2) + (camera[2] - object[2]).powi(2)).sqrt())
}

/// The LOD level that applies at `distance`: the entry with the largest threshold the object has already passed.
fn level_at(list: &[Value], distance: f64) -> Option<(&Value, f64)> {
    let mut best: Option<(&Value, f64)> = None;
    for level in list {
        let Some(threshold) = number(level, "distance") else { continue };
        if threshold <= distance && best.is_none_or(|(_, seen)| threshold > seen) {
            best = Some((level, threshold));
        }
    }
    best
}

/// Whether a level of detail draws nothing: the runner marks the level whose mesh has no vertices `empty`, and a
/// null or negative mesh id (the older contract, kept as a fallback) names no mesh either.
fn empty_level(level: &Value) -> bool {
    level.get("empty").and_then(Value::as_bool) == Some(true)
        || level.get("mesh").is_some_and(|m| m.is_null() || m.as_i64().is_some_and(|id| id < 0))
}

/// Why did the object's code not run? `None` when script is not the cause.
pub fn script(dump: &Value, object: &Value) -> Option<Issue> {
    let entry = sim(dump, object);
    // A script that failed is the reason its object does nothing; its message carries the file and line.
    let failures = entry.and_then(|s| field(s, "script_failures")).and_then(Value::as_array).filter(|f| !f.is_empty());
    if let Some(first) = failures.and_then(|f| f.first()) {
        let text = failure_message(first);
        let problem = if text.is_empty() { "the script failed".to_string() } else { format!("the script failed: {text}") };
        return Some(Issue::new(
            "SPK-SCRIPT-ERROR",
            Severity::Error,
            "sim.objects[].script_failures",
            failure_code(first),
            problem,
            "spark check .",
        ));
    }
    // A failure recorded at the top level under this node id (or name) belongs to the script the object had before
    // it was replaced: it explains an earlier run, not the code attached now.
    let node = field(object, "node_id").and_then(Value::as_str).filter(|n| !n.is_empty());
    let object_name = name(object);
    let replaced = field(dump, "sim.script_failures").and_then(Value::as_array).and_then(|all| {
        all.iter().find(|f| {
            (node.is_some() && f.get("node_id").and_then(Value::as_str) == node)
                || (!object_name.is_empty() && f.get("object").and_then(Value::as_str) == Some(object_name))
        })
    });
    if let Some(failure) = replaced {
        return Some(Issue::new(
            "SPK-SCRIPT-REPLACED",
            Severity::Warn,
            "sim.script_failures",
            failure_code(failure),
            "a failure was recorded for this object before its script was replaced: it explains an earlier run, \
             not the code attached now",
            "spark inspect . --json",
        ));
    }
    // Something that simulates on its own (a body, an animator) with no script has no code to act for it.
    let simulates = field(object, "body").is_some() || field(object, "body2d").is_some();
    let animated = entry.and_then(|s| field(s, "animator")).is_some();
    if (simulates || animated) && field(object, "script").is_none() {
        return Some(Issue::new(
            "SPK-SCRIPT-NONE",
            Severity::Info,
            "script",
            Value::Null,
            "no script is attached, so nothing of its own applies impulses or plays animation",
            "spark inspect . --json",
        ));
    }
    None
}

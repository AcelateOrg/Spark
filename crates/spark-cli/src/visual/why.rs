//! `spark diagnose --why --object NAME`: why one object did not move, appear or fire, across four systems.
//!
//! The analysis reads one `spark inspect --json` dump (`Scene::dump_json` plus the `time`, `physics`, `render`
//! and `sim` members the runner adds). Each system answers with either `{"system": ..., "ok": true}` - it is not
//! the cause - or one verdict that names the field it read, what was there, and the next command to run.
//!
//! The codes are `SPK-` mnemonics from the registry in `spark_api::codes`, so an agent can branch on them and a
//! person can look up the cause and the fix in `spark schema --json`.

use serde_json::{Value, json};

mod phys_anim;
mod render_script;

/// How bad a verdict is. `error`: the object cannot work; `warn`: it probably does not; `info`: the state explains
/// a surprise without being wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Severity {
    Error,
    Warn,
    Info,
}

impl Severity {
    /// The stable token the JSON prints.
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warn => "warn",
            Severity::Info => "info",
        }
    }
}

/// One system's verdict: the code an agent branches on, the dump field it read, the value it found, the problem in
/// words and the next command to run.
#[derive(Clone, Debug)]
pub struct Issue {
    /// A registered `SPK-` mnemonic (`spark_api::codes::lookup` resolves it).
    pub code: &'static str,
    pub severity: Severity,
    /// The dump field the verdict read, e.g. `body.kind` or `sim.animator.paused`.
    pub field: &'static str,
    /// What that field held.
    pub value: Value,
    pub problem: String,
    /// The command that moves the diagnosis forward.
    pub next: &'static str,
}

impl Issue {
    /// A verdict. `problem` says what the state means, in one line.
    pub fn new(
        code: &'static str,
        severity: Severity,
        field: &'static str,
        value: Value,
        problem: impl Into<String>,
        next: &'static str,
    ) -> Self {
        Self { code, severity, field, value: bounded(value), problem: problem.into(), next }
    }
}

/// The four systems, in the order a report lists them and picks a cause from.
pub const SYSTEMS: [&str; 4] = ["physics", "animation", "render", "script"];

/// An object the dump does not contain. A coded error: never a panic and never an empty answer.
#[derive(Clone, Debug, PartialEq)]
pub struct WhyError {
    pub code: &'static str,
    pub message: String,
}

impl WhyError {
    pub fn missing(want: &str) -> Self {
        Self { code: "SPK-DIAG-UNKNOWN-OBJECT", message: format!("no object named '{want}' in the scene dump") }
    }
}

/// An object or a failed script of the dump has `want` in its name.
pub fn named(dump: &Value, want: &str) -> bool {
    let want = want.to_lowercase();
    let failed = dump.pointer("/sim/script_failures").and_then(Value::as_array).into_iter().flatten();
    let failed = failed.filter_map(|f| f.get("object").and_then(Value::as_str));
    objects(dump).iter().map(name).chain(failed).any(|n| n.to_lowercase().contains(&want))
}

/// Longest string a verdict keeps. A dump field can hold a whole error message; a report stays bounded.
const MAX_STRING: usize = 240;

/// A JSON value with its strings capped. Numbers, bools and null are already bounded.
fn bounded(value: Value) -> Value {
    match value {
        Value::String(s) if s.chars().count() > MAX_STRING => Value::String(s.chars().take(MAX_STRING).collect::<String>() + "..."),
        other => other,
    }
}

/// The `objects` array of a dump; empty for a dump that is not one.
pub fn objects(dump: &Value) -> &[Value] {
    dump.get("objects").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// The object with this id in the dump.
pub fn by_id(dump: &Value, id: i64) -> Option<&Value> {
    objects(dump).iter().find(|o| o.get("id").and_then(Value::as_i64) == Some(id))
}

/// The value at a dotted path inside one object, e.g. `body.kind`. Null is absent, never a value.
pub fn field<'a>(object: &'a Value, path: &str) -> Option<&'a Value> {
    object.pointer(&format!("/{}", path.replace('.', "/"))).filter(|v| !v.is_null())
}

/// The number at a dotted path inside one object.
pub fn number(object: &Value, path: &str) -> Option<f64> {
    field(object, path).and_then(Value::as_f64)
}

/// The object's name, empty when it has none.
pub fn name(object: &Value) -> &str {
    object.get("name").and_then(Value::as_str).unwrap_or("")
}

/// The object and every ancestor, nearest first.
pub fn ancestry<'a>(dump: &'a Value, object: &'a Value) -> Vec<&'a Value> {
    let mut chain = vec![object];
    let mut next = object.get("parent").and_then(Value::as_i64);
    while let Some(id) = next {
        let Some(parent) = by_id(dump, id) else { break };
        if chain.len() > 64 {
            break; // a malformed dump could point in a circle; a report never loops
        }
        next = parent.get("parent").and_then(Value::as_i64);
        chain.push(parent);
    }
    chain
}

/// The object named `want`: an exact name wins, then a single partial match. Anything else is a coded error.
fn find<'a>(dump: &'a Value, want: &str) -> Result<&'a Value, WhyError> {
    let want = want.trim().to_lowercase();
    if want.is_empty() {
        // An empty name is a miss, not a wildcard: a substring test would match the first object.
        return Err(WhyError { code: "SPK-DIAG-UNKNOWN-OBJECT", message: "--object is empty: pass one object name".into() });
    }
    let named: Vec<&Value> = objects(dump).iter().filter(|o| name(o).to_lowercase() == want).collect();
    if named.len() == 1 {
        return Ok(named[0]);
    }
    let partial: Vec<&Value> = objects(dump).iter().filter(|o| name(o).to_lowercase().contains(&want)).collect();
    match partial.len() {
        1 => Ok(partial[0]),
        0 => Err(WhyError::missing(&want)),
        n => Err(WhyError {
            code: "SPK-DIAG-UNKNOWN-OBJECT",
            message: format!("{n} objects match '{want}'; --object takes exact names (the dump has {})", objects(dump).len()),
        }),
    }
}

/// Why is this object not doing what its author expects? Per system, in [`SYSTEMS`] order: `ok`, or one verdict.
///
/// The answer is bounded and stable: the same dump and name give the same JSON, every string is capped, and no list
/// in it grows with the scene.
pub fn why(dump: &Value, want: &str) -> Result<Value, WhyError> {
    let object = find(dump, want)?;
    let found = [
        phys_anim::physics(dump, object),
        phys_anim::animation(dump, object),
        render_script::render(dump, object),
        render_script::script(dump, object),
    ];
    let mut systems: Vec<Value> = Vec::with_capacity(SYSTEMS.len());
    let mut counts = (0u64, 0u64, 0u64);
    for (system, issue) in SYSTEMS.iter().zip(found.iter()) {
        match issue {
            None => systems.push(json!({ "system": system, "ok": true })),
            Some(i) => {
                match i.severity {
                    Severity::Error => counts.0 += 1,
                    Severity::Warn => counts.1 += 1,
                    Severity::Info => counts.2 += 1,
                }
                systems.push(json!({
                    "system": system,
                    "ok": false,
                    "code": i.code,
                    "severity": i.severity.as_str(),
                    "field": i.field,
                    "value": i.value,
                    "problem": i.problem,
                    "next": i.next,
                }));
            }
        }
    }
    // The cause is the first system that cannot work, in a fixed order: two systems that are both wrong report the
    // one that comes first. A warning never outranks an error.
    let cause = SYSTEMS.iter().zip(found.iter()).find(|(_, i)| i.as_ref().is_some_and(|i| i.severity == Severity::Error)).map(|(s, _)| *s);
    let frame = dump.pointer("/time/frame").and_then(Value::as_u64);
    Ok(json!({
        "object": {
            "name": name(object),
            "id": object.get("id").cloned().unwrap_or(Value::Null),
            "node_id": object.get("node_id").cloned().unwrap_or(Value::Null),
            "frame": frame,
        },
        "ok": cause.is_none(),
        "cause": cause,
        "systems": systems,
        "summary": {
            "error": counts.0,
            "warn": counts.1,
            "info": counts.2,
            "ok": SYSTEMS.len() as u64 - (counts.0 + counts.1 + counts.2),
        },
    }))
}

//! Format migrations (ADR 0003, rule 8).
//!
//! A file declares `format_version = N` in its header. The loader parses to a raw TOML table, runs the step that
//! leaves version `N`, then the next, ... until [`FORMAT_VERSION`], and only then decodes through the registry. A step is
//! a pure function on the table. Adding a version means: raise `FORMAT_VERSION`, append a [`Step`] to [`STEPS`], add a
//! golden fixture for the old version to the tests (the test `steps_are_a_chain` checks the list is complete).
//!
//! ## Asset references are a data migration, not a new version
//!
//! `format_version` describes the *text*. A file names an asset by a project path (`texture = "tex/wall.png"`) or by a
//! GUID reference (`texture = "guid:3f2a...c0"`, 32 lowercase hex digits); both are one plain string in the same field,
//! so v2 text with either spelling means the same thing and [`FORMAT_VERSION`] stays 2. The engine-side migration is
//! data: loading a document registers the id of every path reference in the project's import cache
//! (`<Assets::root>/spark.import_cache`, `spark_core::GuidStore`), and a re-save then writes the reference as
//! `guid:<hex>` once the cache persists that id (`spark assets --update`). A load never rewrites a file, so a project
//! that has not persisted the cache keeps writing paths — text an older Spark reads — and only after the update does the
//! next save use the ids. That is why this needs no step in [`STEPS`]: v2 text stays valid, and `guid:` is an additional
//! spelling of an asset reference, not a new shape of file.

use toml::{Table, Value};

/// The version this Spark reads natively and always writes.
pub const FORMAT_VERSION: u32 = 2;

/// One migration: turns a file of version `from` into version `from + 1`.
pub struct Step {
    pub from: u32,
    pub name: &'static str,
    pub run: fn(&mut Table) -> Result<(), String>,
}

/// Every step, in order: `STEPS[i].from == i`.
pub const STEPS: &[Step] = &[
    Step { from: 0, name: "enum tables name their variant with `type` (was `kind`)", run: v0_to_v1 },
    Step {
        from: 1,
        name: "prefabs may contain prefab instances (override keys and `parent` are paths through the instances)",
        run: v1_to_v2,
    },
];

/// The header table (`[scene]` or `[prefab]`) of a raw file.
pub(crate) fn header_mut(t: &mut Table) -> Option<&mut Table> {
    let key = if t.contains_key("scene") { "scene" } else { "prefab" };
    t.get_mut(key)?.as_table_mut()
}

/// Runs the steps from version `from` up to `target` on `table` and updates `format_version` after each one.
pub fn migrate_table(table: &mut Table, from: u32, steps: &[Step], target: u32) -> Result<(), String> {
    let mut version = from;
    while version < target {
        let step = steps.iter().find(|s| s.from == version).ok_or_else(|| format!("no migration from format_version {version}"))?;
        (step.run)(table).map_err(|e| format!("migration {} -> {}: {e}", version, version + 1))?;
        version += 1;
        if let Some(h) = header_mut(table) {
            h.insert("format_version".into(), Value::Integer(i64::from(version)));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// v0 -> v1

/// v0 was the draft in the first version of ADR 0003: the inline table of a data-bearing enum named its variant with
/// `kind` (`shape = { kind = "box", size = [1, 1, 1] }`), which collided with fields called `kind`
/// (`[node.light] kind = { kind = "spot" }`). v1 uses `type`.
fn v0_to_v1(t: &mut Table) -> Result<(), String> {
    const ENUM_FIELDS: &[(&str, &str)] = &[("body", "shape"), ("light", "kind")];
    let Some(Value::Array(nodes)) = t.get_mut("node") else { return Ok(()) };
    for node in nodes {
        let Some(node) = node.as_table_mut() else { continue };
        for (component, field) in ENUM_FIELDS {
            let Some(Value::Table(comp)) = node.get_mut(*component) else { continue };
            if let Some(Value::Table(e)) = comp.get_mut(*field) {
                rename_key(e, "kind", "type");
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// v1 -> v2

/// v2 is v1 plus nested prefabs: a prefab file may contain nodes with `prefab = "..."`, an override key may name a path
/// of node ids through the instances (`"handle/knob/material.color"`) and `parent` may be such a path
/// (`parent = "door1/handle/knob"`). Everything v1 could say keeps its meaning in v2 (a v1 file has no instance in a
/// prefab, and its keys and parents are the one-segment case of the paths), so the step changes nothing but the version
/// that [`migrate_table`] records. It exists because a v1 reader must refuse a v2 file (it would read a path key as
/// something else), and so that `spark migrate` can say which files are written by a Spark that reads v2.
fn v1_to_v2(_: &mut Table) -> Result<(), String> {
    Ok(())
}

/// Renames a key keeping its position (unless the new name is already taken).
fn rename_key(t: &mut Table, from: &str, to: &str) {
    if !t.contains_key(from) || t.contains_key(to) {
        return;
    }
    let old = std::mem::take(t);
    for (k, v) in old {
        t.insert(if k == from { to.to_string() } else { k }, v);
    }
}

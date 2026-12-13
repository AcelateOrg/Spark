//! Declaration preflight, not a Luau type checker. Unknown type changes require review.
//! Both inputs use the same registry parser as the shipped API and its VM drift checks.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{Api, Function, Member, Param, parse};

#[derive(Debug, Serialize)]
pub struct Change {
    pub name: String,
    pub reason: &'static str,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub added: Vec<Change>,
    pub breaking: Vec<Change>,
    pub review: Vec<Change>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.breaking.is_empty() && self.review.is_empty()
    }
}

#[derive(Clone, Copy)]
enum Decl<'a> {
    Call(&'a Function),
    Value(&'a str),
    Table,
    Class,
    Alias(&'a str),
    Record,
    Key(&'a str),
    Private(&'a str),
}

impl Decl<'_> {
    fn describe(self) -> String {
        match self {
            Self::Call(f) => f.signature(""),
            Self::Value(ty) | Self::Key(ty) | Self::Alias(ty) => ty.to_owned(),
            Self::Private(ty) => format!("private: {ty}"),
            Self::Table => "table".into(),
            Self::Class => "class".into(),
            Self::Record => "record".into(),
        }
    }
}

fn index<'a>(api: &'a Api, src: &str) -> Result<BTreeMap<String, Decl<'a>>, String> {
    let mut out = BTreeMap::new();
    let mut put = |name: String, decl: Decl<'a>| {
        if out.insert(name.clone(), decl).is_some() {
            return Err(format!("duplicate declaration: {name}"));
        }
        Ok(())
    };
    for f in &api.functions {
        put(f.name.clone(), Decl::Call(f))?;
    }
    for v in &api.values {
        put(v.name.clone(), Decl::Value(&v.ty))?;
    }
    for ns in &api.namespaces {
        put(ns.name.clone(), Decl::Table)?;
        for m in &ns.members {
            let item = match m {
                Member::Function(f) => Decl::Call(f),
                Member::Field(f) => Decl::Value(&f.ty),
            };
            put(format!("{}.{}", ns.name, m.name()), item)?;
        }
    }
    // A type and its constructor table can coexist, even with identically named members (Material.pbr).
    for c in &api.classes {
        put(format!("type {}", c.name), Decl::Class)?;
        for f in &c.fields {
            put(format!("type {}.{}", c.name, f.name), Decl::Value(&f.ty))?;
        }
        for f in &c.methods {
            put(format!("{}:{}", c.name, f.name), Decl::Call(f))?;
        }
    }
    // The registry strips the export marker. Losing it hides the alias from game scripts.
    let private: BTreeSet<_> = src.lines().filter_map(|s| Some(s.strip_prefix("type ")?.split_once('=')?.0.trim())).collect();
    for a in &api.aliases {
        let name = format!("type {}", a.name);
        if private.contains(a.name.as_str()) {
            put(name, Decl::Private(&a.def))?;
        } else if let Some(fields) = a.fields() {
            put(name.clone(), Decl::Record)?;
            for f in fields {
                put(format!("{name}.{}", f.name), Decl::Key(&f.ty))?;
            }
        } else {
            put(name, Decl::Alias(&a.def))?;
        }
    }
    Ok(out)
}

enum Verdict {
    Same,
    Added(&'static str),
    Breaking(&'static str),
    Review(&'static str),
}

use Verdict::*;

fn variadic(p: &Param) -> bool {
    p.name == "..." || p.ty.starts_with("...")
}

fn primitive(ty: &str) -> bool {
    matches!(ty, "number" | "boolean" | "string" | "vector" | "buffer" | "thread")
}

fn different_primitives(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('?');
    let b = b.trim_end_matches('?');
    a != b && primitive(a) && primitive(b)
}

// Only recognize a direct T -> T? widening. For example, () -> T? is not an optional callback.
fn widened(from: &str, to: &str) -> bool {
    to.strip_suffix('?') == Some(from) && from.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn signature(old: &Function, new: &Function) -> Verdict {
    if old.params.len() > new.params.len() && !new.params.iter().any(variadic) {
        return Breaking("parameter removed");
    }
    if old.ret != new.ret && (new.ret == "()" || widened(&old.ret, &new.ret) || different_primitives(&old.ret, &new.ret)) {
        return Breaking("incompatible return type");
    }
    let mut review = old.generics != new.generics || old.ret != new.ret;
    let mut extension = None;
    for (a, b) in old.params.iter().zip(&new.params) {
        // Positional labels can be renamed, but a surviving label at a different index may signal reordering.
        if a.name != b.name && !a.name.is_empty() && new.params.iter().any(|other| other.name == a.name) {
            review = true;
        }
        if variadic(a) != variadic(b) {
            review = true;
        } else if a.ty != b.ty {
            if widened(&b.ty, &a.ty) || different_primitives(&a.ty, &b.ty) {
                return Breaking("incompatible parameter type");
            }
            if widened(&a.ty, &b.ty) {
                extension = Some("optional parameters");
            } else if a.ty == "(...any) -> any" && b.ty == "(...any) -> ...any" {
                // In parameter position, the API now accepts handlers that omit a return.
                // Keep all other callback and return-pack changes under review.
                extension = Some("callback can return zero or more values");
            } else if a.ty == "(...any) -> ...any" && b.ty == "(...any) -> any" {
                return Breaking("callback must return a value");
            } else {
                review = true;
            }
        }
    }
    if old.params.len() != new.params.len() {
        extension = Some("optional parameters");
        if old.params.iter().any(variadic) || new.params.iter().any(variadic) {
            review = true;
        } else {
            for p in &new.params[old.params.len()..] {
                if p.ty.contains("->") || (!p.optional && p.ty.contains('|')) {
                    review = true;
                } else if !p.optional {
                    return Breaking("required parameter added");
                }
            }
        }
    }
    if review {
        Review("signature changed")
    } else if let Some(reason) = extension {
        Added(reason)
    } else {
        Same
    }
}

fn classify(old: Decl<'_>, new: Decl<'_>) -> Verdict {
    use Decl::*;
    match (old, new) {
        (Call(a), Call(b)) => signature(a, b),
        (Class, Class) | (Table, Table) | (Record, Record) => Same,
        (Value(a), Value(b)) | (Key(a), Key(b)) | (Alias(a), Alias(b)) | (Private(a), Private(b)) if a == b => Same,
        // Unlike an optional argument, a nullable read breaks existing strict assignments.
        // Keep aliases and callbacks under review: their types may already include nil.
        (Value(a), Value(b)) | (Key(a), Key(b)) if primitive(a) && widened(a, b) => Breaking("read may now return nil"),
        (Value(a), Value(b)) | (Key(a), Key(b)) | (Alias(a), Alias(b)) if different_primitives(a, b) => Breaking("incompatible type"),
        (_, Private(_)) if !matches!(old, Private(_)) => Breaking("type no longer exported"),
        (Private(_), _) | (Value(_), Value(_)) | (Key(_), Key(_)) | (Alias(_) | Record, Alias(_) | Record) => Review("type changed"),
        _ => Breaking("declaration kind changed"),
    }
}

/// Compare an explicitly selected baseline against the candidate (normally `crate::D_LUAU`).
/// Ignores docs and simple parameter renames. Changes are sorted by qualified name.
pub fn compare(baseline: &str, candidate: &str) -> Result<Report, String> {
    let baseline = baseline.trim_start_matches('\u{feff}');
    let candidate = candidate.trim_start_matches('\u{feff}');
    let old = parse(baseline).map_err(|e| format!("baseline: {e}"))?;
    let new = parse(candidate).map_err(|e| format!("candidate: {e}"))?;
    let old = index(&old, baseline)?;
    let new = index(&new, candidate)?;
    if old.values().all(|item| matches!(item, Decl::Private(_))) {
        return Err("baseline has no public declarations".into());
    }
    let mut report = Report::default();
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let before = old.get(name).copied();
        let after = new.get(name).copied();
        let verdict = match (before, after) {
            (Some(a), Some(b)) => classify(a, b),
            (Some(Decl::Private(_)), None) => Review("private dependency removed"),
            (Some(_), None) => Breaking("removed"),
            (None, Some(Decl::Key(ty)))
                if (!ty.ends_with('?') || ty.contains("->")) && name.split_once('.').is_some_and(|(owner, _)| old.contains_key(owner)) =>
            {
                Review("potentially required record key added")
            }
            (None, Some(_)) => Added("new declaration"),
            (None, None) => unreachable!(),
        };
        let (group, reason) = match verdict {
            Same => continue,
            Added(why) => (&mut report.added, why),
            Breaking(why) => (&mut report.breaking, why),
            Review(why) => (&mut report.review, why),
        };
        group.push(Change { name: name.clone(), reason, before: before.map(Decl::describe), after: after.map(Decl::describe) });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::compare;

    #[test]
    fn optional_reads_break_strict_callers_but_optional_arguments_do_not() {
        let old = "declare extern type Object with\n mass: number\n layer: string\nend\n\
                   export type Settings = { enabled: boolean }\n\
                   declare function move(distance: number): ()";
        let new = old.replace(": number", ": number?").replace(": string", ": string?").replace(": boolean", ": boolean?");
        let report = compare(old, &new).unwrap();
        let broken: Vec<_> = report.breaking.iter().map(|change| change.name.as_str()).collect();
        assert_eq!(broken, ["type Object.layer", "type Object.mass", "type Settings.enabled"]);
        assert_eq!(report.added[0].name, "move");
        assert!(report.review.is_empty() && !report.ok());
    }

    #[test]
    fn allowing_handlers_without_a_return_preserves_value_returning_handlers() {
        let old = "declare function on(name: string, fn: (...any) -> any): Listener";
        let new = "declare function on(name: string, fn: (...any) -> ...any): Listener";
        let diff = compare(old, new).unwrap();
        assert!(diff.ok() && diff.added.len() == 1, "{diff:?}");
        assert_eq!(compare(new, old).unwrap().breaking.len(), 1);
        assert_eq!(compare(old, &new.replace("...any) ->", "string) ->")).unwrap().review.len(), 1);
    }

    #[test]
    fn additions_do_not_hide_breaks_or_unclassified_changes() {
        let old = "declare extern type Hero with\n function move(self, dx: number): ()\nend\n\
                   declare Hero: {\n move: (name: string) -> Hero,\n}\n\
                   export type Options = { speed: number }\n";
        let extended = old.replace("dx: number", "x: number, y: number?").replace("speed: number", "speed: number, color: Color?")
            + "declare function jump(): ()\n";
        let diff = compare(old, &extended).unwrap();
        assert!(diff.ok(), "{diff:?}");
        assert_eq!(diff.added.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Hero:move", "jump", "type Options.color"]);

        let changed = extended.replace("y: number?", "y: number").replace("name: string", "name: string?");
        let diff = compare(&extended, &changed).unwrap();
        assert!(!diff.ok());
        assert_eq!(diff.breaking[0].name, "Hero:move");
        assert_eq!(diff.added[0].name, "Hero.move");
        assert_eq!(compare(&extended, old).unwrap().breaking.len(), 3);

        let review = old.replace("-> Hero", "-> Actor");
        let diff = compare(old, &review).unwrap();
        assert!(!diff.ok() && diff.breaking.is_empty());
        assert_eq!(diff.review[0].name, "Hero.move");
        assert!(compare("-- docs only", old).is_err());
        assert!(compare("declare function broken(", old).is_err());
        assert!(compare(&old.repeat(2), old).is_err());
    }

    #[test]
    fn ambiguous_callbacks_and_variadics_are_not_silent_extensions() {
        let baseline = "declare function send(x: number): string";
        for params in ["x: string", "x: number, tag: string"] {
            let diff = compare(baseline, &baseline.replace("x: number", params)).unwrap();
            assert_eq!(diff.breaking.len(), 1);
        }
        for params in ["x: number, cb: () -> string?", "...: number"] {
            let diff = compare(baseline, &baseline.replace("x: number", params)).unwrap();
            assert_eq!(diff.review.len(), 1);
        }
        assert!(!compare("export type IDs = { number }", "type IDs = { number }").unwrap().ok());
    }
}

//! Generated outputs: the API index, llms.txt, search.

use std::fmt::Write as _;

use serde::Serialize;

use crate::{Api, Function, Member};

pub(crate) fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// `docs/API_REFERENCE.md`: every global, table, class, type and value by name, with the page that describes it.
pub fn markdown(api: &Api, version: &str) -> String {
    crate::guide::reference_index(api, version)
}

/// `llms.txt`: the index an LLM reads first (https://llmstxt.org).
pub fn llms_txt(version: &str) -> String {
    crate::guide::llms_txt(version)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Function,
    Method,
    Field,
    Table,
    Class,
    Type,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub kind: Kind,
    pub name: String,
    pub signature: String,
    pub doc: String,
    pub score: u32,
}

impl Hit {
    /// Spell a member as it appears in the registry, including quoted keys such as `ParticleSpec["local"]`.
    pub fn qualified_name(owner: &str, name: &str) -> String {
        if owner.is_empty() {
            name.to_string()
        } else if name.starts_with('[') {
            format!("{owner}{name}")
        } else {
            format!("{owner}.{name}")
        }
    }
}

// Only instance methods accept the colon spelling. The canonical JSON name remains Class.member.
fn exact(kind: Kind, full: &str, query: &str) -> bool {
    if let (Kind::Method, Some((class, method)), Some((owner, name))) = (kind, full.split_once('.'), query.split_once(':')) {
        return class.eq_ignore_ascii_case(owner) && method.eq_ignore_ascii_case(name);
    }
    full.eq_ignore_ascii_case(query)
}

impl Api {
    /// Exact declaration lookup and all of its members, in declaration order. A table and a class
    /// can share a name (e.g. Model), and their members can also share names (e.g. Material.pbr).
    pub fn show(&self, query: &str) -> (Vec<Hit>, Vec<Hit>) {
        let wanted = query.trim();
        let mut items = Vec::new();
        let mut members = Vec::new();
        let mut shorthand = Vec::new();
        visit(self, |kind, name, owner, signature, doc| {
            let full = Hit::qualified_name(owner, name);
            let out = if exact(kind, &full, wanted) {
                &mut items
            } else if !owner.is_empty() && owner.eq_ignore_ascii_case(wanted) {
                &mut members
            } else if !owner.is_empty() && name == wanted {
                &mut shorthand
            } else {
                return;
            };
            out.push(Hit { kind, name: full, signature, doc: doc.to_string(), score: 100_000 });
        });
        items.extend(shorthand);
        (items, members)
    }
}

/// Words a question is made of that say nothing about the API ("how do I get the distance between two objects").
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "of", "to", "in", "on", "at", "by", "for", "with", "from", "and", "or", "is", "are", "be", "how", "do", "does", "i",
    "my", "me", "what", "which", "when", "can", "get", "set", "make", "use", "using", "between", "into", "it", "its", "this", "that",
    "two", "some", "any",
];

/// The stem a word is matched by: "objects" finds `Object`, "touching" finds `touch`, "collides" finds `collide`.
fn stem(word: &str) -> &str {
    for suffix in ["ing", "es", "ed", "s"] {
        if let Some(stem) = word.strip_suffix(suffix)
            && stem.len() >= 3
        {
            return stem;
        }
    }
    word
}

/// How well one API item matches the words of a query. A phrase does not need every word: an item scores when at
/// least half of the words hit it (an agent asks "distance between objects overlap touch", not one exact name), and
/// one that matches more words ranks above one that matches fewer.
fn score(query: &[String], name: &str, owner: &str, doc: &str) -> u32 {
    let name_l = name.to_lowercase();
    let owner_l = owner.to_lowercase();
    let doc_l = doc.to_lowercase();
    let mut total = 0;
    let mut matched: u32 = 0;
    let mut exact = false;
    for q in query {
        let st = stem(q);
        let s = if name_l == *q {
            exact = true;
            200
        } else if name_l.starts_with(q.as_str()) || name_l.starts_with(st) {
            60
        } else if name_l.contains(st) {
            40
        } else if owner_l == *q || owner_l.starts_with(st) {
            30
        } else if doc_l.contains(st) {
            10
        } else {
            0
        };
        if s > 0 {
            matched += 1;
            total += s;
        }
    }
    // An item named exactly like one of the words always counts ("... overlap touch" finds `physics.overlap`).
    if matched == 0 || (!exact && (matched as usize) * 2 < query.len()) {
        return 0;
    }
    total + 50 * matched
}

/// Words of `query` (any case) against names, owners and doc comments. Best hits first.
pub fn search(api: &Api, query: &str, limit: usize) -> Vec<Hit> {
    let all: Vec<String> =
        query.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    // Stop words only count when the query is nothing else ("get" alone still finds `get`).
    let meaningful: Vec<String> = all.iter().filter(|w| !STOP_WORDS.contains(&w.as_str())).cloned().collect();
    let words = if meaningful.is_empty() { all } else { meaningful };
    if words.is_empty() {
        return Vec::new();
    }
    let aliases: &[&str] = match words.join(" ").as_str() {
        "pathfinding" | "path finding" | "find path" => &["nav.path", "nav.bake"],
        "jump" | "jumping" => &["Object.impulse", "Object.velocity"],
        "capsule" | "capsule collider" => &["BodySpec", "physics.sweep", "physics.overlap"],
        "rotate towards" | "rotate toward" => &["Object.look_at", "Camera.look_at"],
        "health bar" | "progress bar" => &["ui.progress"],
        _ => &[],
    };
    // A query that spells a name out (`Object.on`, `trail.of`) returns that item even when a word of it is a stop
    // word: stripping "on"/"of" left only the owner, so the member tied with every sibling and fell off the limit. `spark api show Object` missed `object:on`, and `show Object.on` said it was not in the API.
    let wanted = query.trim();
    let mut hits = Vec::new();
    visit(api, |kind, name, owner, sig, doc| {
        let full = Hit::qualified_name(owner, name);
        let s = if exact(kind, &full, wanted) {
            100_000
        } else if owner.eq_ignore_ascii_case(wanted) {
            // An exact namespace search is a request to discover its API.
            // Keep the author's declaration order rather than losing common
            // entry points past the alphabetical cutoff.
            5_000
        } else {
            score(&words, name, owner, doc)
        };
        let s = aliases.iter().position(|alias| *alias == full).map_or(s, |index| 10_000 + (aliases.len() - index) as u32);
        if s > 0 {
            hits.push(Hit { kind, name: full, signature: sig, doc: doc.to_string(), score: s });
        }
    });
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    hits.truncate(limit);
    hits
}

/// One source of signatures for fuzzy search and exact lookup. Never truncate an owner's member list.
fn visit(api: &Api, mut push: impl FnMut(Kind, &str, &str, String, &str)) {
    let fsig = |f: &Function, p: &str| f.signature(p);
    for f in &api.functions {
        push(Kind::Function, &f.name, "", fsig(f, ""), &f.doc);
    }
    for ns in &api.namespaces {
        push(Kind::Table, &ns.name, "", format!("{} (table)", ns.name), &ns.doc);
        for m in &ns.members {
            match m {
                Member::Function(f) => push(Kind::Function, &f.name, &ns.name, fsig(f, &format!("{}.", ns.name)), &f.doc),
                Member::Field(f) => push(Kind::Field, &f.name, &ns.name, format!("{}.{}: {}", ns.name, f.name, f.ty), &f.doc),
            }
        }
    }
    for c in &api.classes {
        push(Kind::Class, &c.name, "", format!("{} (class)", c.name), &c.doc);
        let var = lower_first(&c.name);
        for f in &c.fields {
            push(Kind::Field, &f.name, &c.name, format!("{var}.{}: {}", f.name, f.ty), &f.doc);
        }
        for m in &c.methods {
            push(Kind::Method, &m.name, &c.name, fsig(m, &format!("{var}:")), &m.doc);
        }
    }
    for t in &api.aliases {
        let mut doc = t.doc.clone();
        if let Some(fields) = &t.fields {
            for f in fields {
                // Expose individual record keys as well as the complete type. Keep the field's own
                // defaults, units and optionality instead of guessing them from the table's prose.
                push(Kind::Field, &f.name, &t.name, format!("{}: {}", Hit::qualified_name(&t.name, &f.name), f.ty), &f.doc);
                if !doc.is_empty() {
                    doc.push('\n');
                }
                let _ = write!(doc, "- `{}`: `{}`", f.name, f.ty);
                if !f.doc.is_empty() {
                    doc.push_str(" - ");
                    doc.push_str(&f.doc.replace('\n', " "));
                }
            }
        }
        push(Kind::Type, &t.name, "", format!("type {} = {}", t.name, t.def), &doc);
    }
    for v in &api.values {
        push(Kind::Field, &v.name, "", format!("{}: {}", v.name, v.ty), &v.doc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phrase_finds_items_that_match_most_of_its_words() {
        let api = crate::api();
        let names = |q: &str| search(&api, q, 10).into_iter().map(|h| h.name).collect::<Vec<_>>();
        // From an agent building a game in the editor: no API item contains "between" or "touch", and that used to
        // return nothing at all.
        let hits = names("distance between objects overlap touch");
        assert!(hits.iter().any(|n| n == "physics.overlap"), "{hits:?}");
        let hits = names("how do I detect objects touching");
        assert!(!hits.is_empty(), "a question still finds something: {hits:?}");
        // A one-word query still puts the items named exactly like it on top (`raycast`, `physics.raycast`, ...).
        let top: Vec<String> = names("raycast").into_iter().take(3).collect();
        assert!(top.iter().any(|n| n == "raycast"), "{top:?}");
    }

    #[test]
    fn search_finds_gameplay_terms() {
        let api = crate::api();
        for (query, expected) in [
            ("Path Finding", "nav.path"),
            ("jump", "Object.impulse"),
            ("capsule", "BodySpec"),
            ("rotate towards", "Object.look_at"),
            ("health bar", "ui.progress"),
            ("Object rotate_y", "Object.rotate_y"),
        ] {
            assert_eq!(search(&api, query, 1).first().map(|hit| hit.name.as_str()), Some(expected), "{query}");
        }
    }

    #[test]
    fn search_finds_by_name_owner_and_doc() {
        let api = crate::api();
        let h = search(&api, "spawn", 5);
        assert_eq!(h[0].name, "spawn");
        let h = search(&api, "rotate_y", 3);
        assert!(h[0].name.ends_with("rotate_y"), "{h:?}");
        // The exact spelling wins even when one word is a stop word ("on", "of", "set").
        for name in ["Object.on", "trail.of", "Object.position", "SpawnProps.body", "SkySpec.clouds", "ParticleSpec[\"local\"]"] {
            assert_eq!(search(&api, name, 1).first().map(|h| h.name.as_str()), Some(name), "{name}");
        }
        assert_eq!(search(&api, "object:on", 1)[0].name, "Object.on");
        let h = search(&api, "gravity", 10);
        assert!(!h.is_empty());
        assert!(search(&api, "zzzzqqqq", 5).is_empty());
        assert!(search(&api, "   ", 5).is_empty());
    }

    #[test]
    fn reference_index_lists_everything() {
        let api = crate::api();
        let md = markdown(&api, "0.0.0");
        assert!(md.starts_with("# Spark Luau API reference"));
        for f in &api.functions {
            assert!(md.contains(&format!("`{}", f.name)), "{}", f.name);
        }
        for n in &api.namespaces {
            assert!(md.contains(&format!("`{}` (table)", n.name)), "{}", n.name);
        }
        for c in &api.classes {
            assert!(md.contains(&format!("`{}` (class)", c.name)), "{}", c.name);
        }
        for a in &api.aliases {
            assert!(md.contains(&format!("`{}` (type)", a.name)), "{}", a.name);
        }
        assert!(md.contains("`camera: Camera` (value)"));
    }
}

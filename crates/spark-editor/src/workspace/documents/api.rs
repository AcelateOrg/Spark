//! Direct consumer of the same declarations, signatures and guide routing as
//! spark api. The immutable catalog is built once, never once per frame.
use std::{collections::BTreeMap, sync::OnceLock};

use spark_api::{Function, Member, page_of};

pub(super) struct Entry {
    pub signature: String,
    pub doc: String,
    pub page: Option<&'static str>,
}

type Catalog = BTreeMap<String, Entry>;

fn add_function(out: &mut Catalog, prefix: &str, function: Function, page: Option<&'static str>) {
    let name = format!("{prefix}{}", function.name);
    out.insert(name, Entry { signature: function.signature(prefix), doc: function.doc, page });
}

fn add_field(out: &mut Catalog, name: String, ty: &str, doc: String, page: Option<&'static str>) {
    let signature = format!("{name}: {ty}");
    out.insert(name, Entry { signature, doc, page });
}

fn load() -> Catalog {
    let registry = spark_api::api();
    let mut out = Catalog::new();
    for function in registry.functions {
        let page = page_of("fn", &function.name);
        add_function(&mut out, "", function, page);
    }
    for ns in registry.namespaces {
        let page = page_of("table", &ns.name);
        let prefix = format!("{}.", ns.name);
        out.insert(ns.name.clone(), Entry { signature: ns.name, doc: ns.doc, page });
        for member in ns.members {
            match member {
                Member::Function(f) => add_function(&mut out, &prefix, f, page),
                Member::Field(f) => add_field(&mut out, format!("{prefix}{}", f.name), &f.ty, f.doc, page),
            }
        }
    }
    for class in registry.classes {
        let page = page_of("class", &class.name);
        let methods = format!("{}:", class.name);
        for method in class.methods {
            add_function(&mut out, &methods, method, page);
        }
        for f in class.fields {
            add_field(&mut out, format!("{}.{}", class.name, f.name), &f.ty, f.doc, page);
        }
    }
    for value in registry.values {
        let page = page_of("value", &value.name);
        add_field(&mut out, value.name, &value.ty, value.doc, page);
    }
    out
}

pub(super) fn catalog() -> &'static Catalog {
    static DATA: OnceLock<Catalog> = OnceLock::new();
    DATA.get_or_init(load)
}

/// The generated sheets spell a class receiver in lower camel case. Only
/// match an entire name, so e.g. find does not jump to find_all.
pub(super) fn guide_line(source: &str, name: &str) -> u32 {
    let mut heading = None;
    for (i, line) in source.lines().enumerate() {
        let n = (i + 1) as u32;
        if let Some(title) = line.strip_prefix("### ") {
            let item = title.split(' ').next().unwrap_or("").trim_matches('`');
            if item == name && (heading.is_none() || title.ends_with("(table)")) {
                heading = Some(n);
            }
        }
        if let Some((word, _)) = line.split_once(['(', '<'])
            && word.eq_ignore_ascii_case(name)
        {
            return n;
        }
        if let Some((field, _)) = line.split_once(": ")
            && field.eq_ignore_ascii_case(name)
        {
            return n;
        }
    }
    heading.unwrap_or(1)
}

/// Known receivers only. A custom hero:move() is not necessarily Object:move().
pub(super) fn canonical(word: &str) -> String {
    if let Some(tail) = word.strip_prefix("self.object").filter(|s| s.starts_with([':', '.'])) {
        format!("Object{tail}")
    } else if let Some(tail) = word.strip_prefix("camera").filter(|s| s.starts_with([':', '.'])) {
        format!("Camera{tail}")
    } else {
        word.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_matches_the_editor_runtime_without_guessing_receiver_types() {
        let api = catalog();
        assert_eq!(api["Mesh.cube"].signature, "Mesh.cube(size: number?) -> Mesh");
        assert_eq!(api["Mesh.cube"].page, Some("rendering"));
        assert_eq!(api["find"].page, Some("objects"));
        assert_eq!(guide_line("find_all(name: string)\nfind(name: string)", "find"), 2);
        assert_eq!(guide_line("# Object\nobject:forward()", "Object:forward"), 2);
        assert_eq!(api["find"].signature, "find(name: string) -> Object?");
        assert!(api.contains_key(&canonical("self.object:rotate_y")));
        assert!(api.contains_key(&canonical("camera.position")));
        assert!(!api.contains_key(&canonical("hero:rotate_y")));
    }
}

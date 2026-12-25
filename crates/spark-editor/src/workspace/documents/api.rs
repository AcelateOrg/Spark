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

/// The names a script can use: the API of games, or the one of editor extensions.
pub(super) struct Api {
    pub catalog: Catalog,
    editor: bool,
}

/// `editor`: for an extension of the editor.
pub(super) fn of(editor: bool) -> &'static Api {
    static GAME: OnceLock<Api> = OnceLock::new();
    static EDITOR: OnceLock<Api> = OnceLock::new();
    if editor {
        EDITOR.get_or_init(|| {
            let mut catalog = load(spark_api::editor_api());
            for entry in catalog.values_mut() {
                entry.page = Some("editor-extensions");
            }
            // The values that both kinds of scripts have.
            let shared = ["vec3", "length", "normalize", "dot", "cross", "distance", "lerp", "Quat", "Color"];
            catalog.extend(
                load(spark_api::api())
                    .into_iter()
                    .filter(|(name, _)| name.split(['.', ':']).next().is_some_and(|first| shared.contains(&first))),
            );
            Api { catalog, editor }
        })
    } else {
        GAME.get_or_init(|| Api { catalog: load(spark_api::api()), editor })
    }
}

impl Api {
    pub fn get(&self, word: &str) -> Option<(&str, &Entry)> {
        self.catalog.get_key_value(&self.canonical(word)).map(|(name, entry)| (name.as_str(), entry))
    }

    /// The name in the catalog for a known receiver only. A custom hero:move() is not necessarily Object:move().
    pub fn canonical(&self, word: &str) -> String {
        const GAME: &[(&str, &str)] = &[("self.object", "Object"), ("camera", "Camera")];
        // The names of the arguments in the guide and in the template.
        const EDITOR: &[(&str, &str)] = &[
            ("editor.scene", "EditorScene"),
            ("scene", "EditorScene"),
            ("ui", "EditorUi"),
            ("draw", "EditorDraw"),
            ("canvas", "EditorCanvas"),
            ("node", "EditorNode"),
        ];
        let known = if self.editor { EDITOR } else { GAME };
        for (receiver, class) in known {
            if let Some(tail) = word.strip_prefix(receiver).filter(|s| s.starts_with([':', '.'])) {
                return format!("{class}{tail}");
            }
        }
        word.to_owned()
    }
}

fn load(registry: spark_api::Api) -> Catalog {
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

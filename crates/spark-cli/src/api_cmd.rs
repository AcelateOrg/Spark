//! `spark api search <words> | show <name> | list | compat <baseline>` - look up or compare Luau declarations.

use serde_json::{Value, json};

use crate::util::*;

/// Keep CLI and MCP lookups tied to the same versioned guide pages as spark docs.
fn guide(hit: &spark_api::Hit) -> Option<String> {
    use spark_api::{Kind, page_of};
    let page = if let Some((owner, _)) = hit.name.split_once('.') {
        page_of("table", owner).or_else(|| page_of("class", owner))
    } else {
        let kind = match hit.kind {
            Kind::Class => "class",
            Kind::Table => "table",
            Kind::Field => "value",
            Kind::Function | Kind::Method => "fn",
            Kind::Type => "type",
        };
        page_of(kind, &hit.name)
    };
    page.map(|id| format!("docs/api/{id}.md"))
}

fn documented(hits: &[spark_api::Hit]) -> Vec<Value> {
    hits.iter()
        .map(|hit| {
            let mut item = json!(hit);
            if let Some(path) = guide(hit) {
                item["guide"] = Value::String(path);
            }
            item
        })
        .collect()
}

const USAGE: &str = "usage: spark api search <words...> [--limit N] [--json]\n       spark api show <name> [--json]     (name: spawn, Mesh.cube, Object.rotate_x, ...)\n       spark api list [--json]            (every global function, table and class)\n       spark api compat <approved/spark.d.luau> [--json]";

/// In-process JSON execution for `spark api search`. Returns `(json_envelope, exit_code)`.
pub fn search_json(query: &str, limit: usize) -> (Value, i32) {
    let api = spark_api::api();
    let hits = spark_api::search(&api, query, limit.clamp(1, 100));
    if hits.is_empty() {
        (
            json!({ "command": "api search", "ok": false, "exit_code": EXIT_FAILED, "code": CLI_USAGE_CODE, "error": format!("no match for '{query}'"), "query": query, "hits": [] }),
            EXIT_FAILED,
        )
    } else {
        (json!({ "command": "api search", "ok": true, "query": query, "hits": documented(&hits) }), EXIT_OK)
    }
}

/// In-process JSON execution for `spark api show`. Returns `(json_envelope, exit_code)`.
pub fn show_json(name: &str) -> (Value, i32) {
    let api = spark_api::api();
    let hits = exact_hits(&api, name);
    if hits.is_empty() {
        let closest = suggestions(&api, name, 5);
        return (
            json!({ "command": "api show", "ok": false, "exit_code": EXIT_FAILED, "code": crate::util::CLI_USAGE_CODE, "error": format!("'{name}' is not in the API"), "suggestions": closest }),
            EXIT_FAILED,
        );
    }
    let members = members(&api, name);
    (json!({ "command": "api show", "ok": true, "items": documented(&hits), "members": documented(&members) }), EXIT_OK)
}

pub fn run(mut args: Vec<String>) -> i32 {
    let json = take_flag(&mut args, "--json");
    if let [cmd, rest @ ..] = args.as_slice()
        && cmd == "compat"
    {
        return compat(rest, json);
    }
    let limit = match take_value(&mut args, "--limit") {
        Ok(Some(n)) => match n.parse::<usize>() {
            Ok(n @ 1..=100) => n,
            _ => return usage(json, "--limit must be an integer from 1 to 100"),
        },
        Ok(None) => 8,
        Err(e) => return usage(json, &e),
    };
    let api = spark_api::api();
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => return usage(json, "missing subcommand"),
    };
    match cmd {
        "search" => {
            if rest.is_empty() {
                return usage(json, "search needs a word");
            }
            let query = rest.join(" ");
            let (body, code) = search_json(&query, limit);
            if json {
                print_json(&body);
            } else if code != EXIT_OK {
                println!("no match for '{query}' (try one word, e.g. `spark api search gravity`)");
            } else {
                for h in spark_api::search(&api, &query, limit) {
                    println!("{}\n    {}", h.signature, if h.doc.is_empty() { "-" } else { &h.doc });
                }
            }
            code
        }
        "show" => {
            let Some(name) = rest.first() else { return usage(json, "show needs a name") };
            let (body, code) = show_json(name);
            if json {
                print_json(&body);
                return code;
            }
            let hits = exact_hits(&api, name);
            if hits.is_empty() {
                let closest = suggestions(&api, name, 5);
                if closest.is_empty() {
                    eprintln!("spark api: '{name}' is not in the API (try `spark api search <word>`)");
                } else {
                    eprintln!("spark api: '{name}' is not in the API; closest: {}", closest.join(", "));
                }
                return EXIT_FAILED;
            }
            let members = members(&api, name);
            for h in hits {
                println!("{}\n    {}", h.signature, h.doc);
                if let Some(path) = guide(&h) {
                    println!("    {path}");
                }
            }
            if !members.is_empty() {
                println!("members ({}; `spark api show {name}.<member>` for one in full):", members.len());
                for m in &members {
                    if m.doc.is_empty() {
                        println!("  {}", m.signature);
                    } else {
                        let first_line = m.doc.lines().next().unwrap_or("").trim();
                        println!("  {}  -- {first_line}", m.signature);
                    }
                }
            }
            EXIT_OK
        }
        "list" => {
            if json {
                print_json(&json!({ "command": "api list", "ok": true, "api": api }));
            } else {
                println!("functions: {}", api.functions.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", "));
                println!("tables:    {}", api.namespaces.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", "));
                println!("classes:   {}", api.classes.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", "));
            }
            EXIT_OK
        }
        other => usage(json, &format!("unknown subcommand '{other}'")),
    }
}

fn compat(args: &[String], json: bool) -> i32 {
    let invalid = |msg: &str| {
        if json {
            print_json(&json_error("api compat", msg));
        } else {
            eprintln!("spark api compat: {msg}");
        }
        EXIT_USAGE
    };
    let [path] = args else { return invalid("expected one baseline: spark api compat approved/spark.d.luau [--json]") };
    if path.starts_with('-') {
        return invalid(&format!("unexpected option: {path}"));
    }
    let baseline = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => return invalid(&format!("cannot read {path}: {e}")),
    };
    let report = match spark_api::compat::compare(&baseline, spark_api::D_LUAU) {
        Ok(report) => report,
        Err(e) => return invalid(&format!("{path}: {e}")),
    };
    let code = if report.ok() { EXIT_OK } else { EXIT_FAILED };
    let scope = "Spark Luau declarations only; not a type check or a runtime test";
    if json {
        print_json(&json!({
            "command": "api compat", "ok": report.ok(), "exit_code": code,
            "baseline": path, "version": env!("CARGO_PKG_VERSION"), "scope": scope,
            "added": report.added, "breaking": report.breaking, "review": report.review,
        }));
    } else {
        println!("{path} -> Spark {} ({scope})", env!("CARGO_PKG_VERSION"));
        for (label, changes) in [("breaking", &report.breaking), ("review", &report.review), ("added", &report.added)] {
            println!("{label}: {}", changes.len());
            for change in changes {
                let before = change.before.as_deref().unwrap_or("-");
                let after = change.after.as_deref().unwrap_or("-");
                println!("  {}: {} ({before} => {after})", change.name, change.reason);
            }
        }
    }
    code
}

fn usage(json: bool, msg: &str) -> i32 {
    if json {
        print_json(&json_error("api", msg));
    } else {
        eprintln!("spark api: {msg}\n{USAGE}");
    }
    EXIT_USAGE
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Exact matches for `spark api show <name>`, checking namespaces/classes directly so tables are never truncated.
fn exact_hits(api: &spark_api::Api, name: &str) -> Vec<spark_api::Hit> {
    let mut hits = Vec::new();
    for ns in &api.namespaces {
        if ns.name.eq_ignore_ascii_case(name) {
            hits.push(spark_api::Hit {
                kind: spark_api::Kind::Table,
                name: ns.name.clone(),
                signature: format!("{} (table)", ns.name),
                doc: ns.doc.clone(),
                score: 100_000,
            });
        }
    }
    for c in &api.classes {
        if c.name.eq_ignore_ascii_case(name) {
            hits.push(spark_api::Hit {
                kind: spark_api::Kind::Class,
                name: c.name.clone(),
                signature: format!("{} (class)", c.name),
                doc: c.doc.clone(),
                score: 100_000,
            });
        }
    }
    let suffix = format!(".{name}");
    for h in spark_api::search(api, name, 50) {
        if (h.name.eq_ignore_ascii_case(name) || h.name.ends_with(&suffix)) && !hits.iter().any(|x| x.name == h.name) {
            hits.push(h);
        }
    }
    hits
}

/// Every full name `spark api show` resolves: globals, `Table.member`, `Class.member` and member of a type alias.
fn api_names(api: &spark_api::Api) -> Vec<String> {
    let mut names: Vec<String> = api.functions.iter().map(|f| f.name.clone()).collect();
    for ns in &api.namespaces {
        names.push(ns.name.clone());
        names.extend(ns.members.iter().map(|m| format!("{}.{}", ns.name, m.name())));
    }
    for class in &api.classes {
        names.push(class.name.clone());
        names.extend(class.fields.iter().map(|f| format!("{}.{}", class.name, f.name)));
        names.extend(class.methods.iter().map(|m| format!("{}.{}", class.name, m.name)));
    }
    for alias in &api.aliases {
        names.push(alias.name.clone());
        names.extend(alias.fields.iter().flatten().map(|f| format!("{}.{}", alias.name, f.name)));
    }
    names.extend(api.values.iter().map(|v| v.name.clone()));
    names
}

/// Complete list of fields and methods of class or table `name` (case-insensitive), with exact signatures.
fn members(api: &spark_api::Api, name: &str) -> Vec<spark_api::Hit> {
    let mut out = Vec::new();
    if let Some(ns) = api.namespaces.iter().find(|n| n.name.eq_ignore_ascii_case(name)) {
        let prefix = format!("{}.", ns.name);
        for m in &ns.members {
            match m {
                spark_api::Member::Field(f) => out.push(spark_api::Hit {
                    kind: spark_api::Kind::Field,
                    name: format!("{prefix}{}", f.name),
                    signature: format!("{prefix}{}: {}", f.name, f.ty),
                    doc: f.doc.clone(),
                    score: 100_000,
                }),
                spark_api::Member::Function(f) => out.push(spark_api::Hit {
                    kind: spark_api::Kind::Function,
                    name: format!("{prefix}{}", f.name),
                    signature: f.signature(&prefix),
                    doc: f.doc.clone(),
                    score: 100_000,
                }),
            }
        }
        return out;
    }
    if let Some(c) = api.classes.iter().find(|c| c.name.eq_ignore_ascii_case(name)) {
        let var = lower_first(&c.name);
        for f in &c.fields {
            out.push(spark_api::Hit {
                kind: spark_api::Kind::Field,
                name: format!("{}.{}", c.name, f.name),
                signature: format!("{var}.{}: {}", f.name, f.ty),
                doc: f.doc.clone(),
                score: 100_000,
            });
        }
        for m in &c.methods {
            out.push(spark_api::Hit {
                kind: spark_api::Kind::Method,
                name: format!("{}.{}", c.name, m.name),
                signature: m.signature(&format!("{var}:")),
                doc: m.doc.clone(),
                score: 100_000,
            });
        }
    }
    out
}

/// Did-you-mean for an API name: the closest full name first (`Mesh.cubee` -> `Mesh.cube`), then search hits.
fn suggestions(api: &spark_api::Api, name: &str, limit: usize) -> Vec<String> {
    let names = api_names(api);
    let mut out: Vec<String> = Vec::new();
    if let Some(closest) = engine::names::closest(name, names.iter().map(String::as_str)) {
        out.push(closest.to_string());
    }
    for hit in spark_api::search(api, name, limit) {
        if !out.contains(&hit.name) {
            out.push(hit.name);
        }
    }
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_uses_the_shipped_api_and_requires_one_explicit_baseline() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/spark.d.luau");
        assert_eq!(run(vec!["compat".into(), path.to_string_lossy().into(), "--json".into()]), EXIT_OK);
        assert_eq!(run(vec!["compat".into(), "--json".into()]), EXIT_USAGE);
        assert_eq!(run(vec!["compat".into(), "--limit".into(), "8".into(), "--json".into()]), EXIT_USAGE);
    }

    #[test]
    fn save_discovery_includes_basic_operations_and_the_installed_guide() {
        let (body, code) = search_json("save", 8);
        assert_eq!(code, EXIT_OK);
        for name in ["save.get", "save.set"] {
            let hit = body["hits"].as_array().unwrap().iter().find(|h| h["name"] == name).unwrap();
            assert_eq!(hit["guide"], "docs/api/save-misc.md");
            assert!(!hit["doc"].as_str().unwrap().is_empty());
        }
        assert_eq!(show_json("draw.text").0["items"][0]["guide"], "docs/api/drawing.md");
    }

    #[test]
    fn a_typo_gets_the_closest_full_api_name() {
        let api = spark_api::api();
        assert!(api_names(&api).iter().any(|n| n == "Mesh.cube"));
        assert_eq!(suggestions(&api, "Mesh.cubee", 5).first().map(String::as_str), Some("Mesh.cube"));
        assert!(suggestions(&api, "decals.ad", 5).iter().any(|n| n == "decals.add"), "the search hits still count");
        assert_eq!(suggestions(&api, "qqqqqqqq", 5), Vec::<String>::new());
    }

    #[test]
    fn showing_a_class_and_tables_lists_all_members() {
        let api = spark_api::api();
        let names: Vec<String> = members(&api, "Object").into_iter().map(|h| h.name).collect();
        assert!(names.iter().any(|n| n == "Object.exists"), "{names:?}");
        assert!(names.iter().any(|n| n == "Object.position"), "{names:?}");
        assert!(names.iter().any(|n| n == "Object.on"), "{names:?}");
        for table in ["Mesh", "time", "save", "nav", "input"] {
            let (v, code) = show_json(table);
            assert_eq!(code, EXIT_OK, "show {table} failed: {v}");
            let m = v["members"].as_array().expect("members array");
            assert!(!m.is_empty(), "table {table} should list its members");
        }
        assert!(members(&api, "Object.exists").is_empty(), "a member has no members");
    }

    #[test]
    fn a_search_with_no_hit_is_a_failure() {
        assert_eq!(run(vec!["search".into(), "qqqqqqqq".into(), "--json".into()]), EXIT_FAILED);
        assert_eq!(run(vec!["search".into(), "gravity".into(), "--json".into()]), EXIT_OK);
    }
}

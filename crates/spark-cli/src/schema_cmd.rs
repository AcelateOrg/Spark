//! `spark schema [--json]`: the machine-readable contract an agent plans against.
//!
//! There is no second copy of anything here. Components (fields, Luau types, units, defaults, ranges, variants) come
//! from [`spark_api::components_json`] - the registry reflection that generates the `components` section of
//! `docs/api.json` and the generated regions of `docs/spark.d.luau`. Globals, classes, aliases and spec tables come
//! from [`spark_api::api`], the same registry `spark api show` answers from. Events and engine callbacks come from the
//! script host's own name tables (`spark_script::names`), the ones it uses to reject a typo.
//!
//! `--json` is ordered by name everywhere, so two runs of the same engine version print byte-identical text and a
//! committed schema diff only shows real changes.

use serde_json::{Value, json};

use crate::util::*;

const USAGE: &str = "usage: spark schema [--json]";

/// `v.get(key)`, with `null` for an absent key: every field of a schema entry is always present, a consumer can read
/// the shape without checking.
fn get(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}

fn sort_by_name(items: &mut [Value]) {
    items.sort_by_cached_key(|v| v.get("name").and_then(Value::as_str).unwrap_or("").to_string());
}

/// One component field, kept flat: `type` is what Luau reads (`number`, `ColorLike`, ...), `kind` is the registry's
/// storage type (`float`, `color`, ...), `unit` and `default` make the number meaningful.
fn field(v: &Value) -> Value {
    let mut variants: Vec<Value> = v
        .get("variants")
        .and_then(Value::as_array)
        .map(|vs| {
            vs.iter()
                .map(|var| {
                    let mut fields: Vec<Value> =
                        var.get("fields").and_then(Value::as_array).map(|fs| fs.iter().map(field).collect()).unwrap_or_default();
                    sort_by_name(&mut fields);
                    json!({ "name": get(var, "name"), "doc": get(var, "doc"), "fields": fields })
                })
                .collect()
        })
        .unwrap_or_default();
    sort_by_name(&mut variants);
    json!({
        "name": get(v, "name"),
        "type": get(v, "luau_type"),
        "kind": get(v, "kind"),
        "lua": get(v, "lua"),
        "unit": get(v, "unit"),
        "default": get(v, "default"),
        "range": get(v, "range"),
        "step": get(v, "step"),
        "read_only": get(v, "read_only"),
        "hidden": get(v, "hidden"),
        "transient": get(v, "transient"),
        "doc": get(v, "doc"),
        "variants": variants,
    })
}

fn component(v: &Value) -> Value {
    let mut fields: Vec<Value> = v.get("fields").and_then(Value::as_array).map(|fs| fs.iter().map(field).collect()).unwrap_or_default();
    sort_by_name(&mut fields);
    json!({
        "name": get(v, "name"),
        "required": get(v, "required"),
        "lua_scope": get(v, "lua_scope"),
        "doc": get(v, "doc"),
        "fields": fields,
    })
}

fn function_entry(f: &spark_api::Function, prefix: &str) -> Value {
    json!({
        "name": f.name,
        "kind": "function",
        "signature": f.signature(prefix),
        "returns": f.ret,
        "doc": f.doc,
    })
}

fn member(table: &str, m: &spark_api::Member) -> Value {
    match m {
        spark_api::Member::Function(f) => function_entry(f, &format!("{table}.")),
        spark_api::Member::Field(f) => json!({ "name": f.name, "kind": "value", "type": f.ty, "doc": f.doc }),
    }
}

/// A global table (`Mesh`, `draw`, `physics`): its members with their signatures.
fn table(ns: &spark_api::Namespace) -> Value {
    let mut members: Vec<Value> = ns.members.iter().map(|m| member(&ns.name, m)).collect();
    sort_by_name(&mut members);
    json!({ "name": ns.name, "kind": "table", "doc": ns.doc, "members": members })
}

fn class(c: &spark_api::Class) -> Value {
    let mut fields: Vec<Value> = c.fields.iter().map(|f| json!({ "name": f.name, "type": f.ty, "doc": f.doc })).collect();
    sort_by_name(&mut fields);
    let mut methods: Vec<Value> = c.methods.iter().map(|m| function_entry(m, "obj:")).collect();
    sort_by_name(&mut methods);
    json!({ "name": c.name, "kind": "class", "doc": c.doc, "fields": fields, "methods": methods })
}

/// The whole contract. Everything is sorted by name, so `--json` is stable for a given engine build.
pub fn schema() -> Value {
    let components_json = serde_json::to_value(spark_api::components_json()).unwrap_or(Value::Null);
    let mut components: Vec<Value> = Vec::new();
    if let Some(node) = components_json.get("node") {
        components.push(component(node));
    }
    if let Some(list) = components_json.get("components").and_then(Value::as_array) {
        components.extend(list.iter().map(component));
    }
    sort_by_name(&mut components);

    let api = spark_api::api();
    let mut globals: Vec<Value> = Vec::new();
    globals.extend(api.functions.iter().map(|f| function_entry(f, "")));
    globals.extend(api.namespaces.iter().map(table));
    globals.extend(api.values.iter().map(|v| json!({ "name": v.name, "kind": "value", "type": v.ty, "doc": v.doc })));
    sort_by_name(&mut globals);

    let mut classes: Vec<Value> = api.classes.iter().map(class).collect();
    sort_by_name(&mut classes);

    // The tables `spawn`, `add_body`, `light` accept: the generated spec types of `spark.d.luau`.
    let mut specs: Vec<Value> = spark_api::spec_table_names()
        .into_iter()
        .map(|name| {
            let mut fields: Vec<Value> =
                spark_api::spec_fields(name).unwrap_or_default().into_iter().map(|f| json!({ "name": f.name, "type": f.ty })).collect();
            sort_by_name(&mut fields);
            json!({ "name": name, "fields": fields })
        })
        .collect();
    sort_by_name(&mut specs);

    let mut aliases: Vec<Value> = api.aliases.iter().map(|a| json!({ "name": a.name, "def": a.def, "doc": a.doc })).collect();
    sort_by_name(&mut aliases);

    let names = |list: &[&str]| {
        let mut v: Vec<&str> = list.to_vec();
        v.sort_unstable();
        v.into_iter().map(str::to_string).collect::<Vec<String>>()
    };

    json!({
        "command": "schema",
        "ok": true,
        "schema_version": 1,
        "engine": engine::VERSION,
        "revision": engine::BUILD_REVISION,
        "components": components,
        "events": names(engine::script::BUILTIN_EVENTS),
        "callbacks": names(engine::script::CALLBACKS),
        "object_callbacks": names(engine::script::OBJECT_CALLBACKS),
        "globals": globals,
        "classes": classes,
        "specs": specs,
        "aliases": aliases,
        "codes": spark_api::codes_json(),
        "import_profile": spark_project::import_profile::schema(),
    })
}

/// `1` / `0.3` / `"dynamic"` / `[0,1,0]`: a default as a short token for the terminal.
fn compact(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

fn print_field(f: &Value, indent: &str) {
    let unit = f["unit"].as_str().map(|u| format!(" [{u}]")).unwrap_or_default();
    let default = if f["default"].is_null() { String::new() } else { format!(" = {}", compact(&f["default"])) };
    println!(
        "{indent}{}: {}{unit}{default}    {}",
        f["name"].as_str().unwrap_or(""),
        f["type"].as_str().unwrap_or("?"),
        f["doc"].as_str().unwrap_or("").lines().next().unwrap_or("")
    );
    for var in f["variants"].as_array().into_iter().flatten() {
        let keys: Vec<&str> = var["fields"].as_array().into_iter().flatten().filter_map(|k| k["name"].as_str()).collect();
        println!("{indent}  {}: {}", var["name"].as_str().unwrap_or(""), if keys.is_empty() { "-".into() } else { keys.join(", ") });
    }
}

fn print_text(s: &Value) {
    let count = |key: &str| s[key].as_array().map(Vec::len).unwrap_or(0);
    println!(
        "Spark {} schema: {} components, {} events, {} globals, {} classes (--json for the machine form)",
        s["engine"].as_str().unwrap_or(""),
        count("components"),
        count("events"),
        count("globals"),
        count("classes")
    );
    println!("\ncomponents");
    for c in s["components"].as_array().into_iter().flatten() {
        let required = if c["required"].as_bool() == Some(true) { " required" } else { "" };
        println!("  {} [{}]{required}", c["name"].as_str().unwrap_or(""), c["lua_scope"].as_str().unwrap_or("none"));
        for f in c["fields"].as_array().into_iter().flatten() {
            print_field(f, "    ");
        }
    }
    println!("\nevents: {}", s["events"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
    println!("callbacks: {}", s["callbacks"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
    println!("\nglobals");
    for g in s["globals"].as_array().into_iter().flatten() {
        match g["kind"].as_str() {
            Some("function") => println!("  {}", g["signature"].as_str().unwrap_or("")),
            Some("table") => println!(
                "  {} (table): {}",
                g["name"].as_str().unwrap_or(""),
                g["members"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str()).collect::<Vec<_>>().join(", ")
            ),
            _ => println!("  {}: value {}", g["name"].as_str().unwrap_or(""), g["type"].as_str().unwrap_or("")),
        }
    }
    println!("\ntables accepted by spawn / add_body / light");
    for spec in s["specs"].as_array().into_iter().flatten() {
        let key_of = |f: &Value| format!("{}: {}", f["name"].as_str().unwrap_or(""), f["type"].as_str().unwrap_or(""));
        let keys: Vec<String> = spec["fields"].as_array().into_iter().flatten().map(key_of).collect();
        println!("  {}", spec["name"].as_str().unwrap_or(""));
        for key in keys {
            println!("    {key}");
        }
    }
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return EXIT_OK;
    }
    let json_out = take_flag(&mut args, "--json");
    if let Some(a) = args.first() {
        let why = format!("unexpected argument '{a}'");
        if json_out {
            print_json(&json_error("schema", &why));
        }
        eprintln!("spark schema: {why}\n{USAGE}");
        return EXIT_USAGE;
    }
    let s = schema();
    if json_out {
        print_json(&s);
    } else {
        print_text(&s);
    }
    EXIT_OK
}

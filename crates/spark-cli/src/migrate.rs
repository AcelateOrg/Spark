//! `spark migrate [--check] [--json] <path>...` - bring `.scene` / `.prefab` files to the current format.
//!
//! A path is a file, or a folder searched recursively (folders starting with `.`, `target` and `node_modules` are
//! skipped). Files that are already current are never touched. With `--check` nothing is written and the exit code is
//! `1` when a file needs migration (or cannot be read), so it can run in CI. Exit codes as everywhere: `0` ok, `1` a file
//! needs migration / is broken, `2` bad usage.

use std::path::{Path, PathBuf};

use engine::file_tx::{self, Revision};
use serde_json::json;

use crate::util::*;

const USAGE: &str = "usage: spark migrate [--check] [--json] <path>...   (a .scene / .prefab file, or a folder with them)";

/// What happened to one file.
#[derive(Debug, PartialEq)]
enum Status {
    Current { version: u32 },
    NeedsMigration { from: u32, to: u32 },
    Migrated { from: u32, to: u32 },
    Error(String),
}

impl Status {
    fn code(&self) -> &'static str {
        match self {
            Status::Current { .. } => "current",
            Status::NeedsMigration { .. } => "needs_migration",
            Status::Migrated { .. } => "migrated",
            Status::Error(_) => "error",
        }
    }

    fn describe(&self) -> String {
        match self {
            Status::Current { version } => format!("up to date (format_version {version})"),
            Status::NeedsMigration { from, to } => format!("needs migration (format_version {from} -> {to})"),
            Status::Migrated { from, to } => format!("migrated (format_version {from} -> {to})"),
            Status::Error(e) => format!("error: {e}"),
        }
    }
}

pub fn run(mut args: Vec<String>) -> i32 {
    let json = take_flag(&mut args, "--json");
    let check = take_flag(&mut args, "--check");
    if let Some(flag) = args.iter().find(|a| a.starts_with("--")) {
        return usage(json, &format!("unknown flag '{flag}'"));
    }
    if args.is_empty() {
        return usage(json, "missing path");
    }
    let mut files = Vec::new();
    for a in &args {
        let p = Path::new(a);
        if p.is_dir() {
            collect(p, &mut files);
        } else if p.is_file() {
            files.push(p.to_path_buf());
        } else {
            return usage(json, &format!("'{a}' does not exist"));
        }
    }
    files.sort();
    files.dedup();

    let results: Vec<(PathBuf, Status)> = files
        .into_iter()
        .map(|f| {
            let s = process(&f, check);
            (f, s)
        })
        .collect();
    let failed = results.iter().any(|(_, s)| match s {
        Status::Error(_) => true,
        Status::NeedsMigration { .. } => check,
        _ => false,
    });
    let count = |code: &str| results.iter().filter(|(_, s)| s.code() == code).count();
    if json {
        let files: Vec<_> = results
            .iter()
            .map(|(p, s)| {
                let mut v = json!({ "path": plain_path(p), "status": s.code() });
                if let Some(o) = v.as_object_mut() {
                    match s {
                        Status::Current { version } => {
                            o.insert("version".into(), json!(version));
                        }
                        Status::NeedsMigration { from, to } | Status::Migrated { from, to } => {
                            o.insert("from".into(), json!(from));
                            o.insert("to".into(), json!(to));
                        }
                        Status::Error(e) => {
                            o.insert("error".into(), json!(e));
                        }
                    }
                }
                v
            })
            .collect();
        print_json(&json!({
            "command": "migrate",
            "ok": !failed,
            "exit_code": if failed { EXIT_FAILED } else { EXIT_OK },
            "check": check,
            "current_version": spark_scene::FORMAT_VERSION,
            "files": files,
            "summary": {
                "current": count("current"),
                "migrated": count("migrated"),
                "needs_migration": count("needs_migration"),
                "errors": count("error"),
            },
        }));
    } else {
        for (p, s) in &results {
            println!("{}: {}", p.display(), s.describe());
        }
        if results.is_empty() {
            println!("no .scene or .prefab files found");
        } else if check && count("needs_migration") > 0 {
            println!("run `spark migrate` without --check to update them");
        }
    }
    if failed { EXIT_FAILED } else { EXIT_OK }
}

fn process(path: &Path, check: bool) -> Status {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return Status::Error(format!("cannot read the file: {e}")),
    };
    let version = match spark_scene::read_version(&text) {
        Ok(v) => v,
        Err(e) => return Status::Error(e.to_string()),
    };
    let to = spark_scene::FORMAT_VERSION;
    if version == to {
        return Status::Current { version };
    }
    if check {
        return Status::NeedsMigration { from: version, to };
    }
    match spark_scene::migrate_text(&text) {
        Ok(m) => match file_tx::save(path, Some(Revision::of(text.as_bytes())), m.text.as_bytes()) {
            Ok(_) => Status::Migrated { from: m.from, to: m.to },
            Err(e) => Status::Error(e.to_string()),
        },
        Err(e) => Status::Error(e.to_string()),
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    // Links are not followed: a migration must never rewrite files outside the folder.
    crate::util::walk_files(
        dir,
        &|name| !name.starts_with('.') && name != "target" && name != "node_modules",
        &|p, _| matches!(p.extension().and_then(|x| x.to_str()), Some("scene" | "prefab")),
        out,
    );
}

fn usage(json: bool, msg: &str) -> i32 {
    if json {
        print_json(&json_error("migrate", msg));
    } else {
        eprintln!("spark migrate: {msg}\n{USAGE}");
    }
    EXIT_USAGE
}

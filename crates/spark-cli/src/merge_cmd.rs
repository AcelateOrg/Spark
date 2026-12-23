//! `spark merge` joins two versions of a scene node by node (Git calls it for `.scene` and `.prefab` files), `spark diff`
//! of two scenes says what changed.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;
use spark_scene::merge::{Change, Conflict, Side, diff, merge_files, read, shown};

use crate::util::*;

const USAGE: &str = "usage: spark merge BASE OURS THEIRS [--out FILE] [--path NAME] [--side ours|theirs] [--json]
       spark merge --install [FOLDER]   let Git merge .scene and .prefab files of this repository with Spark
BASE is the version both started from. The result goes to OURS or --out. Exit code: 0 = clean, 1 = conflicts (the file has
the values of --side, ours by default, and is valid), 2 = a file cannot be read.";

/// The lines Git needs in `.gitattributes`.
const ATTRIBUTES: [&str; 2] = ["*.scene merge=spark", "*.prefab merge=spark"];

pub fn is_scene(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("scene") || e.eq_ignore_ascii_case("prefab"))
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.is_empty() || take_flag(&mut args, "--help") {
        println!("{USAGE}");
        return i32::from(args.is_empty()) * 2;
    }
    let json = take_flag(&mut args, "--json");
    let result = if take_flag(&mut args, "--install") {
        install(Path::new(args.first().map_or(".", String::as_str))).map(|()| 0)
    } else {
        join(args, json)
    };
    result.unwrap_or_else(|e| {
        if json {
            print_json(&json_error("merge", &e));
        } else {
            eprintln!("spark merge: {e}");
        }
        2
    })
}

fn join(mut args: Vec<String>, json: bool) -> Result<i32, String> {
    let out = take_value(&mut args, "--out")?;
    let name = take_value(&mut args, "--path")?;
    let side = match take_value(&mut args, "--side")?.as_deref() {
        None | Some("ours") => Side::Ours,
        Some("theirs") => Side::Theirs,
        Some(other) => return Err(format!("--side is ours or theirs, not '{other}'")),
    };
    let [base, ours, theirs] = args.as_slice() else { return Err(USAGE.into()) };
    let out = PathBuf::from(out.as_deref().unwrap_or(ours));
    let merged = merge_files(Path::new(base), Path::new(ours), Path::new(theirs), &out, side)?;
    let name = name.unwrap_or_else(|| out.display().to_string());
    let clean = merged.conflicts.is_empty();
    if json {
        let conflicts: Vec<_> = merged.conflicts.iter().map(describe).collect();
        print_json(&json!({ "ok": clean, "command": "merge", "file": name, "conflicts": conflicts }));
    } else if !clean {
        eprintln!("spark merge: {name}: {} conflicts, open the Git panel of the editor to choose", merged.conflicts.len());
        for c in &merged.conflicts {
            let text = |v: &Option<_>| v.as_ref().map_or("nothing".to_string(), shown);
            eprintln!(
                "  {} {}: ours {}, theirs {}",
                if c.name.is_empty() { "scene" } else { &c.name },
                c.what,
                text(&c.ours),
                text(&c.theirs)
            );
        }
    }
    Ok(i32::from(!clean))
}

fn describe(c: &Conflict) -> serde_json::Value {
    let text = |v: &Option<_>| v.as_ref().map(shown);
    json!({
        "node": c.node.as_ref().map(ToString::to_string), "name": c.name, "what": c.what,
        "base": text(&c.base), "ours": text(&c.ours), "theirs": text(&c.theirs),
        "chosen": if c.chosen == Side::Ours { "ours" } else { "theirs" },
    })
}

/// Writes the attributes and the merge driver into a repository.
fn install(folder: &Path) -> Result<(), String> {
    let git = |args: &[&str]| -> Result<String, String> {
        let run = Command::new("git").args(args).current_dir(folder).output().map_err(|e| format!("cannot run git: {e}"))?;
        if run.status.success() {
            Ok(String::from_utf8_lossy(&run.stdout).trim().to_string())
        } else {
            Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&run.stderr).trim()))
        }
    };
    let root = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    git(&["config", "merge.spark.name", "Spark scenes, node by node"])?;
    git(&["config", "merge.spark.driver", &spark_scene::merge::git_driver(&exe, "merge %O %A %B --path %P")])?;
    let file = root.join(".gitattributes");
    let mut text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read '{}': {e}", file.display())),
    };
    for line in ATTRIBUTES {
        if !text.lines().any(|l| l.trim() == line) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(line);
            text.push('\n');
        }
    }
    std::fs::write(&file, text).map_err(|e| format!("cannot write '{}': {e}", file.display()))?;
    println!("Git merges .scene and .prefab files of {} with Spark. Commit .gitattributes; everyone runs this once.", root.display());
    Ok(())
}

/// `spark diff a.scene b.scene`: exit 1 when they differ.
pub fn compare(before: &str, after: &str, json: bool) -> i32 {
    let (a, b) = match (read(Path::new(before)), read(Path::new(after))) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            if json {
                print_json(&json_error("diff", &e));
            } else {
                eprintln!("spark diff: {e}");
            }
            return 2;
        }
    };
    let changes = diff(&a, &b);
    let text = |v: &Option<_>| v.as_ref().map_or("nothing".to_string(), shown);
    if json {
        let line = |c: &Change| match c {
            Change::Added { node, name } => json!({ "change": "added", "node": node.to_string(), "name": name }),
            Change::Removed { node, name } => json!({ "change": "removed", "node": node.to_string(), "name": name }),
            Change::Changed { node, name, what, before, after } => json!({
                "change": "changed", "node": node.as_ref().map(ToString::to_string), "name": name, "what": what,
                "before": before.as_ref().map(shown), "after": after.as_ref().map(shown),
            }),
        };
        print_json(&json!({ "ok": true, "command": "diff", "changes": changes.iter().map(line).collect::<Vec<_>>() }));
    } else {
        for c in &changes {
            match c {
                Change::Added { name, node } => println!("+ {name} ({node})"),
                Change::Removed { name, node } => println!("- {name} ({node})"),
                Change::Changed { name, what, before, after, .. } => {
                    println!("  {} {what}: {} -> {}", if name.is_empty() { "scene" } else { name }, text(before), text(after));
                }
            }
        }
    }
    i32::from(!changes.is_empty())
}

//! `spark add` / `spark remove` / `spark install` / `spark packages`: packages of a game (ADR 0007).
//!
//! The game folder is the current folder, or `--game DIR`. Exit codes as everywhere: `0` ok, `1` the operation failed
//! (a package that cannot be read, git failed, a package that does not match the lock), `2` bad usage.

use std::path::PathBuf;

use serde_json::json;
use spark_project::packages::{self, Health, Locked, Source};

use crate::util::*;

const ADD_USAGE: &str = "usage: spark add <name>[@version] [--registry URL] [--game DIR] [--json]\n       spark add <name> (--path DIR | --git URL [--rev REV]) [--game DIR] [--json]";
const REMOVE_USAGE: &str = "usage: spark remove <name> [--game DIR] [--json]";
const INSTALL_USAGE: &str = "usage: spark install [--locked | --recover] [--game DIR] [--json]";
const LIST_USAGE: &str = "usage: spark packages [--game DIR] [--json]";
const SEARCH_USAGE: &str = "usage: spark search WORD [--registry URL] [--game DIR] [--json]";
const UPDATE_USAGE: &str = "usage: spark update [NAME] [--registry URL] [--game DIR] [--json]";
const PUBLISH_USAGE: &str = "usage: spark publish-index-entry DIR [--git URL] [--rev REV] [--spark RANGE] [--into INDEX] [--json]\n  --into INDEX   add the entry and the preview picture to the index in this folder";

fn usage(command: &str, json: bool, text: &str, usage: &str) -> i32 {
    if json {
        print_json(&json_error(command, text));
    }
    eprintln!("spark {command}: {text}\n{usage}");
    EXIT_USAGE
}

fn failed(command: &str, json: bool, text: &str) -> i32 {
    if json {
        print_json(
            &json!({ "command": command, "ok": false, "exit_code": EXIT_FAILED, "code": crate::util::error_code(text), "error": text }),
        );
    }
    eprintln!("spark {command}: {text}");
    EXIT_FAILED
}

/// `--game DIR` (default: the current folder), which must hold a `main.luau`.
fn game_folder(args: &mut Vec<String>) -> Result<PathBuf, String> {
    let dir = PathBuf::from(take_value(args, "--game")?.unwrap_or_else(|| ".".into()));
    if !dir.join("main.luau").is_file() {
        return Err(format!("no main.luau in '{}' (run it in the game folder, or pass --game DIR)", dir.display()));
    }
    Ok(dir)
}

fn locked_json(l: &Locked) -> serde_json::Value {
    json!({ "name": l.name, "version": l.version, "source": l.source, "commit": l.commit, "hash": l.hash })
}

enum AddSource {
    Registry { spec: String, registry: Option<String> },
    Explicit(Source),
}

struct PublishArgs {
    dir: PathBuf,
    git: Option<String>,
    rev: Option<String>,
    spark: Option<String>,
    into: Option<PathBuf>,
}

pub fn add(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{ADD_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let parsed = (|| -> Result<(PathBuf, String, AddSource), String> {
        let game = game_folder(&mut args)?;
        let path = take_value(&mut args, "--path")?;
        let git = take_value(&mut args, "--git")?;
        let rev = take_value(&mut args, "--rev")?;
        let registry = take_value(&mut args, "--registry")?;
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unknown option '{a}'"));
        }
        let [name] = args.as_slice() else { return Err("give one package name".into()) };
        let source = match (path, git, rev) {
            (Some(p), None, None) => AddSource::Explicit(Source::Path(p)),
            (None, Some(url), rev) => AddSource::Explicit(Source::Git { url, rev }),
            (Some(_), None, Some(_)) => return Err("--rev goes with --git".into()),
            (Some(_), Some(_), _) => return Err("either --path or --git".into()),
            (None, None, Some(_)) => return Err("--rev goes with --git".into()),
            (None, None, None) => AddSource::Registry { spec: name.clone(), registry },
        };
        Ok((game, name.clone(), source))
    })();
    let (game, name, source) = match parsed {
        Ok(v) => v,
        Err(e) => return usage("add", json, &e, ADD_USAGE),
    };
    let result = match source {
        AddSource::Explicit(source) => packages::add(&game, &name, source),
        AddSource::Registry { spec, registry } => packages::add_named_with_registry(&game, &spec, registry.as_deref()),
    };
    match result {
        Ok(l) => {
            if json {
                print_json(&json!({ "command": "add", "ok": true, "package": locked_json(&l) }));
            } else {
                println!("spark add: {} {} -> packages/{}/  (require(\"@pkg/{}\"))", l.name, l.version, l.name, l.name);
            }
            EXIT_OK
        }
        Err(e) => failed("add", json, &e),
    }
}

pub fn remove(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{REMOVE_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let parsed = (|| -> Result<(PathBuf, String), String> {
        let game = game_folder(&mut args)?;
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unknown option '{a}'"));
        }
        let [name] = args.as_slice() else { return Err("give one package name".into()) };
        Ok((game, name.clone()))
    })();
    let (game, name) = match parsed {
        Ok(v) => v,
        Err(e) => return usage("remove", json, &e, REMOVE_USAGE),
    };
    match packages::remove(&game, &name) {
        Ok(()) => {
            if json {
                print_json(&json!({ "command": "remove", "ok": true, "name": name }));
            } else {
                println!("spark remove: {name} removed");
            }
            EXIT_OK
        }
        Err(e) => failed("remove", json, &e),
    }
}

pub fn install(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{INSTALL_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let strict = take_flag(&mut args, "--locked");
    let recover = take_flag(&mut args, "--recover");
    if strict && recover {
        return usage("install", json, "--locked and --recover cannot be combined", INSTALL_USAGE);
    }
    let game = match game_folder(&mut args)
        .and_then(|g| if args.is_empty() { Ok(g) } else { Err(format!("unexpected argument '{}'", args[0])) })
    {
        Ok(g) => g,
        Err(e) => return usage("install", json, &e, INSTALL_USAGE),
    };
    if recover {
        return match packages::recover(&game) {
            Ok(recovered) => {
                if json {
                    print_json(&json!({ "command": "install", "ok": true, "recovered": recovered }));
                } else if recovered {
                    println!("spark install: package recovery complete (no sources refreshed)");
                } else {
                    println!("spark install: no unfinished package transaction");
                }
                EXIT_OK
            }
            Err(e) => failed("install", json, &e),
        };
    }
    let result = if strict { packages::install_locked(&game) } else { packages::install(&game) };
    match result {
        Ok(locked) => {
            if json {
                print_json(&json!({ "command": "install", "ok": true, "packages": locked.iter().map(locked_json).collect::<Vec<_>>() }));
            } else if locked.is_empty() {
                println!("spark install: no [dependencies] in game.toml");
            } else {
                for l in &locked {
                    println!("spark install: {} {}", l.name, l.version);
                }
            }
            EXIT_OK
        }
        Err(e) => failed("install", json, &e),
    }
}

pub fn list(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{LIST_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let game = match game_folder(&mut args)
        .and_then(|g| if args.is_empty() { Ok(g) } else { Err(format!("unexpected argument '{}'", args[0])) })
    {
        Ok(g) => g,
        Err(e) => return usage("packages", json, &e, LIST_USAGE),
    };
    let installed = match packages::read_access(&game).and_then(|access| access.installed()) {
        Ok(installed) => installed,
        Err(e) => return failed("packages", json, &e),
    };
    let (health, lock) = (installed.states, installed.locks);
    let bad = health.values().any(|h| *h != Health::Ok);
    let state = |h: &Health| match h {
        Health::Ok => "ok",
        Health::Missing => "missing",
        Health::Changed => "changed",
        Health::Unused => "unused",
    };
    if json {
        let list: Vec<_> = health
            .iter()
            .map(|(name, h)| {
                let l = lock.iter().find(|l| &l.name == name);
                json!({ "name": name, "state": state(h), "version": l.map(|l| &l.version), "source": l.map(|l| &l.source) })
            })
            .collect();
        print_json(&json!({ "command": "packages", "ok": !bad, "exit_code": if bad { EXIT_FAILED } else { EXIT_OK }, "packages": list }));
    } else if health.is_empty() {
        println!("spark packages: none (add one with: spark add <name> --path DIR)");
    } else {
        for (name, h) in &health {
            let version = lock.iter().find(|l| &l.name == name).map(|l| l.version.as_str()).unwrap_or("-");
            println!("{name} {version}: {}", state(h));
        }
        if bad {
            eprintln!("spark packages: restore the committed files or run `spark install` to refresh the lock and packages");
        }
    }
    if bad { EXIT_FAILED } else { EXIT_OK }
}

pub fn search(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{SEARCH_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let parsed = (|| -> Result<(PathBuf, String, Option<String>), String> {
        let game = game_folder(&mut args)?;
        let registry = take_value(&mut args, "--registry")?;
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unknown option '{a}'"));
        }
        let [word] = args.as_slice() else { return Err("give one word to search for".into()) };
        Ok((game, word.clone(), registry))
    })();
    let (game, word, registry) = match parsed {
        Ok(v) => v,
        Err(e) => return usage("search", json, &e, SEARCH_USAGE),
    };
    match packages::search(&game, &word, registry.as_deref()) {
        Ok(hits) if hits.is_empty() => {
            if json {
                print_json(&json!({
                    "command": "search", "ok": false, "exit_code": EXIT_FAILED,
                    "code": crate::util::CLI_USAGE_CODE, "error": format!("no package matches '{word}'"),
                    "query": word, "packages": []
                }));
            }
            eprintln!("spark search: no package matches '{word}'");
            EXIT_FAILED
        }
        Ok(hits) => {
            if json {
                let list: Vec<_> = hits
                    .iter()
                    .map(|hit| {
                        json!({
                            "name": hit.name, "version": hit.version, "description": hit.description, "spark": hit.spark
                        })
                    })
                    .collect();
                print_json(&json!({ "command": "search", "ok": true, "query": word, "packages": list }));
            } else {
                for hit in &hits {
                    let version = hit.version.as_deref().unwrap_or("-");
                    let description = hit.description.as_deref().unwrap_or("");
                    println!("{} {}: {}", hit.name, version, description);
                }
            }
            EXIT_OK
        }
        Err(e) => failed("search", json, &e),
    }
}

pub fn update(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{UPDATE_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let parsed = (|| -> Result<(PathBuf, Option<String>, Option<String>), String> {
        let game = game_folder(&mut args)?;
        let registry = take_value(&mut args, "--registry")?;
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unknown option '{a}'"));
        }
        let name = match args.as_slice() {
            [] => None,
            [name] => Some(name.clone()),
            _ => return Err("give one package name (or none for every registry package)".into()),
        };
        Ok((game, name, registry))
    })();
    let (game, name, registry) = match parsed {
        Ok(v) => v,
        Err(e) => return usage("update", json, &e, UPDATE_USAGE),
    };
    match packages::update(&game, name.as_deref(), registry.as_deref()) {
        Ok(updated) => {
            if json {
                print_json(&json!({
                    "command": "update", "ok": true,
                    "packages": updated.iter().map(locked_json).collect::<Vec<_>>()
                }));
            } else if updated.is_empty() {
                println!("spark update: no registry packages (a dependency needs version = \"range\")");
            } else {
                for l in &updated {
                    println!("spark update: {} {}", l.name, l.version);
                }
            }
            EXIT_OK
        }
        Err(e) => failed("update", json, &e),
    }
}

pub fn publish_index_entry(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{PUBLISH_USAGE}");
        return EXIT_OK;
    }
    let json = take_flag(&mut args, "--json");
    let parsed = (|| -> Result<PublishArgs, String> {
        let git = take_value(&mut args, "--git")?;
        let rev = take_value(&mut args, "--rev")?;
        let spark = take_value(&mut args, "--spark")?;
        let into = take_value(&mut args, "--into")?.map(PathBuf::from);
        if let Some(a) = args.iter().find(|a| a.starts_with("--")) {
            return Err(format!("unknown option '{a}'"));
        }
        let [dir] = args.as_slice() else { return Err("give one package folder".into()) };
        Ok(PublishArgs { dir: PathBuf::from(dir), git, rev, spark, into })
    })();
    let PublishArgs { dir, git, rev, spark, into } = match parsed {
        Ok(v) => v,
        Err(e) => return usage("publish-index-entry", json, &e, PUBLISH_USAGE),
    };
    let entry = spark_project::registry::index_entry(&dir, git.as_deref(), rev.as_deref(), spark.as_deref());
    let entry = entry.and_then(|(version, package)| {
        if let Some(index) = &into {
            spark_project::registry::publish(&dir, &package, index)?;
        }
        Ok((version, package))
    });
    match entry {
        Ok((version, package)) => {
            let entry = spark_project::registry::index_entry_toml(&package);
            if json {
                print_json(&json!({
                    "command": "publish-index-entry", "ok": true,
                    "package": {
                        "name": package.name, "description": package.about.description, "version": version.version,
                        "git": version.git, "rev": version.rev, "sha256": version.sha256, "spark": version.spark
                    },
                    "entry": entry
                }));
            } else if let Some(index) = &into {
                println!("{} {} is in {}; commit and push that folder", package.name, version.version, index.display());
            } else {
                print!("{entry}");
            }
            EXIT_OK
        }
        Err(e) => failed("publish-index-entry", json, &e),
    }
}

pub(crate) fn installed_problem(name: &str, state: &Health) -> Option<String> {
    let why = match state {
        Health::Ok | Health::Unused => return None,
        Health::Missing => "is declared but not installed or not locked".to_string(),
        Health::Changed => format!("its declared source or files in packages/{name}/ differ from spark.lock"),
    };
    Some(format!("package '{name}': {why}; restore spark.lock and packages/ from the same commit, or run `spark install` to refresh them"))
}

//! `spark new path/to/game`: a small working game in the recommended layout.
//! `spark docs path/to/game`: refreshes bundled docs and creates missing project instructions.
//!
//! ```text
//! mygame/
//!   main.luau        entry point: wires the modules together, stays short
//!   game.toml        title, window, build name
//!   src/             game code, one module per system (require("./src/player"))
//!   assets/          textures/ sounds/ models/ shaders/ fonts/
//!   AGENTS.md        instructions for AI coding agents
//!   docs/            the full Spark API reference + spark.d.luau type definitions, matching this engine version
//!   .luaurc, .vscode/settings.json   luau-lsp setup: autocomplete and type checking of the Spark API
//! ```

use std::path::PathBuf;

use spark_project::template::{Template, write_docs, write_template_kind};

/// `spark docs path/to/game`
pub fn run_docs(args: &[String]) -> i32 {
    let [path] = args else {
        eprintln!("usage: spark docs path/to/game   (refreshes the bundled docs and creates missing instructions and editor settings)");
        return 1;
    };
    let dir = PathBuf::from(path);
    if !dir.join("main.luau").is_file() {
        eprintln!("spark docs: '{}' has no main.luau", dir.display());
        return 1;
    }
    match write_docs(&dir) {
        Ok(()) => {
            println!("spark docs: updated {}", dir.join("docs").display());
            0
        }
        Err(e) => {
            eprintln!("spark docs: {e}");
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    if matches!(args, [flag] if flag == "--list-templates") {
        println!("{}", Template::NAMES.join("\n"));
        return 0;
    }
    match create(args) {
        Ok(dir) => {
            println!("spark new: created {}", dir.display());
            let path = crate::util::shell_path(&dir);
            println!("  run it:   spark {path}");
            println!("  ship it:  spark build {path}");
            0
        }
        Err(e) => {
            eprintln!("spark new: {e}");
            1
        }
    }
}

fn create(args: &[String]) -> Result<PathBuf, String> {
    const USAGE: &str = "usage: spark new path/to/game [--template NAME]\n       spark new --list-templates";
    let mut kind = Template::default();
    let mut path = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--template" => {
                kind = Template::parse(
                    it.next().ok_or_else(|| format!("--template needs a value ({})\n{USAGE}", Template::NAMES.join(", ")))?,
                )?
            }
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}'\n{USAGE}")),
            p if path.is_none() => path = Some(p),
            _ => return Err(USAGE.into()),
        }
    }
    let Some(path) = path else { return Err(USAGE.into()) };
    let dir = PathBuf::from(path);
    if dir.join("main.luau").exists() {
        return Err(format!("'{}' already has a main.luau", dir.display()));
    }
    let title =
        dir.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty() && n != ".").unwrap_or_else(|| "My Game".into());
    write_template_kind(&dir, &title, kind)?;
    Ok(dir)
}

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
            println!("  run it:   spark {}", dir.display());
            println!("  ship it:  spark build {}", dir.display());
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

#[cfg(test)]
mod tests {
    use super::*;
    use spark_project::template::write_template;
    use std::path::Path;

    /// Every recipe of the guide for agents is a game that runs.
    #[test]
    fn the_game_recipes_run() {
        let guide = include_str!("../../../docs/GAME_RECIPES.md").replace("\r\n", "\n");
        let dir = std::env::temp_dir().join(format!("spark-recipes-{}", std::process::id()));
        let mut count = 0;
        for block in guide.split("```lua\n").skip(1).filter_map(|b| b.split("```").next()) {
            let Some(name) = block.lines().next().and_then(|l| l.strip_prefix("-- recipe: ")) else { continue };
            let game = dir.join(name);
            std::fs::create_dir_all(&game).unwrap();
            std::fs::write(game.join("main.luau"), block).unwrap();
            let report = crate::check::check(&game, 120);
            assert!(report.ok(), "recipe {name}: {:?}", report.errors);
            count += 1;
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(count >= 4, "{count} recipes");
    }

    #[test]
    fn template_is_complete() {
        let dir = std::env::temp_dir().join(format!("spark-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_template(&dir, "Test \"Game\"").unwrap();
        for f in [
            "main.luau",
            "game.toml",
            "src/player.luau",
            "src/level.luau",
            "src/hud.luau",
            "assets/textures/.gitkeep",
            "AGENTS.md",
            "docs/AI_GUIDE.md",
            "docs/GAME_RECIPES.md",
            "docs/SCENE_FORMAT.md",
            "docs/SPARK_API.md",
            "docs/SPARK_SHADERS.md",
            "docs/spark.d.luau",
            ".luaurc",
            ".vscode/settings.json",
            ".gitattributes",
        ] {
            assert!(dir.join(f).is_file(), "{f}");
        }
        // Check the shipped game, not the repository: a generated link can
        // accidentally reach an engine-only file outside a starter's docs.
        let guides = dir.join("docs/api");
        for file in std::fs::read_dir(&guides).unwrap().flatten() {
            let path = file.path();
            if path.extension().is_none_or(|ext| ext != "md") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for link in text.split("](").skip(1).filter_map(|s| s.split_once(')')) {
                let target = link.0.split('#').next().unwrap();
                if !target.is_empty() && !target.contains(':') {
                    assert!(guides.join(target).is_file(), "{}: missing {target}", path.display());
                }
            }
        }
        let attributes = std::fs::read_to_string(dir.join(".gitattributes")).unwrap();
        assert!(attributes.contains("/packages/** -text") && attributes.contains("/spark.lock -text"), "{attributes}");
        let toml = std::fs::read_to_string(dir.join("game.toml")).unwrap();
        let m = crate::manifest::Manifest::parse(&toml).expect(&toml);
        assert!(m.version_warning(engine::VERSION).is_none(), "{toml}");
        let report = crate::check::check(&dir, 30);
        assert!(report.ok(), "{:?}", report.errors);
        assert!(report.objects > 5, "level spawned");
        // User edits of the editor setup survive `spark docs`.
        std::fs::write(dir.join(".luaurc"), "{}").unwrap();
        write_docs(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(".luaurc")).unwrap(), "{}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn check_template_export(dir: &Path, kind: &str) {
        let dir = dir.canonicalize().unwrap();
        // These are normal runtime files, even though their names resemble
        // development content. Add them *after* the starter's scenario ran.
        if kind == "scene" {
            std::fs::write(dir.join("tests/helper.luau"), "return 42\n").unwrap();
            std::fs::write(dir.join("assets/story.md"), "Story").unwrap();
            let entry = dir.join("main.luau");
            let code = std::fs::read_to_string(&entry).unwrap();
            std::fs::write(entry, format!("{code}\nlocal answer = require(\"./tests/helper\")\n")).unwrap();
        }
        let mut m = spark_project::Manifest::load(&dir).unwrap();
        let packages = crate::dist::ExportPackages::read(&dir).unwrap();
        let selected = |m: &spark_project::Manifest| packages.files(&dir, m, &dir.join("dist")).unwrap().0;
        let files = selected(&m);
        let ships = |path: &str| files.iter().any(|f| f == Path::new(path));
        assert!(ships("main.luau") && ships("game.toml"), "{kind}");
        for name in ["AGENTS.md", "CLAUDE.md", "llms.txt", "docs/spark.d.luau", "tests/template_smoke.luau", "tests/duel.luau", "README.md"]
        {
            assert!(!ships(name), "{kind} shipped {name}");
        }
        assert!(dir.join("CLAUDE.md").is_file() && dir.join("llms.txt").is_file());
        if kind == "scene" {
            assert!(ships("src/spinner.luau") && ships("scenes/main.scene") && ships("tests/helper.luau") && ships("assets/story.md"));
            let (mut report, dependencies) = spark_project::assets::validate::validate_for_export(&dir).unwrap();
            dependencies.check(&files, &mut report);
            assert!(report.ok(), "a starter can load ordinary modules under tests/");
            m.exclude.retain(|name| name != "CLAUDE.md");
            assert!(selected(&m).iter().any(|p| p == Path::new("CLAUDE.md")), "an explicit choice still ships");
        }
        if kind == "platformer" {
            assert!(ships("assets/terrain/valley.tmj") && ships("assets/terrain/runner.png"));
        }
        packages.verify().unwrap();
    }

    #[test]
    fn every_template_passes_spark_check() {
        for &flag in Template::NAMES {
            let extra = match flag {
                "3d" => "src/player.luau",
                "scene" => "scenes/main.scene",
                "multiplayer" => "tests/duel.luau",
                _ => "game.toml",
            };
            let dir = std::env::temp_dir().join(format!("spark-new-{flag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let args = vec!["--template".to_string(), flag.to_string(), dir.to_string_lossy().into_owned()];
            let made = create(&args).unwrap_or_else(|e| panic!("{flag}: {e}"));
            assert!(made.join("main.luau").is_file() && made.join(extra).is_file(), "{flag}");
            assert!(made.join("AGENTS.md").is_file(), "{flag}: docs are written for every template");
            let report = crate::check::check(&dir, 60);
            assert!(report.ok(), "{flag}: {:?}", report.errors);
            if flag != "empty" {
                // The starter scenario test passes against the starter game.
                assert_eq!(crate::test::run(&[dir.to_string_lossy().into_owned()]), 0, "spark test on the {flag} template");
            }
            check_template_export(&made, flag);
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert!(create(&["--template".into(), "4d".into(), "x".into()]).is_err());
        assert!(create(&["--template".into()]).is_err());
        assert!(create(&[]).is_err());
    }

    #[test]
    fn definitions_cover_every_input_name() {
        let defs = include_str!("../../../docs/spark.d.luau");
        for k in engine::Key::ALL {
            assert!(defs.contains(&format!("\"{}\"", k.name())), "docs/spark.d.luau: Key type misses \"{}\"", k.name());
        }
        for b in engine::MouseButton::ALL {
            assert!(defs.contains(&format!("\"{}\"", b.name())), "docs/spark.d.luau misses mouse button \"{}\"", b.name());
        }
        for b in engine::PadButton::ALL {
            assert!(defs.contains(&format!("\"{}\"", b.name())), "docs/spark.d.luau misses pad button \"{}\"", b.name());
        }
        // Every global table of the API reference is declared.
        for g in [
            "input", "time", "camera", "graphics", "physics", "sound", "draw", "screen", "save", "window", "Mesh", "Texture", "Material",
            "Color", "Model", "Shader", "Font",
        ] {
            assert!(defs.contains(&format!("declare {g}:")), "docs/spark.d.luau misses `declare {g}:`");
        }
        let api = include_str!("../../../docs/SPARK_API.md");
        for f in ["input.text()", "input.repeated(", "spark check"] {
            assert!(api.contains(f), "docs/SPARK_API.md does not document {f}");
        }
    }
}

//! New-game template (`spark new`, Spark Editor "New project") and the engine docs shipped into
//! every game (`spark docs`).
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

use std::path::Path;

const TOML: &str = r##"# Spark game manifest (all keys optional, see docs/SPARK_API.md).
title = "{TITLE}"
spark = "{SPARK}"         # engine version the game is made for
width = 1280
height = 720
# fullscreen = false
# icon = "assets/icon.png"
# splash = false          # "Powered by Spark" intro
# build_name = "MyGame"   # exe name of `spark build`
# Authoring files stay in the project. Remove a path here to ship it.
exclude = {EXCLUDE}
"##;

const CLAUDE: &str = "# CLAUDE.md\n\nRead AGENTS.md for the game workflow.\n";

const GITIGNORE: &str = "dist/\nscreenshots/\nerror.log\n.spark-packages.guard\n.spark-packages.lock\n.spark-packages.marker-tmp\n.spark-install-*/\n.spark-package-scratch-*/\n.spark-registry/\n.spark-write.guard\n.spark-write-*.tmp\n";
const GITATTRIBUTES: &str = "# Spark's package lock records exact bytes.\n/packages/** -text\n/spark.lock -text\n# Scenes are merged node by node: run `spark merge --install` once.\n*.scene merge=spark\n*.prefab merge=spark\n";

const AGENTS: &str = r#"# Working on this Spark game

Read [the short game guide](docs/AI_GUIDE.md) for the workflow. Start from the game folder, with
`main.luau` and `game.toml`. Keep gameplay modules under `src/` and resources under `assets/`.

1. Find real API names with `spark api search` or the [signature index](docs/API_REFERENCE.md).
2. Make the smallest complete change to the mechanic and run `spark check . --json`.
3. Drive the behavior with a scenario in `tests/*.luau` and run `spark test . --json`.
4. For visual changes, render and inspect an image with `spark screenshot . --out shot.png`.
5. Start with `spark map . --summary --json` for counts or `spark map . --json` for objects, scripts and prefabs.
   These read the saved game, not pending editor changes. For one object run `spark diagnose . --why --object NAME --json`.
6. If shipping, run the actual exported game outside the project. For persistence restart it with the same disposable
   `--save-file PATH`. A green template scenario or a headless check alone is not acceptance of a new feature.

For existing patterns, use the [recipes](docs/GAME_RECIPES.md). The [game API router](docs/SPARK_API.md)
links one page per system under `docs/api/`; open only the page you need. When upgrading, back up the game
and compare the old definitions with `spark api compat docs/spark.d.luau` before `spark docs .` replaces them.
Review changes, run `spark check . --types` with the refreshed definitions and play the affected scenes.
"#;

/// Engine docs shipped into every game, so the AI agent always has the API of this exact version.
/// `tests/docs.rs` checks that every entry exists and that a relative link in one of them points at another entry.
pub const DOCS: &[(&str, &str)] = &[
    ("docs/AI_GUIDE.md", include_str!("../../../docs/AI_GUIDE.md")),
    ("docs/CONTRACTS.md", include_str!("../../../docs/CONTRACTS.md")),
    ("docs/GAME_RECIPES.md", include_str!("../../../docs/GAME_RECIPES.md")),
    ("docs/SCENE_FORMAT.md", include_str!("../../../docs/SCENE_FORMAT.md")),
    ("docs/SPARK_API.md", include_str!("../../../docs/SPARK_API.md")),
    ("docs/SPARK_SHADERS.md", include_str!("../../../docs/SPARK_SHADERS.md")),
    ("docs/spark.d.luau", include_str!("../../../docs/spark.d.luau")),
    ("docs/editor.d.luau", include_str!("../../../docs/editor.d.luau")),
    ("docs/API_REFERENCE.md", include_str!("../../../docs/API_REFERENCE.md")),
    ("docs/DEBUGGING.md", include_str!("../../../docs/DEBUGGING.md")),
    ("docs/MCP.md", include_str!("../../../docs/MCP.md")),
    ("docs/PITFALLS.md", include_str!("../../../docs/PITFALLS.md")),
    ("docs/api/getting-started.md", include_str!("../../../docs/api/getting-started.md")),
    ("docs/api/game-structure.md", include_str!("../../../docs/api/game-structure.md")),
    ("docs/api/objects.md", include_str!("../../../docs/api/objects.md")),
    ("docs/api/object-scripts.md", include_str!("../../../docs/api/object-scripts.md")),
    ("docs/api/rendering.md", include_str!("../../../docs/api/rendering.md")),
    ("docs/api/render-settings.md", include_str!("../../../docs/api/render-settings.md")),
    ("docs/api/animation.md", include_str!("../../../docs/api/animation.md")),
    ("docs/api/motion-matching.md", include_str!("../../../docs/api/motion-matching.md")),
    ("docs/api/physics-3d.md", include_str!("../../../docs/api/physics-3d.md")),
    ("docs/api/navigation.md", include_str!("../../../docs/api/navigation.md")),
    ("docs/api/destruction.md", include_str!("../../../docs/api/destruction.md")),
    ("docs/api/ai.md", include_str!("../../../docs/api/ai.md")),
    ("docs/api/ropes-articulations.md", include_str!("../../../docs/api/ropes-articulations.md")),
    ("docs/api/water.md", include_str!("../../../docs/api/water.md")),
    ("docs/api/terrain.md", include_str!("../../../docs/api/terrain.md")),
    ("docs/api/physics-2d.md", include_str!("../../../docs/api/physics-2d.md")),
    ("docs/api/character.md", include_str!("../../../docs/api/character.md")),
    ("docs/api/vehicles.md", include_str!("../../../docs/api/vehicles.md")),
    ("docs/api/cloth.md", include_str!("../../../docs/api/cloth.md")),
    ("docs/api/trails.md", include_str!("../../../docs/api/trails.md")),
    ("docs/api/drawing.md", include_str!("../../../docs/api/drawing.md")),
    ("docs/api/ui.md", include_str!("../../../docs/api/ui.md")),
    ("docs/api/ui-layout.md", include_str!("../../../docs/api/ui-layout.md")),
    ("docs/api/fbx.md", include_str!("../../../docs/api/fbx.md")),
    ("docs/api/animation-machine.md", include_str!("../../../docs/api/animation-machine.md")),
    ("docs/api/camera-rigs.md", include_str!("../../../docs/api/camera-rigs.md")),
    ("docs/api/ik.md", include_str!("../../../docs/api/ik.md")),
    ("docs/api/bench-report.md", include_str!("../../../docs/api/bench-report.md")),
    ("docs/api/world-streaming.md", include_str!("../../../docs/api/world-streaming.md")),
    ("docs/api/decals.md", include_str!("../../../docs/api/decals.md")),
    ("docs/api/reflection-probes.md", include_str!("../../../docs/api/reflection-probes.md")),
    ("docs/api/input-audio.md", include_str!("../../../docs/api/input-audio.md")),
    ("docs/api/video.md", include_str!("../../../docs/api/video.md")),
    ("docs/api/networking.md", include_str!("../../../docs/api/networking.md")),
    ("docs/api/assets.md", include_str!("../../../docs/api/assets.md")),
    ("docs/api/save-misc.md", include_str!("../../../docs/api/save-misc.md")),
    ("docs/api/tooling.md", include_str!("../../../docs/api/tooling.md")),
    ("docs/api/editor-extensions.md", include_str!("../../../docs/api/editor-extensions.md")),
    ("docs/api/lint.md", include_str!("../../../docs/api/lint.md")),
    ("docs/api.json", include_str!("../../../docs/api.json")),
    ("llms.txt", include_str!("../../../llms.txt")),
];

/// Editor setup for luau-lsp, written only when missing (the user may change them).
const EDITOR: &[(&str, &str)] = &[(".luaurc", LUAURC), (".vscode/settings.json", VSCODE)];

/// `require("@game/src/x")` resolves from the game folder, like the engine does. Engine callbacks
/// (`function start()`, `update`, ...) are called by name, so "unused function" warnings are off.
const LUAURC: &str = r#"{
    "languageMode": "nonstrict",
    "lint": {
        "FunctionUnused": false
    },
    "aliases": {
        "game": "."
    }
}
"#;

/// VS Code + "Luau Language Server" (JohnnyMorganz.luau-lsp): the Spark API from docs/spark.d.luau.
const VSCODE: &str = r#"{
    "luau-lsp.platform.type": "standard",
    "luau-lsp.types.definitionFiles": {
        "@spark": "docs/spark.d.luau",
        "@editor": "docs/editor.d.luau"
    },
    "luau-lsp.sourcemap.enabled": false,
    "luau-lsp.require.mode": "relativeToFile",
    "files.associations": {
        "*.luau": "luau"
    }
}
"#;

const ASSET_DIRS: &[&str] = &["textures", "sounds", "models", "shaders", "fonts"];

fn write_file(p: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create '{}': {e}", parent.display()))?;
    }
    std::fs::write(p, text).map_err(|e| format!("cannot write '{}': {e}", p.display()))
}

/// Engine docs are always overwritten (they belong to the engine); AGENTS.md and the editor setup only if
/// missing (the user may edit them).
pub fn write_docs(dir: &Path) -> Result<(), String> {
    for (rel, text) in DOCS {
        write_file(&dir.join(rel), text)?;
    }
    for (rel, text) in [("AGENTS.md", AGENTS), ("CLAUDE.md", CLAUDE)].iter().chain(EDITOR) {
        let p = dir.join(rel);
        if !p.exists() {
            write_file(&p, text)?;
        }
    }
    Ok(())
}

/// "1.0" for engine 1.0.3: the API version a new game targets.
pub fn engine_minor() -> String {
    spark_core::VERSION.split('.').take(2).collect::<Vec<_>>().join(".")
}

/// Which starter game `spark new` writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Template {
    #[default]
    D3,
    D2,
    App,
    Empty,
}

impl Template {
    pub const NAMES: &[&str] = &["3d", "2d", "app", "empty"];

    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "3d" => Ok(Self::D3),
            "2d" => Ok(Self::D2),
            "app" => Ok(Self::App),
            "empty" => Ok(Self::Empty),
            other => Err(format!("unknown template '{other}' (use {})", Self::NAMES.join(", "))),
        }
    }
}

pub fn write_template(dir: &Path, title: &str) -> Result<(), String> {
    write_template_kind(dir, title, Template::default())
}

// The public examples are the exact sources used by both creation paths.
fn starter_sources(kind: Template) -> Vec<(&'static str, &'static str)> {
    macro_rules! source {
        ($folder:literal,$file:literal) => {
            ($file, include_str!(concat!("../../../examples/", $folder, "/", $file)))
        };
    }
    match kind {
        Template::D3 => vec![
            source!("3d", "main.luau"),
            source!("3d", "scenes/main.scene"),
            source!("3d", "src/spinner.luau"),
            ("tests/template_smoke.luau", include_str!("starters/3d.luau")),
        ],
        Template::D2 => vec![source!("2d", "main.luau")],
        Template::App => vec![source!("app", "main.luau"), ("tests/template_smoke.luau", include_str!("starters/app.luau"))],
        Template::Empty => vec![source!("empty", "main.luau")],
    }
}

/// Only exact starter paths, never a global ban on tests/, Markdown or Luau.
/// A manifest is the single source of truth for native, web and the export plan.
fn authoring_file(path: &str) -> bool {
    path == "tests/template_smoke.luau"
}

/// Inspect the entry itself. Reject symlinks and other Windows reparse points, including junctions.
fn plain(path: &Path) -> Option<std::fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    (!link).then_some(meta)
}

/// Exact generator-owned files still present in an older player's export.
/// Advisory only: never change a manifest on open, infer ownership by filename
/// alone, or inspect a symlink / junction to a file outside the project.
pub fn starter_export_hints(dir: &Path, manifest: &crate::Manifest) -> Vec<(&'static str, spark_core::file_tx::Revision)> {
    use std::collections::BTreeMap;
    if !plain(dir).is_some_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let mut known: BTreeMap<&'static str, Vec<&'static str>> = BTreeMap::new();
    known.insert("AGENTS.md", vec![AGENTS]);
    known.insert("CLAUDE.md", vec![CLAUDE]);
    for &(path, text) in DOCS {
        if path == "llms.txt" {
            known.insert(path, vec![text]);
        }
    }
    for kind in Template::NAMES.iter().filter_map(|name| Template::parse(name).ok()) {
        for (path, text) in starter_sources(kind) {
            if authoring_file(path) {
                known.entry(path).or_default().push(text);
            }
        }
    }
    let title = manifest.display_title(dir);
    let mut hints = Vec::new();
    for (name, variants) in known {
        if manifest.exclude.iter().any(|entry| {
            let path = entry.trim_matches('/');
            name == path || name.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))
        }) {
            continue;
        }
        let path = dir.join(name);
        if name.starts_with("tests/") && !plain(&dir.join("tests")).is_some_and(|m| m.is_dir()) {
            continue;
        }
        // No arbitrary large reads on Settings open. Compare only small, plain
        // text candidates, treating a Git CRLF checkout as the same template.
        if !plain(&path).is_some_and(|m| m.is_file() && m.len() <= 64 * 1024) {
            continue;
        }
        let Ok(current) = std::fs::read_to_string(path) else { continue };
        let text = current.replace("\r\n", "\n");
        if variants.iter().any(|v| v.replace("{TITLE}", &title).replace("\r\n", "\n") == text) {
            hints.push((name, spark_core::file_tx::Revision::of(current.as_bytes())));
        }
    }
    hints
}

pub fn write_template_kind(dir: &Path, title: &str, kind: Template) -> Result<(), String> {
    let title = title.replace('"', "'");
    let sources = starter_sources(kind);
    // CLI creation can also target a partially populated folder. Do not start
    // excluding an author's own readme or test just because its name matches.
    let generated = ["CLAUDE.md", "llms.txt"]
        .into_iter()
        .chain(sources.iter().map(|(name, _)| *name).filter(|name| authoring_file(name)))
        .filter(|name| dir.join(name).symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));
    let excluded: toml_edit::Array = ["AGENTS.md", "docs"].into_iter().chain(generated).collect();
    let toml = TOML.replace("{EXCLUDE}", &excluded.to_string()).replace("{SPARK}", &engine_minor()).replace("{TITLE}", &title);
    let mut files: Vec<_> = sources.into_iter().map(|(path, text)| (path, text.replace("{TITLE}", &title))).collect();
    files.push(("game.toml", toml));
    files.extend([(".gitignore", GITIGNORE.into()), (".gitattributes", GITATTRIBUTES.into())]);
    for (rel, text) in files {
        let p = dir.join(rel);
        if !p.exists() {
            if p.extension().is_some_and(|e| e == "scene" || e == "prefab") {
                spark_core::file_tx::save(&p, None, text.as_bytes()).map_err(|e| e.to_string())?;
            } else {
                write_file(&p, &text)?;
            }
        }
    }

    write_docs(dir)?;
    for d in ASSET_DIRS {
        let p = dir.join("assets").join(d);
        std::fs::create_dir_all(&p).map_err(|e| format!("cannot create '{}': {e}", p.display()))?;
        let keep = p.join(".gitkeep");
        if !keep.exists() {
            let _ = std::fs::write(keep, "");
        }
    }
    Ok(())
}

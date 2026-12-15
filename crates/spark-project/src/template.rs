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

const MAIN: &str = r##"-- {TITLE}: entry point. Keep this file short - it only wires the modules in src/ together.
-- Run:   spark .          (saving any file reloads the game instantly)
-- Ship:  spark build .    (one .exe with everything inside)

local Level = require("./src/level")
local Player = require("./src/player")
local Hud = require("./src/hud")

local player

function start()
    Level.build()
    player = Player.new(vec3(0, 0.5, 0))
end

function update(dt)
    player:update(dt)
end

function render()
    Hud.draw(player)
end
"##;

const LEVEL: &str = r##"-- The world: light, ground and a few props.

local Level = {}

local PROPS = 8

function Level.build()
    background("#9cc8f0")
    sun(vec3(-0.5, -1, -0.3))
    ambient("#4a5068")
    spawn(Mesh.plane(30), "#5a8f4e")
    for i = 1, PROPS do
        local a = i / PROPS * math.pi * 2
        spawn(Mesh.cube(), "#c8873a", { position = vec3(math.cos(a) * 6, 0.5, math.sin(a) * 6) })
    end
end

return Level
"##;

const PLAYER: &str = r##"-- The player: WASD to move, the camera follows.

local Player = {}
Player.__index = Player

local SPEED = 5
local CAMERA_OFFSET = vec3(0, 6, 9)

export type Player = typeof(setmetatable({} :: { body: any, walked: number }, Player))

function Player.new(position: vector): Player
    local self = setmetatable({}, Player)
    self.body = spawn(Mesh.cube(), "#e04848", { position = position, scale = vec3(0.6, 1, 0.6) })
    self.walked = 0
    return self
end

function Player.update(self: Player, dt: number)
    local move = vec3(0, 0, 0)
    if input.down("w") then move += vec3(0, 0, -1) end
    if input.down("s") then move += vec3(0, 0, 1) end
    if input.down("a") then move += vec3(-1, 0, 0) end
    if input.down("d") then move += vec3(1, 0, 0) end
    -- gamepad left stick (0 inside the dead zone, up = +1)
    move += vec3(input.pad_axis("left_x"), 0, -input.pad_axis("left_y"))
    if length(move) > 0 then
        local step = (if length(move) > 1 then normalize(move) else move) * SPEED * dt
        self.body.position += step
        self.walked += length(step)
    end
    camera.position = self.body.position + CAMERA_OFFSET
    camera:look_at(self.body)
end

return Player
"##;

const HUD: &str = r##"-- 2D overlay, drawn every frame from render().

local Hud = {}

function Hud.draw(player)
    draw.text(string.format("walked: %.1f m", player.walked), 20, 20, { size = 28, shadow = true })
    draw.text("WASD / left stick - move", 20, 56, { size = 18, color = "#ffffffaa" })
end

return Hud
"##;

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

/// The starter scenario test of the 2D template: a 2D game is tested through what it draws.
const TEST_2D: &str = r##"-- Scenario test: plays the game headless and checks what it drew. Run: spark test .

test.step("the HUD shows the score")
test.wait_text("Coins: 0")
test.step("move left, then up to collect the first coin")
-- From (640, 560) to the coin's column at x = 300, at 420 pixels/s.
test.hold("a", 0.8)
test.press("w")
test.wait_until(function() return test.sees_exact("Coins: 1") end, 1, "the first coin should increase the score")
test.release("w")
"##;

/// The starter scenario test of the 3D template (`spark test .`): shows an agent what a test looks like.
const TEST_3D: &str = r##"-- Scenario test: plays the game headless and checks the result. Run: spark test .
-- Keep one scenario per mechanic and extend it as the mechanic grows; see "Scenario tests" in docs/SPARK_API.md.

test.step("the player walks right and the camera follows")
test.wait(0.2)
local start_x = camera.position.x
test.hold("d", 1)
test.expect(camera.position.x > start_x + 3, "the camera should follow the player to the right")
"##;

/// Claude Code reads CLAUDE.md; the rules live in AGENTS.md.
const CLAUDE: &str = "# CLAUDE.md\n\nRead AGENTS.md for the game workflow.\n";

const GITIGNORE: &str = "dist/\nscreenshots/\nerror.log\n.spark-packages.guard\n.spark-packages.lock\n.spark-packages.marker-tmp\n.spark-install-*/\n.spark-package-scratch-*/\n.spark-registry/\n.spark-write.guard\n.spark-write-*.tmp\n";
const GITATTRIBUTES: &str = "# Spark's package lock records exact bytes.\n/packages/** -text\n/spark.lock -text\n";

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
    ("docs/API_REFERENCE.md", include_str!("../../../docs/API_REFERENCE.md")),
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
        "@spark": "docs/spark.d.luau"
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
    /// A small 3D scene with a player, a level and a HUD, one module per system (the default).
    #[default]
    D3,
    /// A 2D game drawn only with `draw.*`.
    D2,
    /// Only the skeleton: `main.luau` with the callbacks, `game.toml`, the folders and the docs.
    Empty,
    /// A level in a scene file (`scenes/main.scene`, edited in Spark Editor or as text) with a script on an object.
    Scene,
    /// A platformer using Tiled terrain and the 2D character controller.
    Platformer,
    /// A top-down shooter in 2D.
    TopDown,
    /// A Sokoban puzzle on a grid with undo.
    Puzzle,
    /// A first-person shooter: mouse look, WASD, ray shots.
    Fps,
    /// A host/client game with replicated player cubes.
    Multiplayer,
    /// A desktop application: ui.* widgets, a scrolling list and saved data.
    App,
    /// A lap race: a raycast-wheel car, checkpoints, a follow camera and a saved best lap.
    Racing,
    /// A third-person character: an orbit camera with collision, jumping and a small level.
    ThirdPerson,
}

// Discovery and parsing use exactly the same spellings, in the same public order.
macro_rules! template_names {
    ($($kind:ident => $name:literal),+ $(,)?) => {
        /// The values of `spark new --template`.
        pub const NAMES: &[&str] = &[$($name),+];

        /// A template name of `spark new --template` (see [`Template::NAMES`]).
        pub fn parse(name: &str) -> Result<Self, String> {
            match name {
                $($name => Ok(Self::$kind),)+
                other => Err(format!("unknown template '{other}' (use {})", Self::NAMES.join(", "))),
            }
        }
    };
}

impl Template {
    template_names! {
        D3 => "3d",
        D2 => "2d",
        Empty => "empty",
        Scene => "scene",
        Platformer => "platformer",
        TopDown => "topdown",
        Puzzle => "puzzle",
        Fps => "fps",
        Multiplayer => "multiplayer",
        App => "app",
        Racing => "racing",
        ThirdPerson => "thirdperson",
    }
}

const MAIN_2D: &str = r##"-- {TITLE}: a 2D game drawn with draw.* only. Coordinates are virtual pixels: origin top-left, Y down.
-- Run:   spark .          (saving any file reloads the game instantly)
-- Ship:  spark build .    (one .exe with everything inside)

local SPEED = 420
local player = { x = 640, y = 560, size = 40 }
local score = 0
local coin = { x = 300, y = 300, r = 14 }

local function move_coin()
    coin.x = 60 + math.random() * (screen.width - 120)
    coin.y = 60 + math.random() * (screen.height - 200)
end

function update(dt)
    local dx, dy = 0, 0
    if input.down("a") or input.down("left") then dx -= 1 end
    if input.down("d") or input.down("right") then dx += 1 end
    if input.down("w") or input.down("up") then dy -= 1 end
    if input.down("s") or input.down("down") then dy += 1 end
    dx += input.pad_axis("left_x")
    dy -= input.pad_axis("left_y")
    player.x = math.clamp(player.x + dx * SPEED * dt, 0, screen.width)
    player.y = math.clamp(player.y + dy * SPEED * dt, 0, screen.height)
    local ox, oy = player.x - coin.x, player.y - coin.y
    if ox * ox + oy * oy < (player.size * 0.5 + coin.r) ^ 2 then
        score += 1
        move_coin()
    end
end

function render()
    draw.rect(player.x, player.y, player.size, player.size, "#5ad1ff", { align = "center" })
    draw.circle(coin.x, coin.y, coin.r, "#ffd34d")
    draw.text("Coins: " .. score, 20, 20, { size = 32, shadow = true })
    draw.text("WASD / arrows / left stick - move", 20, 62, { size = 18, color = "#ffffffaa" })
end
"##;

const MAIN_EMPTY: &str = r##"-- {TITLE}: entry point. Keep this file short - move systems into src/ modules (require("./src/name")).
-- Run:   spark .          (saving any file reloads the game instantly)
-- Ship:  spark build .    (one .exe with everything inside)

function start()
    -- build the world here: spawn(...), camera, lights
end

function update(dt)
    -- game logic, once per frame
end

function render()
    -- 2D overlay: draw.text(...), draw.rect(...)
end
"##;

const MAIN_SCENE: &str = r##"-- {TITLE}: the level lives in scenes/main.scene (open it in Spark Editor, or edit the text).
-- Behaviour is in scripts attached to objects (src/spinner.luau) and here.
-- Run:   spark .          (saving any file reloads the game instantly)
-- Ship:  spark build .    (one .exe with everything inside)

function start()
    scene.load("scenes/main.scene", { replace = true })
end

function render()
    draw.text("{TITLE}", 20, 20, { size = 28, shadow = true })
end
"##;

const SPINNER: &str = r##"-- A script attached to an object (see [node.script] in scenes/main.scene). `self` is this object's instance:
-- the props below (set per object in the scene), `self.object`, and anything you store on it.

local Spinner = {}
Spinner.props = { speed = 1 }   -- turns per ~6 seconds; shown in the editor's inspector

function Spinner:update(dt)
    self.object:rotate_y(self.speed * dt)
end

return Spinner
"##;

const MAIN_SCENE_FILE: &str = r##"# The first level. Edit it in Spark Editor (spark editor .) or as text; `spark check .` validates it.
[scene]
format_version = 2

[environment]
ambient = "#4a5068"
background = "#9cc8f0"

[environment.sun]
direction = [-0.5, -1, -0.3]

[[node]]
id = "camera"
name = "Camera"

[node.transform]
position = [0, 4, 9]
rotation = [-20, 0, 0]

[node.camera]

[[node]]
id = "ground"
name = "Ground"

[node.mesh]
primitive = "plane"
width = 30.0
depth = 30.0

[node.material]
color = "#5a8f4e"

[[node]]
id = "crate"
name = "Crate"

[node.transform]
position = [0, 0.5, 0]

[node.mesh]
primitive = "cube"
size = 1.0

[node.material]
color = "#c8873a"

[node.script]
path = "src/spinner.luau"

[node.script.props]
speed = 1.0
"##;

/// The starter scenario test of the scene template.
const TEST_SCENE: &str = r##"-- Scenario test: plays the game headless and checks the result. Run: spark test .

test.step("the level is loaded from scenes/main.scene")
test.wait(0.1)
local crate = test.find("Crate")
test.expect(crate ~= nil, "the scene has a Crate")
test.step("the script on the crate turns it")
local before = crate.rotation.y
test.wait(0.5)
test.expect(crate.rotation.y ~= before, "src/spinner.luau should rotate the crate")
"##;

/// Writes the default (3D) starter game; see [`write_template_kind`].
pub fn write_template(dir: &Path, title: &str) -> Result<(), String> {
    write_template_kind(dir, title, Template::D3)
}

fn starter_sources(kind: Template) -> crate::genres::Files {
    match kind {
        Template::D3 => vec![
            ("main.luau", MAIN),
            ("src/level.luau", LEVEL),
            ("src/player.luau", PLAYER),
            ("src/hud.luau", HUD),
            ("tests/template_smoke.luau", TEST_3D),
        ],
        Template::D2 => vec![("main.luau", MAIN_2D), ("tests/template_smoke.luau", TEST_2D)],
        Template::Empty => vec![("main.luau", MAIN_EMPTY)],
        Template::Scene => vec![
            ("main.luau", MAIN_SCENE),
            ("scenes/main.scene", MAIN_SCENE_FILE),
            ("src/spinner.luau", SPINNER),
            ("tests/template_smoke.luau", TEST_SCENE),
        ],
        Template::Platformer => crate::genres::platformer(),
        Template::TopDown => crate::genres::topdown(),
        Template::Puzzle => crate::genres::puzzle(),
        Template::Fps => crate::genres::fps(),
        Template::Multiplayer => crate::genres::multiplayer(),
        Template::App => crate::genres::app(),
        Template::Racing => crate::genres::racing(),
        Template::ThirdPerson => crate::genres::thirdperson(),
    }
}

/// Only exact starter paths, never a global ban on tests/, Markdown or Luau.
/// A manifest is the single source of truth for native, web and the export plan.
fn authoring_file(path: &str) -> bool {
    matches!(path, "tests/template_smoke.luau" | "tests/duel.luau" | "README.md")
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
    if kind == Template::Platformer {
        crate::genres::platformer_assets(dir)?;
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

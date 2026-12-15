<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/spark-logo-white.png">
    <img src="docs/assets/spark-logo-dark.png" alt="SPARK" width="520">
  </picture>
</p>

<p align="center">
  <b>A modular, code-first game engine built from scratch for making games with AI.</b><br>
  Rust + wgpu core &middot; game code in Luau &middot; native executables, no browser.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MPL--2.0-blue" alt="License: MPL-2.0"></a>
</p>

<p align="center">
  English &middot; <a href="README.ru.md">Русский</a>
</p>

---
> Spark 1.0.0 is a preview for Windows 10/11 x64, distributed as-is. The Linux x64 preview
> includes the CLI and editor. Linux desktop testing on real hardware is not yet complete.
> The macOS release is postponed. See [Platforms](#platforms) and [Status](#status).

## Why

Modern models can already generate working games: low-poly 3D, sprites, procedural sound, game logic.
But almost always they do it in HTML + JS / Three.js, inside a browser, and the browser is a bad home for games:

- **Performance.** Getting Three.js or Pixi to run without micro-stutters on any hardware is a fight you lose.
- **No native builds.** The browser is a sandbox: no real `.exe`, no control over memory, no direct path to the GPU.
- **Distribution.** An HTML game is awkward to ship to Steam or itch.io, and it renders differently in every browser.

**Spark** gives the AI a native, fast runtime instead, driven by **Luau** - a small, well-known language that
models read and write very well. The goal: your AI agent builds a complete project on its own - from assets to
gameplay - and you get a native window and a single executable to share. Writing games by hand is, of course,
also allowed.

Spark does not try to compete with Unity, Unreal or Godot. It has a different job: be the best target for AI-written games.

## Built for AI agents

- **Small, imperative API with one way to do things.** [docs/AI_GUIDE.md](docs/AI_GUIDE.md) is the short start for a
  model. The [game API guide](docs/SPARK_API.md) explains each system, and [recipes](docs/GAME_RECIPES.md) show working examples.
- **Every project carries its own docs.** `spark new` writes `AGENTS.md` and the API reference of the exact engine
  version into the game folder, so any coding agent (Claude Code, Codex, Cursor, ...) knows the rules without setup.
- **The agent can see what it made.** Headless runs render frames to PNG and dump the scene as text
  (`--headless --frames N --screenshot shot.png --dump-scene`) - no window, no human needed.
- **Errors that say how to fix them.** Unknown keys, options and names fail loudly with `file:line`, the allowed
  values and a hint. A headless run with an error exits with code 1.
- **Hot reload.** Save a module or a shader and it is swapped in the running game; saving `main.luau` restarts the game.
- **Scenario tests.** `spark test` plays the game headless with scripted input (`test.tap`, `test.wait`,
  `test.find`, snapshots of the world), so an agent proves a bug and its fix instead of guessing.
- **Code or scenes.** A game can be all code, or keep its levels in text files (`.scene`, `.prefab`) that the agent, git and the
  [Spark Editor](#spark-editor) read and write alike.

## Features

| Module | What you get |
|---|---|
| **Render** | wgpu (Vulkan / DirectX 12 / Metal). 3D meshes and primitives, glTF 2.0 models with skins and animations, state machines, root motion and IK, particles, sun (cascaded shadows) / point / spot lights, optional PBR materials (metallic / roughness, normal maps, emissive), mesh LOD, gradient or cubemap sky with image-based lighting, fog, HDR scene, built-in post effects (bloom, tonemapping, SSAO, depth of field, motion blur, color grading, TAA, FXAA, vignette, film grain, chromatic aberration; all off by default), your own WGSL surface and full-screen post shaders with hot reload ([docs/SPARK_SHADERS.md](docs/SPARK_SHADERS.md)), low internal resolution for weak PCs |
| **2D** | immediate-mode drawing: sprites and sprite sheets, text with any TTF/OTF font, shapes, transforms, UI and in-scene layers, immediate-mode UI widgets (buttons, sliders, checkboxes, panels, progress bars) |
| **Script** | Luau runtime with hot reload, modules (`require`), timers, coroutine tasks with `wait`, tweens |
| **Input** | full keyboard (punctuation, numpad, F1-F24), text input with IME, key repeat, mouse with side buttons and FPS mouse lock, gamepads with hot-plug |
| **Audio** | wav / ogg / mp3 / flac, 3D positional sound, fades, mixer buses (music / sfx / ui ...), layered music |
| **Events** | events with priorities, one-shot listeners, per-object events, deferred events, collision events |
| **Physics** | rapier3d: dynamic / kinematic / static bodies, collision layers, joints, character controller, raycasts, overlap and sweep queries, collision events, picking against rendered meshes, navigation (walkable grid, paths, agents) |
| **Ship** | `spark build` packs the game into **one executable** (+ zip). Save files, fullscreen, window icon, splash |
| **Tools** | `spark check` (headless error report, `--json`), `spark test` (scenario tests with snapshots), `spark new --list-templates`, `spark screenshot / inspect / diagnose / map / logs / profile / bench / golden / diff / state-diff / replay / assets / import / schema`, `spark mcp` (tools for AI agents), `spark docs`, [Spark Editor](#spark-editor), Discord Rich Presence |

## Install

Spark is currently distributed from [source](#build-from-source). To make a Windows preview archive, run the
[desktop gate](docs/dev/RELEASING.md) and take `spark-windows-x64.zip` and its checksum from `target/release-gate/public/`
after the `--public --snapshot` gate passes. Verify the archive with PowerShell.

```powershell
Get-FileHash .\spark-windows-x64.zip -Algorithm SHA256
```

Compare the result with the first field in `spark-windows-x64.zip.sha256`. If the checksum is missing or does not
match, do not install the archive. The same check is `sha256sum <archive>` on Linux and `shasum -a 256 <archive>` on
macOS. No Linux or macOS archive has passed native release acceptance yet; build from source for them ([Platforms](#platforms)).

Extract the archive into a folder such as `%LOCALAPPDATA%\Spark\bin` (on Windows) or `~/.local/bin` once you have
built it on Linux or macOS, and add it to your user `PATH`. Keep `spark` and `spark-editor` (both `.exe` on Windows) together in that folder.

The optional installers compare both versions and revisions before replacing either executable. A legacy pair without
revisions is compared by version only. To install a CLI-only archive, set `SPARK_CLI_ONLY=1` and choose a `SPARK_BIN`
without an installed editor.

`spark update` updates project packages. Engine self-update (`spark update --self`) is disabled in the preview. To update, verify and unpack the new archive into a separate folder
before switching your `PATH`, so the previous version stays available. The archive's `.sha256` detects corruption,
not a compromised release. The binaries are not code-signed, and your OS may warn about an unknown publisher.

Open a new terminal, then:

```
spark new mygame          # a working game in the recommended layout (spark new --list-templates)
spark mygame              # run it; edit any file and it reloads
spark check mygame        # find script errors without a window (scripts / AI agents; --json)
spark test mygame         # scenario tests in tests/*.luau, headless
spark build mygame        # dist/mygame(.exe) - one file with everything inside
spark editor              # open Spark Editor
```

`spark --version` reports the engine version and, in a desktop-gate build, the source commit.
`spark new --list-templates` lists the templates available in that build. See
[Spark Editor](#spark-editor) for the editing workflow.

### Platforms

| OS | Status | Graphics | Notes |
|---|---|---|---|
| Windows 10/11 x64 | supported desktop target; no desktop-gate run for this commit is recorded in the repository (see [Status](#status)) | DirectX 12 / Vulkan | player builds hide the console window |
| Linux x64 (X11 and Wayland) | development build, desktop unverified | Vulkan | build from source; requires ALSA, libudev, D-Bus (`libdbus-1.so.3`) and libstdc++ |
| macOS 11+ Apple Silicon | release postponed | Metal | build from source; `spark build --app` also makes a `.app` bundle |
| others (Linux arm64, Intel Mac, ...) | not shipped | | build from source |

The Linux x64 preview at `43db394` passed command-line checks on Debian 13. Both binaries require
symbols from glibc 2.38 and libstdc++ (`GLIBCXX_3.4.29`). These are minimum symbol versions for
that build, not a guarantee that every distribution with those libraries can run the editor.

The lit surface shader needs 19 sampled textures per stage. The current wgpu OpenGL backend
exposes only 16, so it is not a fallback. For `SPK-1501`, clear `WGPU_BACKEND`, check the desktop
graphics driver and run `spark doctor`.

`spark build` makes the executable for the OS it runs on: `Name.exe` + `Name.zip` on Windows, `Name` (executable bit set)
+ `Name.tar.gz` on Linux, `Name` + `Name.zip` (optionally `Name.app`) on macOS. To ship to all three, run it on each
system.

The desktop gate builds and verifies one archive per platform ([tools/release-matrix.toml](tools/release-matrix.toml)).
To check an unmodified export of your commit, run `python tools/verify.py --public --quick`. Replace `--quick`
with `--snapshot` for the installed [public desktop preview](docs/dev/RELEASING.md#public-preview).
On Windows, add `--windows-graphics` to compare Vulkan and DX12 against the same approved images.
Full Linux and macOS snapshots require hardware Vulkan and Metal respectively; a software or virtual adapter
can help debug rendering but does not establish native desktop support.
Run checks locally. A [clean VM or second desktop](docs/dev/RELEASING.md#second-desktop-test-the-actual-archive-without-a-checkout)
can check the packaged files. A VM without hardware graphics cannot certify desktop support.
See [preview scope](docs/dev/RELEASING.md#current-preview-scope), [open risks](docs/dev/ROADMAP.md#open-risks)
and [platform blockers](docs/dev/ROADMAP.md#external-blockers). A gate report applies only to its recorded build.

### Build from source

The engine and the `spark` command line need [Rust](https://rustup.rs) 1.89+ (Spark Editor needs 1.95+, see below).
On Windows, install the Visual Studio Build Tools Desktop development with C++ workload with the x64 MSVC
headers and libraries and a Windows SDK. Use an x64 Developer PowerShell if Cargo cannot locate the tools.
On Linux, install the desktop development packages and the tools for headless checks:

```sh
# Debian / Ubuntu
sudo apt install libasound2-dev libudev-dev libxkbcommon-dev libdbus-1-dev libwayland-dev \
    pkg-config mesa-vulkan-drivers xvfb xauth
# Fedora
sudo dnf install alsa-lib-devel systemd-devel libxkbcommon-devel dbus-devel wayland-devel \
    pkgconf-pkg-config mesa-vulkan-drivers xorg-x11-server-Xvfb
```

The standalone `spark-script` tests link the Wayland client library even under X11. Check its build flags
with `pkg-config --cflags --libs wayland-client`. You do not need to start a Wayland session for this check.

```
git clone https://github.com/dimskoff/Spark.git
cd Spark
cargo build --release -p spark-cli
target/release/spark new mygame
```

## Spark Editor

An optional desktop app for working on a game, built with egui.

![Scene editor](docs/assets/scene-editor.png)

- scene editor for `.scene` / `.prefab`: hierarchy, gizmos, inspector, prefabs with overrides, undo, drafts after a crash; edits reach the
  running game ([crates/spark-editor/README.md](crates/spark-editor/README.md))
- project manager (recent projects, new game from a template, open folder), English and Russian UI
- dockable panels: file explorer, code editor with Luau highlighting, console, problems (`spark check`), debugger,
  scene tree and a viewport that draws the game on the editor's GPU (fly camera, Play / Pause / Step / Stop)
- previews of images (zoom, pan, pixel picker), sounds (waveform, playback) and glTF models (orbit view, animations)
- F5 starts Play in the viewport. Choose Run in a separate window for the external debugger. A live link (`spark-devtools`, TCP on localhost)
  shows stats and the scene of the running game and can pause, step and reload it

It is a separate program installed next to `spark` (the release archives include it): `spark editor [path/to/game]`
starts it. Pass a project file to go straight to it: `spark editor mygame/assets/terrain/valley.tmj` opens
that map and selects it in the Project panel. Scripts, scenes, prefabs and previewable assets work too.
Other files are selected without launching an external program. To build it from source you need Rust 1.95+:

```
cargo build --release -p spark-cli -p spark-editor
target/release/spark editor mygame
```

## Quick start

Minimal game (`main.luau`):

```lua
local cube

function start()
    spawn(Mesh.plane(20), "green")
    cube = spawn(Mesh.cube(), "orange", { position = vec3(0, 0.5, 0) })
end

function update(dt)
    local speed = if input.down("space") or input.pad_down("a") then 4 else 1
    cube:rotate_y(dt * speed)
end
```

Examples in this repo (see [examples/README.md](examples/README.md); agents: `spark api search <word>`, `spark mcp`, `spark doctor`):

```
target/release/spark examples/2d                 # Fly a kite through three rings
target/release/spark examples/3d                 # Deliver a parcel by cable car
target/release/spark examples/games/owl-shift    # Plan a rooftop glide
target/release/spark examples/games/moonwake     # Guide a crane through the wind bells
cargo run --locked -p hello                      # Light five lanterns with one key in Rust
```

## Working with an AI agent

1. `spark new mygame` and open the folder in your agent.
2. Describe the game. The agent starts with `AGENTS.md` and the short guide in the game folder, then looks up the API it needs.
   See the [documentation index](docs/README.md). Over MCP, `spark mcp` serves every tool the loop needs: [docs/MCP.md](docs/MCP.md)
   catalogues all of them with their arguments and a working call. The mistakes that cost an agent the most time, each with
   the command that reveals it, are in [docs/PITFALLS.md](docs/PITFALLS.md).
3. It checks itself with `spark check . --json` (errors as `file:line`),
   `spark test .` (scenario tests: reproduce a bug first, then fix it) and
   `spark . --headless --frames 120 --screenshot shot.png` (looks at the picture).
   Editors with luau-lsp type-check the code against `docs/spark.d.luau`.
4. You play with `spark .` - saving reloads the game.
5. `spark build .` gives you one `.exe` to send to friends or upload to itch.io.

After updating the engine, `spark docs mygame` refreshes the API reference inside the game.

## Command line

`spark --help` prints this overview with every flag. Run, author, ship:

```
spark path/to/game [flags]              run a game (folder with main.luau, or the .luau file)
spark editor [project-or-file]          open a project, a file in it or the welcome screen
spark editor --version [--json]         query the installed editor without opening a window
spark new path/to/game                  new game with the recommended layout: main.luau, src/, assets/, game.toml, AGENTS.md, docs/
      [--template NAME]   template (default 3d)
spark docs path/to/game                 write the API docs + AGENTS.md (for AI agents) into a game
spark serve path/to/game [--port N] [--public] [--input FILE]   run the game as a dedicated server (no window or GPU)
spark build path/to/game [--out DIR] [--loose] [--no-zip] [--json]   one executable with everything inside (+ .zip / .tar.gz)
      [--app] [--skip-check] [--allow-broken] [--check-frames N]     macOS .app; package unvalidated; package with errors; validate N frames
spark build --web path/to/game [--out DIR] [--json]   experimental WebGPU export: a folder to serve over HTTP (needs a source checkout)
```

Check and measure:

```
spark check path/to/game [--frames N] [--seed N] [--json] [--replay FILE] [--types]   script errors, no window or GPU
spark bake-gi path/to/game --out assets/rooms.sparkgi [--room 1..4] [--frames N] [--json]   bake all fixed GI grids or one streamed room
spark test path/to/game [NAME...] [--update] [--json] [--max-time SECONDS]   scenario tests (tests/*.luau), snapshots in tests/snapshots/
spark diagnose path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--object NAME] [--json]   why objects are invisible, still or broken (SPK- codes)
spark profile path/to/game [--frames N] [--json]   per-system CPU time of a headless run (default 60 frames)
spark bench path/to/game [--frames N] [--size WxH] [--json]   frame times over many frames, p50 / p95 / p99 / max
spark golden path/to/game [--update] [--tolerance T] [--json]   compare a render with tests/golden.png
spark diff a.png b.png [--tolerance T] [--out diff.png] [--json]   compare two images
```

Look at a run:

```
spark screenshot path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--out FILE] [--json] [--replay FILE]   render a PNG headless
spark inspect path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--screenshot FILE] [--json] [--replay FILE]   dump the scene after N frames
spark map path/to/game [--frames N] [--summary] [--json]   the scene for an agent: objects grouped by role, scripts, prefabs
spark logs path/to/game [--tail N] [--json]   what the last run wrote: error.log and other *.log files, newest first
spark state-diff a.json b.json [--json]   what changed between two "spark inspect --json" reports (exit 1 when they differ)
spark replay record path/to/game --out FILE [--frames N] [--seed N] [--size WxH] [--input FILE] [--screenshot FILE] [--fixed-dt S] [--json]
spark replay verify FILE [--game DIR] [--json]   replay it and compare the state and image hashes (exit 0 reproduced, 1 different, 2 not a replay file)
```

Look things up, keep files current:

```
spark api search <words> | show <name> | list [--json]   look the Luau API up
spark schema [--json]                   the machine-readable contract: components (type, unit, default), events, globals
spark doctor [path/to/game] [--json]    check the GPU (adapter, backend, device type), editor, luau-lsp and game docs
spark migrate <path>... [--check] [--json]   bring .scene / .prefab files (or a folder of them) to the current format
spark world split <scene> [--cell METERS] [--out DIR] [--json]   split a scene into streamed cell_X_Z.scene files + world.toml
spark assets [path/to/game] [--update] [--check] [--json]   asset ids, SHA-256, who uses what, broken references
spark assets [path/to/game] --starter courier [--dry-run] [--json]   add a character, parcel and sound; never overwrite
spark assets [path/to/game] --export-plan [--json]             validate and preview default build inputs, no game code run
spark import [path/to/game] [--asset PATH] [--bc3 | --bc7] [--bc5 | --no-bc5] [--lod] [--force | --check] [--json]   offline texture and glTF preparation
```

Packages, agents, licenses:

```
spark add <name> --path DIR | --git URL   add a package (shared Luau code) to packages/; require("@pkg/<name>")
spark remove <name>                       remove a package
spark install [--locked | --recover]      vendor the packages of game.toml, or recover without refreshing any source
spark packages [--json]                   list the packages and whether they match spark.lock
spark mcp                                 Model Context Protocol server on stdio (for AI agents)
spark licenses                            print the third-party license notices
spark update [NAME]                       update project packages
spark update --self [version]                    self-update is disabled in this preview; install releases manually
spark --version
```

`spark <command> --help` prints one command's usage (`new`, `docs`, `api`, `migrate`, `update`).

`spark = "1.0"` in a game's `game.toml` records the engine version it was made for; a different major version,
or an engine older than the game asks for, prints a warning with what to do (`spark check` lists it under `notes`,
and `spark doctor` reports it too).

Flags for every game: `--headless`, `--frames N`, `--screenshot PATH`, `--screenshot-every N`, `--dump-scene`,
`--dump-scene-json PATH`, `--input FILE`, `--bench` (frame times as JSON at exit), `--timeout S`, `--size WxH`,
`--fixed-dt S`, `--max-fps N`, `--mute`, `--seed N`, `--no-vsync`, `--splash` / `--no-splash`, `--fullscreen`,
`--windowed`, `--serve` (dedicated server: no window, GPU or sound; with `--port N`, `--public`),
`--devtools ADDR` (set by Spark Editor), `--licenses`, `--help`.
In a window: F1 = debug overlay, F12 = screenshot, F11 / Alt+Enter = fullscreen. Environment: `RUST_LOG=debug`, `WGPU_BACKEND=dx12|vulkan|metal`.
Exit codes: 0 = clean end (quit, window close, `--frames`), 1 = error or `--timeout`, 2 = bad flags, 124 = a stuck frame killed by the watchdog.

## Architecture

| Crate | Role |
|---|---|
| `spark` | facade: `App`, prelude, re-exports - use this one from Rust |
| `spark-types` | shared foundational types: handles, `Color`, `MeshData`, `Material`, `Input`, `VFS` |
| `spark-nav` | navigation grids, polygon navmeshes, pathfinding, carving, and local avoidance |
| `spark-ui` | 2D canvas, text shaping/glyph atlas, and immediate-mode UI |
| `spark-import` | glTF/GLB/FBX model importers and texture/model import caches |
| `spark-anim` | animation state machines, IK, motion matching, and 2D skeletons |
| `spark-core` | world data without GPU: scene, assets, sky, time, events, scheduler, audio queue, WGSL shader preludes, and world orchestration |
| `spark-render` | wgpu renderer: surface / post shaders, PBR, sky, built-in post effects, 2D canvas, windowed and headless, screenshots. Modules: `renderer` (API, surface, recovery), `init`, `assets`, `scene`, `lighting` (shadows), `scene_target`, `post`, `canvas`, `shaders`, `capture` |
| `spark-window` | winit window and input mapping, gamepads (gilrs) |
| `spark-audio` | kira audio backend |
| `spark-video` | engine-native `.spv` video container, pure-Rust decoder/encoder and playback clock |
| `spark-physics` | rapier3d backend |
| `spark-script` | the Luau API, modules, hot reload (`ScriptGame`), `spark test` scenario runtime |
| `spark-scene` | `.scene` / `.prefab` files: reading, canonical writing, prefabs with overrides, migrations |
| `spark-reflect`, `spark-reflect-derive` | the type registry behind the inspector, scene files, commands and the generated docs |
| `spark-api` | the Luau API registry: parses `docs/spark.d.luau`, generates the reference, `api.json`, `llms.txt`, search |
| `spark-discord` | Discord Rich Presence over local IPC, on its own thread (optional `discord` feature of `spark-script`, on by default) |
| `spark-project` | game projects shared by the CLI and the editor: `game.toml` manifest, "is this a Spark game?" detection, the `spark new` templates and the docs written into every game |
| `spark-devtools` | the live link between a running game and Spark Editor: JSON lines over localhost TCP, versioned protocol |
| `spark-editor` | Spark Editor, the `spark-editor` executable (egui / eframe; Rust 1.95+) |
| `spark-cli` | the `spark` executable: everything under "Command line", and the MCP server |

More: [docs/dev/ARCHITECTURE.md](docs/dev/ARCHITECTURE.md). Plans and known problems: [roadmap](docs/dev/ROADMAP.md).

Conventions: Y-up, right-handed, 1 unit = 1 meter, objects look along -Z, radians (FOV in degrees), sRGB colors.

## Status

The Windows preview reports engine version **1.0.0** (`spark --version`). The stable 1.x compatibility
policy does not cover early preview corrections. [Compare your Luau declarations](docs/migration/LUAU_PREVIEW_MIGRATION.md)
before replacing them. `spark docs .` refreshes the game's API reference and creates `AGENTS.md`
only if missing. It preserves project-specific instructions. `spark check` reports a `game.toml`
version mismatch under `notes`; `spark doctor` reports it too.

Windows 10/11 x64 is the desktop preview target. Linux desktop acceptance is open and macOS is
deferred. See [platforms](#platforms) and [XPLAT-01](docs/dev/ROADMAP.md#open-risks).

## License

[Mozilla Public License 2.0](LICENSE). You can use Spark in any project, including closed-source and commercial
games; changes to the engine's own files must stay open under the MPL. Your game code and assets remain yours.

Bundled font: Noto Sans, [SIL Open Font License](crates/spark-ui/assets/fonts/OFL.txt).

Third-party notices are in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md), shipped with releases and with every `spark build` output; `spark licenses` and `game --licenses` print them. Asset origins: [ASSETS.md](ASSETS.md).

---

<p align="center">Developed by <b>Acelate</b>, specially for AI &middot; <a href="https://acelate.com/spark">acelate.com/spark</a></p>

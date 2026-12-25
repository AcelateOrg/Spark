<!--
Source for the generated pages in docs/api/, docs/SPARK_API.md and docs/API_REFERENCE.md.
Repo-only: this file is not shipped into games. Do not edit the generated pages; edit this narrative
(or docs/spark.d.luau) and run `SPARK_BLESS=1 cargo test -p spark-api`.
-->

## Running

```
spark new path/to/game        # creates a new game in the recommended layout (see "Game structure")
                              #   --template 3d (default, editable scene) | 2d (square) | app (Spark UI) | empty
spark docs path/to/game       # replaces bundled docs and definitions; compare an existing game's definitions first
spark path/to/game            # runs path/to/game/main.luau in a window, hot-reloads on save
spark game --headless --frames 120 --screenshot shot.png --dump-scene   # no window: check result as PNG + text
spark check path/to/game      # finds script errors without a window / GPU (see "Type checking"; --json for tools, --types for luau-lsp)
spark lint path/to/game       # static warnings for traps that compile but do nothing (see "Lint"; --json, never fails)
spark api search WORD         # find API names and signatures; a search with no hit exits 1 (`--json`: ok false)
spark api compat approved/spark.d.luau --json  # compare embedded declarations with an approved file; exit 1 for breaking or review, not a type/runtime check
spark test path/to/game       # scenario tests in tests/*.luau, headless (see "Scenario tests")
spark map path/to/game        # the whole scene as one JSON an agent plans against (see "The scene as a map")
spark report path/to/game     # one headless run as one JSON: CPU profile, frame times and scene (--frames N, --size WxH, --seed N, --input FILE, --json)
spark editor [path/to/game]   # opens Spark Editor (a separate program installed next to spark)
spark editor mygame/assets/terrain/valley.tmj  # open this project directly on a map, scene, script or asset
spark editor --version --json # check the installed editor's version and revision without opening it
spark update [v0.2.0]         # self-update is disabled in the preview; install the release manually
spark serve path/to/game      # dedicated server: no window, GPU or sound, real time until quit() (--port N, --public, --input FILE)
spark add NAME[@version]      # adds a package from the registry (shared Luau code), see "Packages"
spark search WORD             # find packages in the registry by name or description
spark update [NAME]           # update every registry package, or one, to the newest compatible version
spark --version
```

Flags: `--headless`, `--frames N`, `--screenshot PATH`, `--dump-scene`, `--size WxH`, `--fixed-dt S`,
`--no-vsync`, `--max-fps N`, `--mute`, `--seed N`, `--splash` / `--no-splash`, `--fullscreen`, `--windowed`, `--help`.
Headless testing: `--dump-scene-json PATH|-` (scene as JSON), `--screenshot-every N` (`shot-00060.png`, ...),
`--timeout S` (fail when the run takes longer), `--snapshot-ring N` (keep the state of the last N frames),
`--snapshot-out PATH` (save the newest of them), `--restore PATH` (start from a saved snapshot), `--input FILE`
(scripted input, one event per line):

```
# frame  event
10 key down space
14 key up space
20 mouse 640 360
21 mouse_button down left
40 wheel 1
50 text hello
```

A script callback that runs longer than 5 s (e.g. `while true do end`) is stopped with an error instead of freezing the game.
Loading files (models, textures, shaders, fonts, levels) does not count toward those 5 s.
In a window F12 saves a screenshot to `screenshots/`, F11 or Alt+Enter toggles fullscreen.
`spark report` fills its `passes` array (per-pass GPU milliseconds) only when `SPARK_PASS_TIMINGS=1` is set in the
environment; without it `pass_count` stays 0.

### game.toml (optional, next to main.luau)

```toml
title = "My Game"        # window title, save folder name, build name (default: folder name)
spark = "1.0"            # engine version the game is made for (warns when run by an incompatible Spark)
width = 1280             # window size
height = 720
fullscreen = false       # start in borderless fullscreen
icon = "icon.png"        # window / taskbar icon; `spark build` also makes it the exe (Windows) / .app (macOS) icon
vsync = true
show_fps = false         # fps in the title bar (default: only when there is no title)
save_name = "MyGame"     # folder for save data (default: title)
build_name = "MyGame"    # exe / folder / zip name of `spark build` (default: title)
exclude = ["notes"]      # extra files / folders `spark build` leaves out
mods = false             # players may add mods (see "Mods")
splash = false           # show the "POWERED BY SPARK" splash before start() (default: off)

[dependencies]           # packages (see "Packages")
ui-kit = { path = "../shared/ui-kit" }

[middleware]             # FMOD Studio or Wwise (see "FMOD and Wwise")
engine = "fmod"
```

Unknown keys are errors (typos do not pass silently).

`spark` in `game.toml` sets a minimum engine version. Spark warns if it is older than requested, if the major
version differs, or if the minor version differs for 0.x. Two 1.0 previews can have the same version but different
Luau definitions. Before running `spark docs .`, back up the game and use the new CLI in the game folder to run
`spark api compat docs/spark.d.luau` against the old definitions. See "Type checking" for the upgrade steps.

### Sharing a game: spark build

```
spark build path/to/game [--out dist] [--loose] [--no-zip] [--json]
```

Default: **one executable**, `dist/<Name>.exe` (+ `dist/<Name>.zip`). It is spark without a console window
with every game file (scripts and modules, textures, sounds, models, shaders, fonts, game.toml) packed inside.
Nothing has to lie next to it; players just double-click it. Packed games don't hot-reload (the files can't change).
Files next to the exe are still found when the pack doesn't have them (e.g. mods).
`--loose`: the old layout - the exe plus the game files in a folder.
A build is put together next to its target and swapped in at the end: when anything fails (a file cannot be written, `tar`
is missing) the previous build stays. Only what an earlier `spark build` made is replaced; the game's own folder and other
files under the same name are refused. `--json` lists the `artifacts` (`kind`, `path`, `bytes`) that were made.
**Other systems.** `--for windows`, `--for linux` and `--for macos` make the build for that system on any other; nothing is
compiled. A build is the `spark` program with the game behind it, so Spark needs the program of that system: download its
archive (`spark-windows-x64.zip`, `spark-linux-x64.tar.gz`, `spark-macos-arm64.tar.gz`) from the release of the same version
and put it, as it is, into a `players` folder next to `spark`, into `Spark/players/<version>` of the user's data folder, or
name a folder in `SPARK_PLAYERS`. Without it the build stops with `SPK-1409` and lists the places. For a Mac the result is
always an `.app` in a `.zip`; sign it on a Mac before you give it to others, or they have to allow it in the settings. Only
Windows can put an icon into a Windows program. For browsers see "Web".

**Signing.** `--sign ID` signs the game, so players see your name instead of a warning about an unknown publisher. You need a
certificate for signing programs.
- Windows: `ID` is the name or the thumbprint of a certificate in the Windows store, or a `.pfx` file (its password goes into
  the environment variable `SPARK_SIGN_PASSWORD`). Needs `signtool` from the Windows SDK.
- macOS: `ID` is the identity in the keychain (`"Developer ID Application: Name (TEAM)"`), together with `--app`. `--notarize
  PROFILE` then has Apple check the game and attaches the answer; make the profile once with `xcrun notarytool store-credentials`.
- Anything else (a signing service, a hardware key): set `SPARK_SIGN_COMMAND` to a program that signs the file, such as
  `mytool sign --key {id} {file}`. Spark never stores certificates or passwords.

A build runs `spark check` and `spark assets --validate`, then compares known loads with its selected game files.
A missing export dependency (`SPK-1606`) stops the build before publication. Native `--allow-broken` packages it anyway and
says so (`--json` carries the findings as `asset_validation`), `--skip-check` packages without validating, and
`--check-frames N` also runs N frames of the game. Locked packages and explicitly pinned export caches are still enforced.

You can keep editing while a build runs. A normal export checks the packaged Luau scripts against the versions
that passed validation. If a checked `.luau` file changes, appears or disappears, `SPK-1607` stops publication.
Save your changes, then rebuild. This also applies to `--loose` and `--web`. It is not a lock on the editor or on assets.

Left out: `tools/`, `dist/`, `screenshots/`, hidden files, `*.log`, `*.blend`, `*.psd`, ... and everything in
`exclude`. Executables use the static C runtime (no VC++ redistributable needed). Packing is not protection:
the files can be extracted from the exe. Your `tests/` are shipped too, since a game may load modules from there: add
`exclude = ["tests"]` when it does not.

### Errors

A script error pauses the game and shows a red error screen with the message and line (also written to
`error.log` next to `main.luau`); save the file to reload. Engine crashes write `spark-crash.log` next to the
executable.

When a game in a window crashes, Spark's own crash window opens: the error, the call stack, the system and the log, with
buttons to copy the report, show its file, close, or restart the game as it was started. It speaks English or Russian,
after the language of the system. It is a program of its own, so it also opens when the game died inside a graphics
driver. Runs without a window, servers and runs with `--frames` or `--timeout` never open it, and a script error stays on
the red error screen.

The crash also leaves a report for the next start of the game, in the player's `logs` folder: the message, the
call stack, the system, the graphics card and driver, the last 200 lines of the log and the notes of the game. The home
folder is cut out of the paths. Nothing leaves the computer by itself; the game asks the player and sends it where the
studio collects such reports (the host must be in `http_hosts`):

```lua
crashes.note("level", "harbour") -- what the report should know, up to 64 notes
local report = crashes.last()
if report then
    -- ask the player first
    http.post("https://api.example.com/crashes", { time = report.time, text = report.text })
    crashes.clear()
end
```

The ten newest reports are kept. Checks and tests never see any.

Splash (opt-in: `splash = true` in game.toml or `--splash`): "POWERED BY SPARK" on a dark screen (~4 s; any key / click
after the logo has faded in skips the pause), then `start()`. `--no-splash` turns it off for one run.
In headless mode the first script error exits with code 1 and prints file:line + a stack trace.

### Error codes

Typos fail loudly, with a suggestion. Reading a global nobody assigned (`mth.sin(1)`) is an error
(`unknown global 'mth' (did you mean 'math'?)`); writing new globals is fine and `rawget(_G, "name")` returns nil.
A global function that looks like a misspelled callback (`function Update`, `fixedUpdate`, `draw2d`) is an error:
callbacks are lowercase snake_case (`start`, `update`, `fixed_update`, `late_update`, `render`). `on("colision", fn)` is an
error when the name is a near miss of a built-in event; any other name is a custom event. Unknown fields on objects
(`cube.postion = ...`) are errors for reads and writes.

Spark's libraries are read-only: Luau's own (`math`, `string`, `table`, `os`, ...) and Spark's API tables (`Mesh`, `input`, `draw`,
`ui`, ...). `math.sin = nil`, `Mesh.cube = f` or `setmetatable(string, {})` fail with "cannot modify a built-in library"; make your
own table instead (`local M = {}`). Your own globals (`function update(dt)`, `score = 0`, `_G.score`) work as usual and are
shared by `main.luau`, required modules and tasks, but a global can shadow a built-in only in your own game
(`function draw() end` is still rejected, see the callback names above).

`spark check --json` gives every error a stable `code` (and a `hint` when the message has a "did you mean"):

| Code | Meaning |
| --- | --- |
| `SPK-1000` | other runtime error |
| `SPK-1001` | unknown global (never assigned) |
| `SPK-1002` | misspelled callback (`Update` instead of `update`) |
| `SPK-1003` | unknown built-in event (`colision` instead of `collision`) |
| `SPK-1004` | unknown field on an object |
| `SPK-1005` | script ran too long (infinite loop; use `wait()` inside `task(function() ... end)`) |
| `SPK-1006` | destroyed object used (check `obj:exists()`) |
| `SPK-1007` | write to a built-in library or API table (`math.sin = nil`, `Mesh.cube = f`, `setmetatable(string, {})`) |
| `SPK-1008` | object script: a prop that is not declared, has the wrong type or is named like an Object member (see "Object scripts") |
| `SPK-1100` | syntax error |
| `SPK-1101` | type error from `--types` (luau-lsp) |
| `SPK-1102` | unknown API name found statically, also in code no frame reaches: `Namespace.member` or a mistyped `:method()` |
| `SPK-1103` | a string names an asset file that does not exist (with the file that was probably meant) |
| `SPK-1200` | a `.scene` / `.prefab` file that cannot be loaded (syntax, a missing prefab, model or script), used by the game or not |
| `SPK-1300` | an unfinished package operation (`spark install --recover`), or a declared package that is missing or differs from `spark.lock` |

### Command error codes

The CLI tools carry their own codes, so a command-line failure can be branched on without parsing prose:

| Code | Command | Meaning |
| --- | --- | --- |
| `SPK-1400` | any command | the command could not run: it got arguments it cannot use or its environment is missing something (a file, a folder, a GPU, a tool) |
| `SPK-1401` | `spark logs` | the folder has no `main.luau`, so there is no log to read (run the game or `spark check` first) |
| `SPK-1402` | `spark state-diff` | an input file is missing, is not JSON, or is not an `inspect --json` report |
| `SPK-1403` | `spark map` | the folder does not exist or has no `main.luau`; `spark new NAME` creates a game |
| `SPK-1404` | `spark state-diff --restore` | the engine version or checkpoint format differs; use the build that wrote it or retake it |
| `SPK-1405` | `spark state-diff --restore` | the snapshot file is unreadable, truncated or not a snapshot |
| `SPK-1700` | `spark mcp` tool | the call's arguments cannot be used: a missing or empty argument, a path starting with `-`, an unknown tool or guide page |
| `SPK-1701` | `spark mcp` tool | the game folder has no `main.luau`, or the `.scene` file does not exist |
| `SPK-1702` | `spark mcp` tool | the tool could not finish: its child could not start or printed nothing, it timed out, or the attached game rejected a command or did not answer |

### Device errors

The renderer refuses a device it cannot use before a frame runs, and reports a frame whose records stop fitting. The
same text is the error the game prints, the error the editor shows in place of the viewport, and the `Err` of
`Renderer::new*` / `from_device`:

| Code | Meaning |
| --- | --- |
| `SPK-1501` | The 3D pass needs 6 storage buffers per shader stage, a 1,797,152-byte storage binding and 26 sampled textures per stage. The current wgpu OpenGL backend exposes only 16 textures. Clear `WGPU_BACKEND`, update the graphics driver and run `spark doctor`. Use Vulkan on Linux, DirectX 12 or Vulkan on Windows. A host opening its own device must request sufficient limits. |
| `SPK-1502` | one frame needs more instance records than the single instance storage binding holds (color, shadow cascade and light-cube passes share one buffer). Fix: fewer visible objects or shadow casters (fewer cascades or light shadows, a shorter shadow distance) |

## Conventions

- Y is up, right-handed, 1 unit = 1 meter. Ground is the XZ plane at y = 0.
- Objects and the camera look along their local **-Z**.
- Angles are **radians** (`math.rad(90)`), as in Godot, except `camera.fov` and a spot light's `angle` (degrees: the
  cone you see). A cone, spread, slope or IK limit far above its range in radians (`spread = 30`) is an error that shows
  `math.rad(30)`; a spot `angle` outside 1 .. 179 degrees is an error too.
- Rotation as a vector is Euler `vec3(pitch, yaw, roll)` = rotation around X, Y, Z (applied Y, then X, then Z).
- Colors are sRGB 0..1. Anywhere a color is expected you can pass: `"red"`, `"#ff8800"`, `"#f80"`, `0xff8800`,
  `Color.rgb(1, 0.5, 0)`, `vec3(1, 0.5, 0)` or `{1, 0.5, 0}`. Names: white black gray grey red green blue yellow orange purple pink brown sky cyan.
- Vectors are native Luau vectors: `+ - * /` work (`v * 2`, `a + b`), components `v.x v.y v.z` are read-only
  (create a new one instead: `obj.position = vec3(obj.x, 5, obj.z)` or `obj.y = 5`).
- The rules behind the first API areas (units, coordinate spaces, lifetime, defaults and errors) are in
  [Contracts](../CONTRACTS.md). A game may rely on them; the gate runs them in a real game.

## Script structure

```lua
function start()        -- called once (and again after every hot reload); build the scene here
end

function update(dt)     -- called every frame; dt = seconds since last frame
end
```

On reload the whole scene is cleared and `start()` runs again. Locals at file level are reset too.

## Game structure (modules)

A small game can live in one `main.luau`. Anything bigger should be split into modules - one module per system.
`spark new mygame` creates this layout (a small working game):

```text
mygame/
  main.luau        entry point: requires the modules and wires start/update/render to them; keep it short
  game.toml        title, window, build name
  src/             game code: player.luau, level.luau, hud.luau, ui/menu.luau, ...
  assets/          textures/ sounds/ models/ shaders/ fonts/
  AGENTS.md        rules for AI coding agents working on the game
  docs/            this reference (SPARK_API.md) and the shader guide, for this engine version
```

```lua
-- src/player.luau
local Player = {}
Player.__index = Player

function Player.new(pos)
    return setmetatable({ body = spawn(Mesh.cube(), "red", { position = pos }) }, Player)
end

function Player:update(dt) ... end

return Player

-- main.luau
local Player = require("./src/player")
local player
function start() player = Player.new(vec3(0, 1, 0)) end
function update(dt) player:update(dt) end
```

- `require("./x")` - next to the calling file; `require("../x")` - one folder up; `require("@game/x")` - from the
  game folder (where main.luau is). `.luau` is added; `require("./src/ui")` also finds `src/ui/init.luau`.
  `require("@pkg/name")` loads a package (see "Packages"). A bare name (`require("player")`) is an error with a hint.
- A module runs **once**; its return value is cached and shared by every `require` of the same file.
- **Hot reload of modules.** Saving `main.luau` restarts the game. Saving a required module reloads only that module
  (the scene, objects and loaded assets stay): the file runs again and its returned table is updated **in place**, so
  every `local Player = require(...)` and every object script sees the new functions. Fields that are gone are removed.
  A module may define `function Player.on_reload(old) ... end`; it runs after the swap with a copy of the table as it
  was (`old.count`), the place to carry state over (for a script attached to objects it is a callback of every
  object instead: `function Door:on_reload(old)`, see "Object scripts"). Objects you created with `setmetatable(o, Player)` keep working.
  Local variables inside the module start fresh. A module that returns a function (not a table) restarts the game. A
  module that fails to load keeps its old version running and shows a "Module error" banner until you save a fix.
  Scripts attached to objects keep their `self` state (no `start` / `on_destroy` again; `on_reload(self, old)` runs);
  an instance that had failed is recreated with its props and `start` runs.
- Errors name the module file and line: `src/ui/hud.luau:42: ...`.
- Cycles (`a` requires `b` requires `a` while loading) are an error that shows the chain
  (`src/a.luau -> src/b.luau -> src/a.luau`): move the shared part into a third module or require inside a function.
- Asset paths (`"assets/textures/wall.png"`) are always relative to the game folder, not to the module.

### Packages

Code and assets shared between games (a UI kit, a dialogue system) are packages: a folder with `package.toml`
(`name`, `version`, optional `spark` and the lines people read before they take it, see below) and `init.luau`, or only
assets. A package runs in the same sandbox as the game. The **Packages** panel of the editor does everything below with
the mouse: search, tags, pictures, versions, updates.

```
spark add ui-kit                               # newest version in the registry
spark add ui-kit@^1.2                          # newest version in that range (ui-kit@1.2 is the same range)
spark add ui-kit --path ../shared/ui-kit       # or: --git https://host/ui-kit.git [--rev v1.2.0]
spark search panel                             # find packages by name or description
spark update [ui-kit]                          # newest compatible registry version (all packages, or one)
spark install                                  # vendor every package of game.toml again (git: the commit of spark.lock)
spark install --locked                         # require exact locked sources and hashes; no lock rewrite
spark install --recover                        # finish an interrupted package transaction without refreshing any source
spark packages                                 # list them, and whether their files match spark.lock
spark remove ui-kit
spark publish-index-entry .                    # print the index.toml entry (name, version, sha256) of a package folder
spark publish-index-entry . --into ../index    # or write it into the index in that folder, with the preview picture
```

```toml
# game.toml (written by spark add)
registry = "https://host/index.git"            # or a local folder; the default is a placeholder, not a real host

[dependencies]
ui-kit = { git = "https://host/ui-kit.git", rev = "v1.2.0", version = "^1.2" }
dialogue = { path = "../shared/dialogue" }
```

```toml
# package.toml
name = "ui-kit"
version = "1.2.0"
spark = "1.0"                                   # oldest engine version it runs on
description = "Buttons and panels"
author = "Somebody"
license = "MIT"                                 # an SPDX name; without it nobody knows whether they may ship it
homepage = "https://example.com/ui-kit"
tags = ["ui", "2d"]
preview = "preview.png"                         # .png or .jpg up to 2 MB
```

A registry index is a folder (or git repository) with `index.toml`. There is no central one: a team or a community keeps
its own. Publishing a version is a commit there: commit the package, run `spark publish-index-entry . --into INDEX`, then
commit and push the index. A published version never changes, so a new one needs a higher `version`:

```toml
[[package]]
name = "ui-kit"
description = "Buttons and panels"              # author, license, homepage, tags and preview work here too
[[package.versions]]
version = "1.2.0"
git = "https://host/ui-kit.git"                # package repository at this version
rev = "v1.2.0"                                  # tag, branch or commit
sha256 = "..."                                  # tree hash printed by spark publish-index-entry
spark = ">=1.0, <2.0"                           # engine range this version supports
```

```lua
local Kit = require("@pkg/ui-kit")              -- packages/ui-kit/init.luau
local Button = require("@pkg/ui-kit/button")    -- packages/ui-kit/button.luau
```

- Commit `game.toml`, `spark.lock` and `packages/` together. A checkout with those files can run and build offline,
  without the original package sources. `spark.lock` records a git commit when applicable and SHA-256 of the exact
  vendored bytes. New templates include `.gitattributes` to preserve those bytes. In an existing Git project, add
  `/packages/** -text` and `/spark.lock -text` to `.gitattributes` before staging those files, then verify a fresh checkout.
- A `path` dependency can change independently of the game. `spark install` copies the current source and refreshes
  the lock; `spark install --locked` refuses a changed or unavailable source. For a committed, offline build, use
  the checked-in `packages/` instead of reinstalling it.
- `spark check` (`SPK-1300`) and `spark build` refuse missing or mismatched declared packages. Restore the lock and
  packages from the same commit, or refresh them deliberately with `spark install`. A build also refuses to ship a
  partial locked package, for example when `exclude` removes one of its files.
- If a package operation is interrupted, wait for the process to exit, then run `spark install --recover`. This
  resolves the journal without fetching or rereading sources. The normal `add`, `remove` and `install` commands
  also recover first, then carry out the requested change. Readers refuse an unfinished journal.
- Inside a package `./` and `../` stay in the package and `@game/` is an error (a package does not know its game).
  Its assets are loaded with their game path: `Texture.load("packages/ui-kit/assets/button.png")`.
- A package that needs another package says so; the game adds both (no dependencies of dependencies yet).
- `spark add NAME[@version]` reads the registry, picks the newest version in the range whose `spark` range accepts
  this engine, verifies the tree hash, writes `game.toml`, `spark.lock` and `packages/`. A range with no matching
  version, or a version that excludes this Spark, fails before anything is changed. `version` is a semver range
  (`^1.2`, `~1.2`, `>=1.0, <2.0`, `=1.2.0`; a bare `1.2` means `^1.2`); `spark update` resolves it again.
- The index is cached in the game's `.spark-registry/` folder (not shipped or committed): `search`, `add` and
  `update` keep working from that copy after the index source became unreachable, and use a fresh index when it can.

Rules that keep games easy to change:

- One module = one system (player, world, enemies, ui/menu, audio). It returns a table; no globals.
- Pass shared state explicitly (`Hud.draw(player)`, `Enemy.new(world)`) or put it in a `src/state.luau` module.
- `main.luau` only defines the callbacks (`start`, `update`, `render`, ...) and calls into modules.
- If main.luau is longer than ~800 lines and requires nothing, the engine logs a one-time hint to split it.

Optional callbacks: `fixed_update(dt)` (constant 1/60 s steps, for physics / deterministic logic) and
`late_update(dt)` (after everything else, e.g. cameras that follow) and `render()` (2D drawing with `draw.*`,
see "2D drawing"; the name `draw` is reserved for the drawing table).

### Frame order (always exactly this)

1. input events: `key_pressed`, `key_released`, `mouse_pressed`, `mouse_released`, `wheel`
2. `fixed_update(dt)` 0..N times, each followed by `nav` walkers and a physics step (N depends on frame time; max 8). `input.pressed/released` inside
   `fixed_update` report every press exactly once (the first step after it), even at 144 Hz where many
   frames run no fixed step. Physics bodies are drawn interpolated between steps: smooth on any refresh rate.
3. `update(dt)`
4. timers and tasks that are due (`after`, `every`, `wait`, `tween`, ...)
5. events sent with `emit_later`
6. model animations advance (bones posed, skinned meshes deformed)
7. `late_update(dt)`, then particles (bone objects already have this frame's pose: attach cameras / props here)
8. `render()` (2D draw calls; nothing is kept between frames)
9. GPU render: 3D scene -> 2D `scene` layer -> post effects -> 2D `ui` layer

`start()` runs as a task, so it may use `wait()`.

## Scheduler (timers and tasks)

All times are game seconds: they follow `time.scale` (0 = everything paused). Results do not depend on frame rate.

| Function | |
|---|---|
| `after(seconds, fn, owner?)` -> Timer | run `fn()` once |
| `every(seconds, fn, opts?)` -> Timer | run `fn(n)` repeatedly, `n` = 1, 2, 3...; opts: `{ times = 3, owner = obj }` or just a number of times |
| `next_frame(fn, owner?)`, `after_frames(n, fn, owner?)` -> Timer | frame based |
| `timer:cancel()`, `timer:pause()`, `timer:resume()`, `timer.active`, `timer.paused`, `timer.remaining` | |
| `task(fn, ...)` -> Task | runs `fn(...)` now as a coroutine until its first `wait*` |
| `wait(seconds)` | pauses the task, returns the real elapsed time |
| `wait_frames(n=1)` | |
| `wait_until(fn, timeout?)` | checks `fn()` every frame; returns `true`, or `nil` on timeout |
| `wait_event(name, timeout?)` | returns the event arguments (`true` if it had none), or `nil` on timeout |
| `t:cancel()`, `t.status` (`running waiting done cancelled failed`), `t.alive` | |

Rules:
- Timers due in the same frame run by due time, ties in the order they were created; frame timers after time timers.
- A timer created inside a timer/handler never runs in the same frame (no freezes with `after(0, ...)`).
- `every` catches up: if a frame took 0.5 s, `every(0.1)` fires 5 times in that frame.
- `owner` = an Object: when it is destroyed, the timer is cancelled automatically.
- `wait*` only work inside `task(fn)` or `start()`. Timer callbacks and event handlers are plain functions: start a `task` there if you need to wait.
  A coroutine created directly with `coroutine.create` also needs to use `task(fn)` instead.
- An error in a timer, handler or task stops the script and shows file:line (headless: exit code 1).

```lua
task(function()
    for i = 3, 1, -1 do
        print(i)
        wait(1)
    end
    emit("go")
end)
```

## Events

| Function | |
|---|---|
| `on(name, fn, opts?)` -> Listener | opts: `{ priority = 0, owner = obj, once = false }` |
| `once(name, fn, opts?)` -> Listener | removed after the first call |
| `emit(name, ...)` -> consumed | calls listeners **now**; returns `true` if one consumed it |
| `emit_later(name, ...)` | delivered in step 5 of this frame (events sent during delivery wait for the next frame) |
| `off(listener)`, `listener:off()`, `off(name)` (all listeners of an event), `listener.active` | |
| `obj:on(name, fn, opts?)`, `obj:once(...)`, `obj:emit(name, ...)`, `obj:emit_later(...)` | events of one object; listeners die with the object |
| `obj:after(seconds, fn)`, `obj:every(seconds, fn, times?)` | timers owned by the object |

Rules:
- Listeners run by `priority` (higher first), ties in registration order.
- A handler may return nothing. Only a literal `true` as its **first** result consumes the event and skips
  lower listeners. For example, `return false, true` still lets the next listener run.
- A listener added during an emit does not get that emit; one removed during an emit is skipped.
- `once` runs exactly once, even with nested emits.
- An emit nested more than 64 levels deep is an error (a handler re-emitting its own event).
- Listeners and timers with an owner (`owner = obj`, `obj:on`, `obj:after`, ...) go at the start of the frame after the
  owner is destroyed (`listener.active` / `timer.active` become false), whether their event is emitted or not.
- Built-in events: `key_pressed(key)`, `key_released(key)`, `mouse_pressed(button, x, y)`, `mouse_released(button, x, y)`, `wheel(amount)`, `video_ended(video)`.

```lua
local enemy = spawn(Mesh.cube(), "red")
enemy:on("damage", function(amount)
    enemy.scale *= 0.8
    if enemy.scale.x < 0.3 then
        emit("enemy_died", enemy.position)
        enemy:destroy()
    end
end)
on("key_pressed", function(key)
    if key == "space" and enemy:exists() then enemy:emit("damage", 10) end
end)
```

## Math

| Function | Result |
|---|---|
| `vec3(x, y, z)` / `vec3(s)` / `vec3()` | vector (missing components = 0, one argument = all three) |
| `length(v)`, `normalize(v)` (zero-safe), `dot(a, b)`, `cross(a, b)`, `distance(a, b)` | |
| `lerp(a, b, t)` | numbers, vectors, colors, Quats |
| `vec2(x, y)` | a point of the plane: a vector whose z is 0 |
| Luau built-ins | `math.sin`, `math.clamp`, `math.random`, `math.rad`, `math.pi`, ... |

Random numbers are reproducible with `--seed N` (restarts reseed too). Headless runs, `spark check` and `spark test` use seed 0 unless you pass `--seed`; windowed runs stay random.

### Turns

`object.rotation` holds Euler angles, which jump and block each other near straight up. `object.quat` is the same turn as a `Quat`:

```lua
function update(dt)
    local to = Quat.look(target.position - turret.position)
    turret.quat = turret.quat:towards(to, 2 * dt)            -- at most 2 radians per second
    muzzle = turret.position + turret.quat * vec3(0, 0, -1)  -- a point in front of it
end
```

`Quat.euler(pitch, yaw, roll)`, `Quat.axis_angle(axis, radians)`, `Quat.between(from, to)`; `a * b` turns by b, then by a.

### Curves and gradients

```lua
local falloff = Curve.new({ { 0, 1 }, { 20, 0.8 }, { 60, 0.1 } })     -- damage over distance
local heat = Gradient.new({ { 0, "#202020" }, { 0.6, "#ff4000" }, { 1, "#ffffa0" } })
local damage = 40 * falloff(distance(a.position, b.position))
barrel.color = heat(temperature)
```

A curve is `"smooth"`, `"linear"` or `"step"` and keeps its ends. Both go wherever a component wants a list of points or colors.

### Noise

```lua
local hills = Noise.new({ seed = 7, frequency = 0.004, octaves = 5, fractal = "ridged", warp = 30 })
local height = hills(x, z) * 80
local map = hills:grid(0, 0, 256, 256, 4)          -- 65536 values at once, 4 m apart
local rust = Noise.new({ frequency = 0.05, octaves = 4 }):texture(256, 256, { seamless = true, gradient = heat })
```

Kinds: `"simplex"`, `"perlin"`, `"value"`, `"cellular"`. Values go from -1 to 1 and are the same on every machine.

## Meshes, textures, materials, colors

Primitives are centered at the origin (a cube of size 1 spans -0.5..0.5). Same parameters = same shared mesh, so calling `Mesh.cube()` in a loop is cheap.

| Function | Notes |
|---|---|
| `Mesh.cube(size=1)` | |
| `Mesh.box(w=1, h=1, d=1)` | |
| `Mesh.plane(w=10, d=w)` | flat on XZ, facing up |
| `mesh:free()` | drops a `Mesh.custom` mesh that is not needed any more (games that make meshes all the time) |
| `Mesh.quad(w=1, h=w)` | vertical on XY, facing +Z |
| `Mesh.box/plane/quad(..., { tile = 2, cell = 1 })` | optional last arg: `tile` = meters per texture repeat (world-scale UVs, no stretching on long walls), `cell` = subdivide faces into cells of this size (better vertex lighting, less PS1 warping) |
| `Mesh.sphere(radius=0.5, segments=24)` | |
| `Mesh.cylinder(radius=0.5, height=1, segments=24)` | |
| `Mesh.triangles({p1, p2, p3, ...})` | counter-clockwise triangles, flat normals |
| `Mesh.custom(positions, indices, uvs?, normals?)` | indexed mesh: `positions` = `{vector}`, `indices` = 1-based, 3 per triangle, counter-clockwise seen from the side that shows (the back side is culled: a reversed triangle is invisible unless the material is `double_sided`), `uvs` = flat `{u1, v1, u2, v2, ...}`, `normals` = `{vector}` (smooth normals are computed when omitted). For swept tunnels, terrain, any generated geometry |
| `Texture.load("img.png")` | PNG, JPEG, BMP or WebP, path relative to the game folder, cached; the picture changes in the running game when the file is saved |
| `Texture.checker(a="white", b="gray", cells=8, size=64)` | |
| `Texture.solid(color)` | |
| `texture:free()` | drops the pixels when a level is left; what still uses it is drawn without a texture, `Texture.load` reads the file again |
| `Material.color(c)` | lit solid color |
| `Material.unlit(c)` | ignores lighting |
| `Material.texture(tex_or_path, tint="white")` | |
| `Material.checker(a, b, repeats=1)` | 2x2 checker repeated `repeats` times across the surface |
| `mat:tiling(x, y=x)`, `mat:with_color(c)`, `mat:with_unlit(true)` | return a modified copy |
| `mat:with_blend("alpha")` | `"auto"` (default: alpha when color alpha < 1), `"opaque"`, `"alpha"` (glass, water, fades), `"additive"` (fire, glow) |
| `mat:with_double_sided(true)`, `mat:with_cast_shadow(false)` | draw back faces (leaves, flags); no sun shadow |
| `mat.blend`, `mat.double_sided`, `mat.cast_shadow` | read; objects also have `obj.blend`, `obj.double_sided`, `obj.cast_shadow` (read/write, also `spawn` props) |
| `Material.pbr(c="white", metallic=0, roughness=0.5)` (pixels with alpha < 0.3 are cut out of opaque materials: foliage, fences) | physically based (Cook-Torrance GGX): metals reflect the ambient light and have tinted highlights |
| `mat:with_metallic(m)`, `mat:with_roughness(r)` | 0..1 (clamped); either one turns PBR shading on |
| `mat:with_clearcoat(amount, roughness=0.05)`, `mat.clearcoat`, `mat.clearcoat_roughness` | clear lacquer layer over the material (car paint, varnished wood, glazed tiles): its own sharp highlight and reflection on top; 0..1, turns PBR on |
| `mat:with_mirror()`, `mat.mirror` | a flat mirror: the scene is drawn once more for it, so it also shows what is behind the camera. Walls, polished floors, still water; the mesh must be flat (a plane, a thin box) and the roughness low (blurred up to 0.35, gone at 0.7). A plain material becomes polished metal, a PBR one keeps its look: `Material.pbr("#302820", 0, 0.1):with_mirror()` is a wet floor. On an object: `obj.mirror = true` |
| `mat:with_iridescence(amount, thickness=400, ior=1.33)`, `mat.iridescence`, `mat.iridescence_thickness`, `mat.iridescence_ior` | a thin film whose reflection changes color with the angle: soap bubbles, petrol on a puddle, beetles, tempered steel. The thickness in nanometres sets the colors. Turns PBR on. On an object: `obj.iridescence` and the others |
| `mat:with_sheen(amount, roughness=0.5)`, `mat.sheen`, `mat.sheen_roughness` | fabric sheen: a soft glow at grazing angles tinted by the color (velvet, cotton, felt, dust); 0..1, turns PBR on |
| `mat:with_sheen_color(c, roughness=0)`, `mat.sheen_color` | independent fabric tint (sRGB like other colors); sets amount to 1 and enables PBR. With no tint, sheen follows the base color. Use `with_sheen` to adjust its strength. |
| `mat:with_sheen_maps(color, roughness)`, `mat.sheen_color_map`, `mat.sheen_roughness_map` | multiply fabric color by sRGB RGB and fabric roughness by linear alpha. Pass textures, paths or `nil` to clear a slot. The two maps may be the same texture. |
| `mat:with_transmission(amount, ior=1.5, thickness=0.05, tint="white")`, `mat.transmission`, `mat.ior`, `mat.thickness`, `mat.transmission_tint` | glass, water, ice: `amount` 0..1 of the opaque scene behind shows through, bent by `ior` (1.5 glass, 1.33 water, 2.4 diamond), tinted by `thickness` metres of the volume and by `tint` (the color kept after 5 cm); draws transparent and PBR |

| `mat:with_subsurface(amount, color, radius=0.1)`, `mat:with_subsurface_thickness(metres)`, `mat.subsurface`, `mat.subsurface_color`, `mat.subsurface_radius`, `mat.subsurface_thickness` | subsurface scattering (skin, wax, marble, back-lit leaves): the diffuse wraps past the terminator and thin parts glow through with the light behind them; `amount` 0..1, `color` tints the scattered light, `radius` is its mean free path in metres, `thickness` how much material the light crosses (default 0.05); turns PBR on |
| `mat:with_emissive(c)` | light the surface gives off by itself (screens, lava, lamps); works in every mode, pairs well with bloom |
| `mat:with_emissive_map(tex_or_path)`, `mat.emissive_map`, `obj.emissive_map` | where the surface glows: multiplied with `emissive` (set it too, usually `"white"`); also a `spawn` prop |
| `mat:with_alpha_cutoff(n)`, `mat.alpha_cutoff`, `obj.alpha_cutoff` | opaque surfaces cut out pixels with less alpha (default 0.3; 0 = none); also a `spawn` prop |
| `mat:with_orm_map(tex_or_path)`, `mat.orm_map`, `obj.orm_map` | packed surface data for PBR: R = ambient occlusion, G = roughness (x `roughness`), B = metallic (x `metallic`); holds data, not colors (also a `spawn` prop `orm_map`) |
| `mat:with_normal_map(tex_or_path)` | tangent-space normal map (OpenGL convention, green = up); `nil` removes it; works with and without PBR |
| `mat.pbr`, `mat.metallic`, `mat.roughness`, `mat.emissive`, `mat.normal_map` | read; objects have the same names (read/write, also `spawn` props); setting `obj.metallic` / `obj.roughness` turns PBR on, but an explicit `pbr = false` in the same spawn table takes priority |
| `obj.lod = { {20, mid}, {60, low} }` | level of detail: from 20 m away draw `mid`, from 60 m `low` (also a `spawn` prop; `{}` = off) |
| `Color.rgb(r,g,b)`, `Color.rgba(r,g,b,a)`, `Color.hex("#ff8800")`, `Color.lerp(a,b,t)` | |
| `Color.RED`, `Color.SKY`, ... | uppercase names of the color list above |
| `color.r .g .b .a`, `color:lerp(c, t)`, `color:with_alpha(a)` | |

## Objects

```lua
local box = spawn(Mesh.cube(), "orange", { name = "box", position = vec3(0, 0.5, 0) })
local pivot = group({ name = "pivot" })     -- empty object to parent things to
```

- `spawn(mesh, material_or_color_or_texture = white, props?)` -> Object
- `group(props?)` -> empty Object
- props: `name, position, rotation (radians), scale (number or vector), visible, parent, body, light` and the material's `color, data,
  blend, double_sided, cast_shadow, pbr, metallic, roughness, emissive, alpha_cutoff, shader, lod, normal_map, orm_map, emissive_map`
- Without a material the props may be the second argument: `spawn(Mesh.cube(), { position = ... })` (white).
- `find(name)` -> first Object with that name or `nil`; `find_all(name)` -> list; `destroy(obj)` (also destroys children)
- `find_all_tagged(tag)` -> list of the Objects that have the tag (see "Tags")
- What the engine adds by itself (the object that draws the particles of an emitter) is not found by these, not hit by
  `pick`, and not listed by `spark inspect` or test snapshots.

Object fields (read/write): `name`, `position`, `x`, `y`, `z`, `rotation` (euler vector), `scale`, `visible`,
`color`, `material`, `mesh`, `parent` (Object or nil). Read-only: `id`.
Positions/rotations are relative to the parent. `parent == nil` does not mean the object is gone: a root-level object
has no parent. Use `obj:exists()` (or `find`) as the liveness test.

Object methods:

| Method | |
|---|---|
| `obj:rotate_x(a)` / `rotate_y` / `rotate_z` | rotate around own axis (radians) |
| `obj:translate(v)` | position += v |
| `obj:look_at(target)` | target = world vector or Object; turns -Z towards it |
| `obj:place_on(other)` | moves obj vertically so its bottom rests on top of `other` |
| `obj:set_parent(p_or_nil)`, `obj:children()` | |
| `obj:world_position()`, `obj:forward()`, `obj:right()`, `obj:up()` | |
| `obj:bounds()` | world min, max vectors (nil, nil without mesh) |
| `obj:size()` | world-space size vector |
| `obj:distance_to(obj_or_vec)` | |
| `obj:exists()`, `obj:destroy()` | using a destroyed object raises an error |
| `a == b`, `tostring(obj)` | |
| `obj.script`, `obj:attach_script(path, props?)`, `obj:detach_script()` | the object's script, see "Object scripts" |
| `obj.tags`, `obj:has_tag(t)`, `obj:add_tag(t)`, `obj:remove_tag(t)` | labels, see "Tags" |

## Tags

Tags are free labels on an object, saved in scenes (`tags = ["enemy", "flying"]` on a `[[node]]`) and prefabs.

```lua
local boss = find("Boss")
boss:add_tag("enemy")
for _, e in ipairs(find_all_tagged("enemy")) do e.color = "red" end
if boss:has_tag("flying") then ... end
boss.tags = { "enemy", "elite" }     -- replaces; reading `boss.tags` gives a new list (changing it changes nothing)
```

- `obj.tags` (list of strings, read/write; `nil` = none), `obj:has_tag(t)`, `obj:add_tag(t)` (already there: nothing happens),
  `obj:remove_tag(t)` -> whether it was there, `find_all_tagged(t)` -> list in scene order.
- A tag is a non-empty string of at most 64 bytes without control characters; case matters; duplicates are dropped.
- In a prefab instance the instance's `tags` replace the prefab root's tags; for another node of the prefab write
  `"leaf/node.tags" = ["a", "b"]` under `[node.overrides]`. `scene.save` writes the difference by itself.

## The camera and camera objects

`camera` is the scene's one render camera. A scene file can also hold an object with a `camera` component
(`[node.camera]`: `fov`, `near`, `far`, `ortho`, `active`; the position and rotation are the object's transform). When there
is one, the `camera` global and the object stay in step: loading the scene moves `camera` to the object, and
`camera.position = ...`, `camera.fov = ...`, `camera:look_at(...)` change the object, so `scene.save` writes them. Moving the
object itself (`find("Cam").position = ...`) moves `camera` at the end of `update` and of `late_update`. With several camera
objects the first **active** one (in the order they were created / loaded) is used; `active = false` hands over to the next.
A scene with no camera object behaves exactly as before. There is no `obj.fov`: scripts use the `camera` global.

## Camera rigs

`camera.rig(opts)` makes an authorable rig that drives the camera until it is stopped:

```lua
local rig = camera.rig({
    mode = "follow", target = player, offset = vec3(0, 2, 6),
    damping = 0.15, look_damping = 0.08, look_ahead = 0.2,
    collision = true, transition = 1,
})
rig:shake(0.6)                         -- a hit: deterministic trauma shake
rig:set({ mode = "orbit", distance = 7, yaw = 30, pitch = 25 })
rig:stop()                             -- the camera stays where it is
```

`follow` sits at `target + offset` and looks at the target (ahead by `look_ahead` seconds of its velocity). `orbit`
circles it at `distance`, `yaw` and `pitch` (degrees; limits clamp them). `follow` damps with `1 - exp(-dt / tau)`
(`damping`, `look_damping`), so it behaves the same at any frame rate; `orbit` has no damping: it turns with its target
every frame. `collision` raycasts from the target against physics bodies and pulls the camera short of a wall (a mesh
without a `body` does not block it; give walls `body = "static"`);
`transition` eases from the camera that was showing over the given seconds with smoothstep; `shake` adds a
trauma-based offset whose noise is seeded per rig (`seed`), so the same seed and inputs give the same camera.
A new `camera.rig` replaces the old rig and makes its handle stale. The rig runs after `late_update`, so it follows
the final position of the frame, and it wins over an active camera object. `rig:set` takes the same keys.

## Decals

`decals.add(opts)` presses an image onto whatever opaque surfaces are inside a box: bullet holes, footprints, scorch
marks, road markings. The decal is lit, shadowed and reflected like the surface it lies on.

```lua
local hit = raycast(origin, dir, 100)
if hit then
    decals.add({ texture = "assets/hole.png", position = hit.point, normal = hit.normal, size = 0.15,
                 rotation = math.random(0, 359) })
end
decals.add({ texture = "assets/arrow.png", position = vec3(0, 0, 5), size = vec3(1.2, 2, 0.3) })   -- on the road
```

The box is `size` (width, height, depth along `normal`; one number = a square half as deep). It must contain the
surface: put `position` on it (a raycast hit point is exactly right) and give the box some depth, or nothing shows. Surfaces facing away from
`normal` fade out, so a decal at a corner does not smear along the other wall. At most `decals.max` (4096) exist; adding
one more removes the oldest. `decals.max` is read-only: assigning to it is `SPK-1007`, and 4096 is the fixed limit - there
is no supported way to raise it. At most 16 different images are shown at once (each is resized to 256x256); extra images
draw as plain `color`. Decals are not part of the scene file and are cleared on restart. `d:remove()`, `decals.clear()`,
`decals.count()`; `d.alive` is false once it is gone. Custom surface shaders and blended materials do not get decals.

## Reflection probes

`reflection_probe({ position = ..., size = ... })` captures the scene from a box and makes the surfaces inside it
reflect that capture instead of the sky. Polished floors, mirrors and glass in a room then show the room's own walls and
lamps, not the horizon.

```lua
reflection_probe({ position = vec3(0, 2, 0), size = vec3(12, 4, 8) })              -- once, 128 px faces
reflection_probe({ position = vec3(0, 2, 0), size = 12, blend = 0.6, update = "always" })
```

The box is `size` (width, height, depth; one number = a cube), centred on `position`. A probe only applies to surface
points inside its box; the reflection ray is intersected with the box, so the reflection stays anchored to the room as
the camera moves (parallax correction). `blend` (0 to 1, default 1) mixes between the sky and the probe where several
overlap. At `blend = 0` the probe keeps its slot but skips captures; raising it again requests a fresh image.
`update` decides when the scene is captured again. `"once"` (default) captures on first sight and after a field changes.
`"always"` keeps refreshing as capture capacity permits, including for moving objects or lamps. A continuously
moving probe can display a recent capture while its original centre remains inside the live box. Projection
uses the captured origin, not the new centre. A teleport beyond the box, replacement, scene change or a change
to the probe settings invalidates pending work. This tolerance does not apply to `"once"` or `"manual"`. `"manual"` also
supports explicit refresh with `p:update()`. Interactive frames rotate between eligible probes, starting at most one
capture per draw. A screenshot takes a fresh `"always"` capture instead of waiting for a superseded one. `resolution`
(16 to 128 pixels, default 128) trades detail for capture cost; it is rounded down to a power of two. Probes capture the
opaque scene without SSR, GI, fog or other probes. Each capture uses the sun, diffuse sky light and up to 16 local
point or spot lights, including lights behind the main camera. Lights whose ranges reach the probe centre come first;
ties go to nearer lamps. Capture lighting is unshadowed, so it can leak through a wall. Main-view light and shadow
budgets are unchanged. At most 32 probes exist; adding one more drops the oldest, and `alive` turns
false for a handle pushed out. Script-created probes are cleared on restart. A scene can also supply a
[`[node.reflection_probe]` component](../SCENE_FORMAT.md#reflection-probes): scripts have priority within the same
32 slots. A component does not create a Luau handle. `p.position`, `p.size`,
`p.blend`, `p.mode` and `p.resolution` read and write the live probe; `p:remove()` drops it.

## Object scripts

A script can belong to one object instead of living in `main.luau`. The module returns a table with optional
`props` (declared properties and their defaults) and callbacks; every object that uses it gets its own instance:

```lua
-- src/door.luau
local Door = {}
Door.props = { open_angle = 90, speed = 2 }          -- types come from the defaults
function Door:start() self.closed = self.rotation end -- self.rotation is the object's rotation
function Door:update(dt)
    self.object:rotate_y(self.speed * dt)             -- self.object is the Object
end
function Door:on_collision(other, info) end
function Door:on_destroy() end
function Door:on_reload(old) end                      -- the file was saved while the game runs (hot reload)
return Door

-- main.luau
function start()
    local door = spawn(Mesh.cube(), "brown", { name = "Door" })
    door:attach_script("src/door.luau", { speed = 4 })   -- or `script = "src/door.luau"` in a .scene file
end
```

In a `.scene` / `.prefab` file the same is `[node.script]` with `path = "src/door.luau"` and `[node.script.props]`
(see `docs/dev/adr/0003-scene-and-prefab-format.md`); loading the scene attaches the scripts.

- **Callbacks** (all optional): `start(self)`, `update(self, dt)`, `fixed_update(self, dt)`, `late_update(self, dt)`,
  `on_collision(self, other, info)` (when a contact starts; `info` like in `obj:on("collision", ...)`), `on_destroy(self)`
  and `on_reload(self, old)`.
  The per-frame ones run after the global callback of the same name, one object after the other **in the order the
  scripts were attached** (not slot order), the same on every run. `start` runs once, before the first `update` of the object,
  at the first frame stage after the script was attached (so `door:attach_script(...)` in `start()` works).
  `on_destroy` runs when the object is destroyed (`obj:destroy()` / `destroy(obj)` and `scene.load(..., { replace = true })`:
  the object still exists; any other removal: it is already gone, only `self` state is usable) or the script is detached or replaced. A game restart or
  a save of `main.luau` recreates everything without calling `on_destroy`. Saving only a script file (or any module it
  requires) keeps the objects and their `self` state and swaps the code (see "Hot reload of modules" above); then
  `on_reload(self, old)` runs once for every running object of that script, the place to fix up `self` for the new
  code (`old` is the script's module table as it was before the save: `old.VERSION`, old defaults). In an object
  script `on_reload` is this per-object callback, not the module hook `function M.on_reload(old)` of plain modules.
- **`self`**: a table per object. `self.object` is the `Object`. Reading or writing a member of the Object on `self`
  (`self.position`, `self.visible`, `self:rotate_y(a)`) goes to the object; any other key is your own instance state
  (`self.closed`). Methods of the module are found on `self` too. `self.object:rotate_y(a)` skips the forwarding and is
  slightly faster in hot loops. A name one letter away from a member or a method (`self.positon`, `self.Position`) is an
  error with the right name; other unknown keys are `nil` as usual.
- **`props`**: values from the scene file / `attach_script` override the declared defaults and must have the same type
  (number, string, boolean, vector, color, table). In a scene file a vector prop is `[x, y, z]` and a color prop a
  color string (`"#ff8800"`, `"red"`) or `[r, g, b, a]`. A name the script does not declare is an error with a "did
  you mean". A prop name that is also an Object member (`position`, `color`, `visible`, `id`, ...) or `object` is
  rejected when the script loads. Props are the saved state of a script: `scene.save` writes the current value of every
  declared prop the script changed (`self.speed = 5`) or the scene had set; a prop still at its declared default is
  not written. Other fields of `self` (`self.closed`) are run-time state and are never saved.
- **Errors are isolated**: an error in a callback of one object (including an infinite loop cut by the 5 s limit, or
  a bad prop) marks only that object failed. It is logged once with the code, the script, the callback, the object name
  and its node id, shown as a line at the bottom of the screen, and sent to the editor; the game and all other
  objects keep running, and the failed object's callbacks are skipped until the game restarts. (An error in the global
  `main.luau` callbacks still stops the game, as before.) Codes: `SPK-1002` misspelled callback in the script,
  `SPK-1005` too long, `SPK-1008` bad prop, `SPK-1000` other.
- Misspelled callbacks (`Update`, `on_colision`) and a `render` function in an object script are errors with a hint.
- `obj.script` is the path (or `nil`); `obj.script = "src/x.luau"` attaches without props, `obj.script = nil` detaches.
  Attaching again replaces the script (the old one gets `on_destroy`, the new one `start`).
- Scripts are loaded through `require`: the module is cached per path, saving it reloads the game.

## Scenes and prefabs

A level is a `.scene` file and a reusable group of objects is a `.prefab` file (plain TOML, written by hand, by an agent or
by the editor; format in `docs/SCENE_FORMAT.md`).

```lua
local roots = scene.load("levels/arena.scene", { replace = true })   -- the level's root objects
local door = spawn("prefabs/door.prefab", { position = vec3(4, 0, -2) })
find("Leaf").color = "red"                                           -- a change to a prefab's object...
scene.save("levels/arena.scene")                                     -- ...is saved as an override
```

- `scene.load(path, opts?)` -> list of root Objects. `opts.replace = true` deletes every current object first (if the file
  cannot be loaded, nothing changes; scripts of the old objects get `on_destroy` while those still exist) and applies the file's environment (sun, ambient, background, fog, sky). Without it the
  objects are added, the environment stays and a node id already in use is renamed. A prefab instance in the file counts as
  one root.
- `spawn("x.prefab", props?)` -> the instance's root Object; `props` are the usual spawn props (`position`, `name`, `parent`, ...).
- `scene.save(path)` -> list of warnings. Writes every object and the environment; a prefab instance is written as
  `prefab = "..."` plus only what differs from a fresh instance (`[node.overrides]`), so a property set back to the prefab's
  value disappears from the file. Not available in a packed game (`spark build`); an object that cannot be saved (a mesh from
  `Mesh.custom`, a texture handle) is an error that names it. A removed prefab object, one moved
  inside its instance and a removed component are saved with the instance; the warnings list what a file cannot hold: a
  prefab object moved out of its instance. If another Spark writer changes the destination during the call,
  the save raises an error without replacing its bytes. The comparison is with the file at the start of `scene.save`,
  not the file at an earlier `scene.load`.
- Paths are relative to the game folder and cannot leave it. A missing or invalid file raises an error with the path (and the
  line, for a file that does not parse).
- Nested prefabs (format v2): a prefab may contain instances of other prefabs, to any depth. A node inside nested instances is
  addressed by the path of node ids through the instances (`"d1/handle/knob/material.color"` as an override key,
  `parent = "h1/d1/handle/knob"` for an added child). A prefab that contains itself is an error that shows the chain; instances
  nest at most 256 deep and expand to at most 200000 nodes. `spawn` and `scene.load` errors name the file, the node and the
  chain of instances.
- Hot reload: when a prefab file that the game read changes on disk, every live instance that uses it, directly or inside other
  prefabs, is rebuilt in place (same node ids; scene overrides, run-time changes and added children are kept; its objects are
  new). A file that does not parse, or no longer has a node an override names, is logged and the instances keep running.

## Streamed worlds

A big level can be a folder of square cells instead of one scene. `world.stream({ folder = "world", radius = 2 })`
keeps the cells within two cells of the camera loaded, instantiates at most one cell per frame (unless `budget` says
more) and unloads a cell only once it is more than one cell beyond the radius. Every node of a cell is a child of one
cell root, so unloading a cell is one subtree.

`world/world.toml` holds the cell size:

```toml
[world]
cell_size = 64
```

`world/persistent.scene` is loaded once and always stays (the environment and anything that must never unload).
`world/cell_X_Z.scene` holds the nodes whose **world** position is in that cell: `floor(x / cell_size)` on X and
`floor(z / cell_size)` on Z.

Split a big scene into these files with the CLI (deterministic, node ids are kept):

```sh
spark world split levels/big.scene --cell 64 --out world
```

A node whose parent lands in another cell becomes a root of its cell file and its world transform is baked into its
`transform`; sibling nodes in one cell keep their parent. The split writes `world.toml`, `persistent.scene` and one
`cell_X_Z.scene` per non-empty cell, and removes stale cells of an older split.

```lua
world.stream({ folder = "world", radius = 2, budget = 1 })
world.on("cell_loaded", function(cell) print("loaded", cell.file) end)
world.on("cell_unloaded", function(cell) print("unloaded", cell.file) end)
for _, cell in world.cells() do print(cell.x, cell.z, cell.file) end
local stats = world.stats()   -- same numbers as the `stream` member of spark bench/report --json
```

- `world.stream(opts?)` loads cells around the camera, or around `opts.target` (an object). `radius` 0..64 (default 2),
  `budget` 1..64 cells per frame (default 1).
- Reading, parsing, prefab expansion and decoding of plain textures and model files happen on a background thread;
  the frame thread attempts at most `budget` installations and checks at most 64 new paths per frame. Jumping to
  another area cancels irrelevant work. Returning to a cell never installs a late result from an earlier visit.
  A `guid:` asset reference is resolved when
  the cell is instantiated.
- `world.on("cell_loaded" | "cell_unloaded", fn, opts?)` gives the handler `{ x, z, file }`. Both are ordinary events,
  so priorities, `owner` and `once` work like every other `on`.
- `world.cells()` lists the loaded cells in X then Z order; `world.stats()` returns the counters
  (`cells_loaded`, `cells_loading`, `cells_pending`, `loads`, `unloads`, `errors`, `max_cells_per_frame`).
- Far from the origin positions lose precision: at 10 km they move in steps of 1 mm, at 100 km of 8 mm, and things shake.
  `world.auto_shift(4096)` moves the origin to the camera whenever it is farther away than that; `world.shift(offset)` does it
  at a moment the game picks. The origin moves in whole steps of 1024 m at the start of the next frame, and everything the
  engine knows moves with it: objects, bodies and joints, particles, water, navigation, sounds, tweens. Nothing jumps on screen.
- What a script remembers is its own business: `world.on("origin_shifted", function(by) spawn_point += by end)`.
  `world.origin()` is where the origin is now, so `position + world.origin()` is the place on the map. Scene files, saves of
  a scene and `net.replicate` use places on the map; positions in your own messages and saves need `world.origin()` added.
  `world.offset(obj)` is the same for the `position` of one object: zero when a parent carries it.
- `world.stop()` unloads every cell (objects of `persistent.scene` stay) and clears the stream.
- Desktop players can stream directly from a packed executable. Include the world folder in the build. Missing
  cells, the optional manifest and the persistent scene are not borrowed from loose files beside the executable.
  Web players cannot run the background cell loader.
- A cell that is missing is empty; a cell that fails to parse or instantiate is logged, counted in `errors` and not
  retried while the stream lives. Assets only a cell added are freed when it unloads (pinned and still-used ones stay).

## 3D models and animation (glTF)

```lua
local hero = spawn(Model.load("models/hero.glb"), { position = vec3(0, 0, 0) })
hero:play("walk")                                   -- loops, cross-fades from the previous clip (0.2 s)
hero:play("attack", { loop = false, fade = 0.1 })
wait_until(function() return not hero:is_playing("attack") end)
local hand = assert(hero:find("hand.R"), "missing hand.R on this rig")
spawn(Mesh.cube(0.1), "cyan", { parent = hand })   -- a marker follows the hand bone
```

- Formats: `.glb` (recommended), `.gltf` (+ .bin / images next to it), **`.fbx`** (binary or ASCII 7.x; see [FBX](fbx.md)) and **`.blend`** (see below). Export from Blender: File > Export > glTF 2.0,
  "+Y up", forward = -Z for Spark (models face -Z like every Spark object; `obj:look_at` turns -Z to the target).
- Supported: meshes (triangles, strips and fans), node hierarchy, base color factor + texture, normal map, emissive factor + texture,
  metallic / roughness factors + texture and occlusion (packed into one ORM map; used when `pbr = true`),
  alpha mask with its cutoff, `KHR_materials_unlit`, `KHR_materials_emissive_strength`, `KHR_materials_anisotropy` and `KHR_materials_iridescence` (factors),
  `KHR_mesh_quantization`, sparse accessors, `EXT_texture_webp`,
  skins (the 4 strongest bones of every vertex, also from `JOINTS_1`; CPU or GPU skinning), morph targets and animations of translation / rotation / scale / morph
  weights (step, linear, cubic). Vertex colors (`COLOR_0`, linear RGB or RGBA) multiply the base color factor and texture;
  RGB defaults to full alpha, and a missing color to white. Masked and blended materials use the interpolated alpha.
  A file with several scenes gives its default one. A node with a negative scale shows its front like any other.
- Each map of a glTF material (base color, normal, metallic / roughness, occlusion, emissive) reads the UV set its
  `texCoord` names, with its own `KHR_texture_transform` (offset, rotation, scale). The coordinates of the base color
  become the mesh's UVs. A map that reads another set adds a second UV set to the mesh, 8 bytes per vertex; models without
  one pay nothing. A material can use two different sets besides the fabric maps; a third falls back to the base color's
  with a warning. A script that replaces a map keeps these coordinates. Shaders: `f.uv2`, `spark_map_uv` ([shaders](../SPARK_SHADERS.md)).
- Not read, with a warning where it matters: points and lines, lights and cameras in the file, clamped or mirrored textures
  outside 0..1 (they repeat). Files that require Draco, meshopt or Basis Universal compression are refused with a hint.
- Plain models keep classic shading until you set `obj.pbr = true`. A nonzero `KHR_materials_clearcoat` or
  `KHR_materials_transmission` factor enables PBR on that part automatically. Coat roughness is independent of
  base roughness; glass preserves the glTF base roughness (default 1), including with `KHR_materials_ior` and
  `KHR_materials_volume`. These extensions use factors only; coat, transmission and thickness textures are not read.
  `KHR_materials_sheen` keeps its independent linear RGB and roughness factors (both default to zero).
  A nonblack tint turns PBR on. Each built-in sheen map accepts its own `KHR_texture_transform`
  (scale, rotate about the top left in radians, then translate), even when sharing an image. The inner
  `texCoord` overrides the outer index. Rigid and skinned glTF/GLB primitives can supply separate dense
  or sparse `TEXCOORD_n` accessors in a GLB binary chunk, base64 data URI or external buffer.
  Keep external files beside or below the model in the same asset layer (loose files or pack);
  loose paths must not use links. These two coordinates travel with the mesh, apart from those of the other maps.
  A custom shader retains its own textures.
  Affected primitives stay at full detail rather than using a generated LOD with different vertex order.
  Skinning and morph targets preserve these UVs on both CPU and GPU. An unsupported
  optional transform falls back to the outer mapping with a warning; required unsupported mappings are
  rejected on both direct and cached imports. Press F for separate and packed maps in the example.
  In the offline check kit’s `tests/fixtures/games/graphics/fabric-lab`, press Space to compare imported sheen with a matte surface.
- **`.blend`**: `Model.load("models/tree.blend")`, `spawn`, scenes, the editor and `spark check` take a Blender file like a
  `.glb` one. An installed Blender exports it in the background (animations, modifiers applied, custom properties); the
  result stays in `spark-import/` until the file or the Blender version changes, so only the first load waits. After changing
  a texture outside the `.blend` file, save the file again. Blender is found through the environment variable
  `SPARK_BLENDER`, the editor's settings, `PATH` and the usual install folders, newest version first; without one a model
  exported earlier still loads, and any other gives an error. Scripts inside the file never run. An export may take
  300 seconds (`SPARK_BLENDER_TIMEOUT` sets another limit). A mesh with shape keys keeps them and leaves its modifiers out.
  An exported game contains the converted model in place of the `.blend` file and never needs Blender. Files that no script
  or scene names and that were never loaded are left out of it.
- `Model.load(path)` -> Model (cached by path). `model.name`, `model.animations` (list of clip names), `model.size`
  (bind-pose size vector), `model:duration(name)`. `model:free()` drops it with its meshes and textures when a level is left (an
  error while objects of the scene use it); nothing loaded from files goes away on its own before `restart()`.
- `spawn(model_or_path, material?, props?)` -> root Object (empty, named after the file); every glTF node becomes a
  child object with the node's name, so bones can be found, moved and used as parents. `spawn("models/x.glb", props)`
  loads and spawns in one go. A `material` replaces every part's material. The second argument can be a color table,
  e.g. `spawn(model, {1, 0, 0}, {name = "Red"})`. As with a mesh, use only one table of object properties.
- `obj:play(name, { loop = true, speed = 1, fade = 0.2, restart = false })` - starts / cross-fades to a clip.
  Playing the clip that is already playing only changes its options (use `restart = true` to start over).
  A finished one-shot clip (`loop = false`) holds its last frame.
- `obj:play_layer(name, clip, opts?)` plays a separate layer over the base animation or state machine. Options are
  `weight` (0..1), `speed`, `loop`, `additive`, `mask` (model node names, including their descendants), `fade` (seconds
  to fade in; a replaced layer fades from its current weight, so swapping a clip does not pop) and `order` (layers
  blend from the lowest order up, ties by name, so a higher order wins where masks overlap). Additive layers use the
  model's bind pose as their reference. Layers trigger clip markers.
  `obj:set_layer_weight(name, weight, fade?)` moves a layer's weight smoothly (aim, upper-body reload, breathing).
  `obj:stop_layer(name, fade?)` fades a layer out and removes it, restoring the affected pose. `obj:stop()` affects
  the base animation, and each layer can be stopped separately.
- `target_model:retarget(source_model, clip, new_name, { map = { ["source bone"] = "target bone" }, scale = 1 })`
  copies an animation to a loaded model. Unmapped node names must match, and each animated node needs a unique match.
  Translation, rotation and scale are transferred relative to each model's bind pose. `scale` multiplies translation
  offsets. The new clip belongs to the loaded model and is available to its instances until that model is reloaded.
- `target_model:retarget_humanoid(source_model, "walk", "hero_walk", { Pelvis = "hips" })` is the opt-in humanoid
  variant. An optional source-to-target map wins over exact names and then common aliases such as `mixamorig:LeftArm`
  and `upper_arm.L`. It transfers joint turns through the two parent bind frames and scales translation offsets by
  corresponding bone lengths (median ratio for roots). The rigs need a common facing direction and corresponding
  animated bones. Supply explicit names for ambiguous matches. This does not invent missing joints or foot contacts.
- `obj:morph_weights(node, weights?)` reads or replaces the per-instance glTF morph weights of a model node. Supply one
  finite value per target. Morph positions, normals and tangents are applied before skeletal skinning.
- `obj:lips(sound)` moves the mouth to what a sound says; the shapes are found in the sound itself, so any language works and
  nothing has to be prepared. `hero:lips(sound.play("voice/hello.ogg", { at = hero }))`, `avatar:lips(player)` for the
  voice chat, `me:lips("mic")` for the microphone. Morph targets are found by their usual names (VRM and MMD vowels, Oculus
  visemes, ARKit); others are named with `{ targets = { aa = "Mouth_Open" } }`, and a face of bones with
  `{ jaw = "Jaw", jaw_angle = 20 }`. It is added to the clip that plays. `obj:mouth()` tells the shapes, for a mouth you
  draw yourself.
- `obj:stop(fade = 0.2)`, `obj:is_playing(name?)` (finished one-shot = false), `obj:animation()` -> current clip name or nil,
  `obj:animation_time()` -> seconds, `obj:set_animation_speed(s)` (multiplies every clip; 0 freezes the pose), `obj:animations()` -> names
- `model.nodes` -> names of all nodes; `spawn("pack.fbx", { node = "Oak_01" })` spawns only that node and its children (the table is
  not changed: it can be used again),
  moved to the origin in X / Z: models that hold a whole kit (a tree pack, a prop sheet) are used one part at a time
- `obj:find(name)` -> first descendant with that name (any depth) or nil
- `obj:paint(material_or_color)` - sets the material of the object and all its descendants that have a mesh
- Without playing anything a model shows the first frame of its first clip.
- `obj:animation_events("walk", { { time = 0.3, name = "footstep" } })` replaces the markers for that clip on the object.
  A marker carries values in `payload`: `{ time = 0.5, name = "grab", payload = { damage = 10, surface = "gravel",
  loud = true, at = vec3(1, 0, 2) } }` - a number, a string, true/false or a vector, and any other kind of value is an
  error that names the marker. Listen with `obj:on("animation_event", function(name, clip, time, payload) ... end)`:
  `payload` is the marker's table of values, empty when it carries none. Markers fire after animation advances and before
  `late_update`, including across loops and reverse playback; a marker at time zero fires at playback start and on loop wraps.
- A model that came from a `.scene` animates too: `find("Hero"):play("walk")` works as long as its nodes kept their names.

- `obj:play(name, { inertial = true })` does not mix the two clips: the body keeps the speed it had and flows into the new
  clip during `fade`. It costs one clip instead of two and feet do not slide as they do halfway through a mix.
- `graphics.animation_lod` (default true) poses characters that are small on the screen or out of sight less often. Their
  clips, markers and root motion keep the right time.

State machine (instead of `play`):

```lua
hero:animate({
    initial = "move",
    states = {
        move = { blend = { param = "speed", { 0, "idle" }, { 2, "walk" }, { 5, "run" } } },   -- in step with each other
        jump = { clip = "jump", loop = false },
    },
    transitions = {
        { from = "move", to = "jump", when = "jump" },
        { from = "jump", to = "move", after = 1, fade = 0.3 },      -- when the clip has played to its end
    },
    triggers = { "jump" },                                          -- go back to 0 when used
})
hero:set_param("speed", length(velocity))
if input.action_pressed("jump") then hero:trigger("jump") end
```

- `when`: `"speed > 0.1"`, `"grounded"`, `"!grounded"` or a list (all must hold); a transition without `from` starts anywhere.
  `hero:animation_state()` is the state. `play` and `stop` end the machine.
- States can be grouped: `walk = { clip = "walk", parent = "move" }` puts a state into `move = { start = "walk" }`. A
  transition from a group leaves from all its states, and one into a group enters `start` (without it, a state of the group). With
  `remember = true` the group goes on in the state it was left in. `hero:in_animation_state("move")` is true in all of them.
- A sample of a blend may play another state instead of a clip: `{ 3, state = "sprint" }`, so blends go inside blends (8 deep).
- `inertial = true` in a transition works as in `obj:play`.
- For motion controlled by two axes, use `move = { blend2d = { x = "strafe", y = "forward", { 0, 0, "idle" },
  { -1, 0, "left" }, { 1, 0, "right" }, { 0, 1, "walk" } } }` and update both parameters with `set_param`.
  Samples are mixed by inverse squared distance; an exact sample plays that clip alone. Clips remain synchronized.
- `hero:root_motion("hips")`: the bone's horizontal movement moves the object. `hero:root_motion("hips", false)` only reports it:
  `hero:move(hero:root_motion_delta())` moves a character controller. `hero:root_motion(nil)` turns it off.
- After enabling root motion, `hero:motion_warp(point, 0.35)` corrects the clip's horizontal displacement so the
  root meets a world-space point in 0.35 game seconds. It keeps the original vertical animation and continues the clip
  after the window. With `root_motion(node, false)` apply `root_motion_delta()` yourself each frame; a blocked controller
  contributes its actual position to the next correction. Pausing the animation freezes the window. Pass `nil` to cancel.
- IK and foot placement (`obj:ik`, `obj:foot_ik`): see the "IK and foot placement" section.

Bones that swing and bones that follow:

```lua
hero:spring_bones({
    { bone = "tail_1", stiffness = 3, damping = 0.4, gravity = vec3(0, -4, 0), radius = 0.03,
      balls = { { bone = "hips", radius = 0.18 } } },
})
hero:constrain_bones({
    { bone = "head", source = "Lamp", rule = { type = "aim", axis = vec3(0, 0, -1), limit = math.rad(70) }, weight = 0.8 },
    { bone = "forearm_twist", source = "hand", rule = { type = "twist", axis = vec3(0, 1, 0) }, weight = 0.5 },
})
```

- A spring starts at `bone` and takes all the bones below it. `balls` keep the chain out of the body.
- A constraint takes its `source` from the bones of the model first, then from the objects of the scene. The rules are `copy`,
  `copy_position`, `copy_rotation`, `copy_scale`, `aim` and `twist`. They are solved in the order of the list.
- Both are fields of the `animator` component too (`springs`, `constraints`), so the editor sets them without a script.

### Cutting and compressing clips

A file next to the model, `hero.clips.toml` for `hero.glb`, cuts long takes into clips with names:

```toml
fps = 30                # start and end count frames; without it they are seconds
only = true             # drops the takes the clips were cut from

[[clip]]
name = "walk"
from = "Take 001"       # absent = the first clip of the file
start = 10
end = 42
```

Keys that change nothing are dropped when a model loads. `tolerance` sets how far a curve may move (default 0.00002: metres, or
half radians for turns); `tolerance = 0` keeps every key. The file is watched like the textures of the model.

## IK and foot placement

- `hero:ik("foot", { upper = "thigh.L", lower = "shin.L", tip = "foot.L", target = point, pole = point?, weight = 1 })` bends a limb to a
  target; `hero:ik("head", { bone = "head", target = enemy, axis = vec3(0, 0, -1), limit = 1.2 })` turns a bone to it. Set again to move the
  target; `hero:ik("foot", nil)` removes it.
- `hero:ik("tail", { root = "tail.1", tip = "tail.9", target = point, pole = point?, weight = 1 })` bends a chain of any length (tails,
  tentacles, spines, cranes) so that its last bone reaches the target; the bones between lean to `pole`.
- `hero:ik("rope", { root = "bone.1", tip = "bone.20", spline = curve, offset = 0, twist = 0 })` lays a chain along a `Spline` in world
  space. The first bone moves to the curve, `offset` metres from its start, and the bones keep their lengths; a chain longer
  than the curve goes on straight. Raise `offset` every frame and the chain crawls along the curve.
- `hero:foot_ik({ left = { upper = "thigh.L", lower = "shin.L", tip = "foot.L" }, right = { ... }, pelvis = "hips" })` plants the
  feet on stairs and slopes every frame: a ray from each animated foot finds the ground (physics bodies, `layers` to
  filter), the foot moves there (`foot_height` above, default 0.08 m) and tilts to the slope, and the pelvis lowers so the
  far leg reaches. A foot with no ground within `max_step` (0.5 m) stays as animated; changes ease in at any frame rate.
  `hero:foot_ik(nil)` removes it.
- `hero:full_body_ik({root = "hips", targets = {{bone = "hand.R", target = grip}, {bone = "foot.L", target = planted}}, max_shift = 0.1})`
  solves hands, feet and their shared ancestors together after limb IK. Each world-space target (vector or object position
  sampled at the call) may have a `weight` from 0 to 1. Call again for moving goals. Supply 1..16 distinct descendants
  of the root (up to 128 bones total); `iterations` is 1..24 (default 12). The optional `limit` is each joint's maximum
  turn from the animated pose, in radians (default pi). Only the root bone may translate, by at most `max_shift` metres
  (default 0); the game object never moves. Unreachable goals keep the best bounded pose. `hero:full_body_ik(nil)` releases it.

## Motion matching

Motion matching picks the next pose from the clips themselves instead of a state machine: it builds a database of poses
and each search finds the one that best continues the path the game wants.

```lua
hero:motion_matching({
    clips = { "walk_forward", "walk_left", "walk_right", "turn_left", "turn_right", "stop", "idle" },
    features = { "foot.L", "foot.R", "pelvis" },   -- places and speeds, relative to the root
    trajectory = { 0.33, 0.66, 1.0 },                -- compare the path 1/3, 2/3 and 1 s ahead
})

function update(dt)
    local move = input.vector("left", "right", "down", "up")   -- -1..1
    local forward = camera:forward()                           -- where the character should go
    local right = camera:right()
    local velocity = (right * move.x + forward * -move.y) * walk_speed
    hero:motion_target(velocity, forward)
end
```

- `obj:motion_matching(spec)` samples every clip (`sample`, default 1/30 s) and keeps, for each sample, the places and
  speeds of the `features` bones relative to `root` plus the root's future places and directions at the `trajectory`
  times. Build it once when the clips are loaded; `obj:motion_matching(nil)` stops matching.
- `obj:motion_target(velocity, facing?)` is the desired velocity in world units per second. `facing` is where the
  character should face at the end of the trajectory window: pass the camera forward and the path curves towards it; a
  zero velocity asks for a stop. `root` defaults to a node named `root` or `hips`, else the first bone a clip moves.
- Every `search` seconds (default 0.1) the engine compares the desired path (and the pose that plays now) with every
  sample and cross-fades to the best one over `blend` seconds (default 0.15). Clips must loop. The search is
  deterministic and visits at most `MAX_MOTION_SAMPLES` poses, so its cost is fixed by the database size.
- `obj:play` and `obj:stop` end motion matching, like they end a state machine. Root motion and IK still apply.

## FBX models

`Model.load("x.fbx")` / `spawn("x.fbx")` read Autodesk FBX 7.x (binary and ASCII; FBX 6.x ASCII is not supported): node
hierarchy, polygon meshes (split per material), normals, UV sets (the color and the normal texture may name different ones), unit scale and up axis (converted to meters, Y up), skins
(4 influences per vertex) and animation stacks (translation / rotation / scale curves, one clip per stack, named like the stack).
Pivots, blend shapes, cameras and lights are ignored. Textures are found next to the file (any folder written in the FBX is
ignored; case, spaces vs underscores and the image extension do not matter) and PBR sets are discovered by name:
next to `Oak_bark_Basecolor.png` the loader uses `_Normal`, `_AO`, `_Roughness`, `_Metallic`, `_Opacity` / `_alfa` when they exist
(opacity is merged into the color alpha, AO / roughness / metallic into one ORM map). FBX materials are PBR (`mat.pbr`) by default.
`SPARK_FBX_DEBUG=1` logs axes, skin bind-pose deviation and every mesh / material found.

## Animation machines in a scene (animator)

The machine can also be part of the level: a node carries the `animator` component, so it plays from the moment the scene
loads, the inspector edits it and the file saves it, and a script still drives it with `set_param` / `trigger`. A state
plays a `clip` or a `blend_space`, and `events` are the markers of a clip, with the values they carry:

```toml
[node.animator]
initial = "idle"
states = [
    { name = "idle", clip = "idle" },
    { name = "walk", clip = "walk" },
]
transitions = [{ to = "walk", when = ["speed > 0.1"] }]   # no "from": starts anywhere
events = [
    { clip = "walk", time = 0.5, name = "footstep",
      payload = [{ name = "damage", number = 10 }, { name = "surface", text = "gravel" }] },
]
```

- `blend_space = { x = "speed", samples = [{ x = 0, clip = "idle" }, { x = 2, clip = "walk" }] }` mixes the clips of one
  state by a parameter; `y = "strafe"` with a `y` in every sample gives it two axes, the same points `blend2d` takes.
  A `clip` and a `blend_space` in one state is an error; the machine is checked when the level loads, and an unknown
  clip or state names what the model has.
- `parent = "move"` puts a state into the group `move`, a state without a clip; `start` and `remember` work as in `obj:animate`.
  `inertial = true` in a transition keeps the speed of the body. `place = [x, y]` is where the editor's State graph draws the state.
- `springs` and `constraints` take the lists of `obj:spring_bones` and `obj:constrain_bones`; an entry without a bone does nothing.
- Each state can carry `layers = [{ name = "arm", clip = "reach", mask = ["hand.R"], weight = 0.5, order = 2 }]`.
  A layer starts on state entry, not on every frame, and ends on exit. Layers accept `speed`, `looping`, `fade`
  (seconds to fade in), `additive`, `mask` (bone subtrees, empty means the whole rig), `weight` and `order`.
  Play a script layer with the same name to override it until stopped. Use at most 32 names per state, 256 layers
  per machine. Scenes and snapshots keep these definitions, not the current playback time.
- The markers of the component fire exactly like the ones of `obj:animation_events`, so one
  `on("animation_event", function(name, clip, time, payload) ... end)` listener sees both, payload included;
  `obj:animation_state()` reports the state the authored machine runs. `obj:animate` replaces it for that object.

## Particles

An emitter is the object's `particles` component: it can be authored in a scene file, it is saved and reloaded with the
scene, and a script reaches the saved one with `obj:particles()`.

```lua
local smoke = fire:particles({ rate = 30, life = { 1, 2 }, speed = { 0.5, 1 }, size = { 0.2, 1 },
    color = { "#ffaa33ff", "#33333300" }, gravity = vec3(0, 1, 0), texture = "assets/puff.png" })
smoke.emitting = false
spark:particles({ rate = 0, life = 0.4, speed = { 2, 6 }, spread = math.pi, blend = "additive", size = { 0.08, 0 } }):burst(40)
```

```toml
[[node]]
id = "fire"
name = "Campfire"

[node.transform]
position = [0, 0.2, 0]

[node.particles]
rate = 30.0
life = [1.0, 2.0]
speed = [0.5, 1.0]
spread = 25.0                                    # degrees in the file, like a spot light angle
color = { start = "#ffaa33", end = "#33333300" } # birth, death
shape = { type = "sphere", radius = 0.2 }        # "point", or { type = "box", size = [1, 1, 1] }
texture = "assets/puff.png"                      # a project path
grid = { columns = 2, rows = 2 }                 # the cells play over the life
seed = 7                                         # the same document makes the same particles
```

- `obj:particles(spec)` gives the object an emitter (one per object; the old one is replaced). Ranges are `{ a, b }` (exactly two) or
  one number: `life` (s), `speed` (m/s), `spin` (rad/s) are picked per particle; `size` and `color` go from birth to death.
  `color = { 1, 0.5, 0 }` is one color; a fade is two colors, `{ "red", "#ff000000" }`. With no spec, `obj:particles()` returns
  the emitter the object already has, including one that came from the scene file; an object without one is an error.
- Fields and their defaults: `rate` 20 (particles per second), `life` 1 s, `speed` 1 m/s, `direction` vec3(0, 1, 0) in object
  space, `spread` 0.4 (half angle; radians in Luau, degrees in a file, pi = everywhere), `shape` a radius (sphere) or a vector
  (box size), `gravity` vec3(0, 0, 0) m/s2, `drag` 0 (share of the velocity lost per second), `size` 0.2 m, `color` white
  fading to transparent, `spin` 0 (radians per second, random in the range), `blend` `alpha` / `additive`, `texture` (a path,
  saved as a project path; no texture draws a soft round sprite generated by the engine) with `grid` 1x1 (columns and
  rows, 1 to 64: the cells play over the life),
  `["local"] = true` moves the particles with the object, `max` 1000 (clamped at 20000), `duration` (s; absent = until
  stopped), `seed` 0. Defaults are left out of the file.
- `size_curve = { { 0, 0.2 }, { 0.3, 1 }, { 1, 0 } }` multiplies the size over the life; `colors = { "#fff0a0", "#ff7020", "#30303000" }`
  replaces `color` with as many colors as you like, spread evenly or placed with `{ at = 0.4, color = ... }`.
- `style`: `"sprite"` faces the camera, `{ type = "streak", length = 0.05 }` is drawn out along its way (seconds of it), `"flat"` lies in the plane
  of the object, `"ribbon"` is one band through the particles in the order they were born, and `{ type = "mesh", model = "shard" }`
  makes every particle a model (a path, `box`, `sphere` or `shard`). `lit = true` lets the lamps and the sun light them.
- `forces`: a list of `{ type = "pull" }`, `"vortex"`, `"turbulence"`, `"wind"` (the wind of `graphics.wind`) and `"field"` (an `.fga` file that
  Unreal, Houdini and others export).
- `collide = true` lets the particles hit the bodies of the world, or `{ bounce = 0.3, friction = 0.2, radius = 0.5, wear = 0 }`: `radius` is
  a share of the size, `wear` the share of the life lost per hit.
- `children = { { emitter = "Smoke", on = "death", count = 4, inherit = 0.2 } }` feeds the emitter of a child object by name, on `birth`,
  `death`, `hit` or, `count` a second, while `alive`. Give that emitter `rate = 0`. In a scene a child emitter without a name does nothing.
- `light = { intensity = 2, range = 4, count = 4 }` puts lamps on a few of the particles, in their color.
- `color` and `grid` are two values either way: Luau takes `color = { from, to }` and `grid = { columns, rows }`, a scene file
  takes the named fields `color = { start = ..., end = ... }` and `grid = { columns = ..., rows = ... }`.
- The emitter is a component, so the scene keeps it: a saved `[node.particles]` starts its particles when the scene loads,
  before any script runs. Its paths (`particles`, `particles.rate`, `particles.color`, `particles.texture`, `particles.seed`, ...)
  are the fields above, so the editor inspector edits them, `spark schema` lists them, and an agent edits them with MCP
  `scene_apply`: `{"op":"set","node":"fire","path":"particles.rate","value":60}`, or `add_component` / `remove_component` with
  `"particles"`. Each edit is undoable, like any other command.
- `seed` seeds the random numbers of that emitter: the same document makes the same particles in every run.
- `p.emitting`, `p.rate` (writes the component field, so the scene keeps the rate), `p.count`, `p:burst(n)`, `p:remove()` (removes
  the component). When the object is destroyed its particles finish. Local particles keep the last world transform,
  including their parents. You can read `p.count` as the effect fades, but not start new bursts or change its rate.
- The default is CPU simulation. Use `p:set_compute(true)` to run a persistent 3D stream: the GPU advances
  live particles and writes their billboards. Use `p:burst(n)` as often as needed, including while `p.rate` is
  positive. Life ranges, drag, gravity, local space, spin and atlas cells work as usual. Alpha keeps a CPU
  sort per emitter, back-to-front along the camera's view direction. Equal depths keep birth order;
  additive avoids sorting. The CPU still generates seeded births,
  counts survivors and keeps the data needed to recover missed frames without a GPU readback.
  `p:set_compute(false)` resumes CPU simulation without restarting the effect. The choice is runtime-only;
  `p.compute` reports the request, not device support. A device below the compute or buffer limits uses CPU
  billboards. The mesh grows in steps as particles need slots, up to 20,000. Raising `max`
  alone does not allocate those slots; a growth step restores the live stream on the new buffer. In
  the offline check kit’s `tests/fixtures/games/graphics/particle-bursts`, press **C** for the stream and **Space** to compare CPU and compute.
- For a single one-shot effect without persistent simulation, use
  `local p = obj:particles({rate = 0, life = 1.5, blend = "additive", max = 8192, speed = {2, 8}, spread = math.pi})`
  and call `p:burst_gpu(8192)` **once**. It emits even when it returns false: do not also call `burst`.
  True means a vertex-shader batch was prepared, not that a headless run displayed a frame.
  The emitter must be empty with zero rate and drag, one lifetime, additive blending and world-space motion.
  Otherwise the same call keeps the current mode (false). It also returns false when no particles are born
  or the shader is unavailable. With compute enabled, use the ordinary `burst` method.
  The usual seed, cap, gravity, spin and atlas apply. Birth records upload once, then the GPU evaluates each
  billboard from elapsed game time and the batch's accumulated gravity. An edit or overlapping burst continues
  on the CPU from the current poses. Counts and lifetimes do not require a GPU readback.

`draw.sprites(entries)` draws sprites in ascending `depth`, keeping input order for equal depths. Each entry supplies
`texture`, `x`, `y`, optional `depth` (default zero) and optional `opts` accepted by `draw.sprite`. This can be used to
sort characters by their feet position when drawing a 2D world.

## Sequences

A sequence moves many objects along one clock: a door that opens with a sound, a lift, a cut-scene. It is the `sequence` component of
an object, made in the Timeline panel of the editor or by a script, and it is saved with the scene.

```lua
local door = find("Door")
door:sequence({
    tracks = {
        { kind = { type = "property", property = "transform.position", keys = {
            { time = 0, value = { 0, 0, 0 } }, { time = 1.5, value = { 0, 3, 0 }, ease = "out" } } } },
        { target = "Lamp", kind = { type = "property", property = "light.intensity", keys = {
            { time = 0, value = { 0 }, ease = "hold" }, { time = 1, value = { 4 } } } } },
        { target = "Guard", kind = { type = "clips", cues = { { time = 0.5, clip = "wave" } } } },
        { kind = { type = "events", cues = { { time = 1.5, name = "door_open", text = "north" } } } },
    },
}):play()
on("door_open", function(text, object) print(text, object.name) end)
door:on("sequence_finished", function() print("done") end)
```

- `target` is the name of an object; a track without one moves the owner of the sequence. `muted = true` switches a track off.
- A `property` track takes any number, vector, color or switch of a component by its path (`transform.position`, `material.color`), `visible`,
  or `param.speed` for a parameter of the state machine. `value` is a list of numbers. `ease` shapes the way to the next key: `smooth`
  (default), `linear`, `hold`, `in`, `out`, `in_out`.
- `clips` play clips of a model, `sounds` play files at the place of the target (`path`, `volume`, `range`), and `events` call the listeners of
  `on(name, fn)` with the text and the owner.
- `cameras` show the view of the object named `camera` from `time` on, blending over `blend` seconds; an empty name goes back to the
  game camera.
- `obj:sequence()` returns the player: `play`, `pause`, `stop`, `seek(time)`, `playing`, `time`, `duration`, `speed` and `looping`.
  `autoplay = true` starts it with the scene. Snapshots keep the time of a running sequence.
- For shots written in code, with callbacks in between, see the cut-scene timeline below.

## Cut-scene timeline

`timeline(cues)` starts a sequence in game time. Mix the four `Cutscene` tracks with direct property moves and
callbacks. Times are seconds from the start. Cues at the same time run in list order, so put the target's move
before its camera shot when tracking a moving object.

```lua
on("gate", function(message) print(message) return nil end)
local scene = timeline({
    Cutscene.camera(0, { position = vec3(0, 2.5, 6), fov = 43, look_at = door }, 1),
    Cutscene.animation(0.1, latch, "unlock"),
    Cutscene.audio(0.22, "assets/latch.wav", { at = latch, volume = 0.65 }, 0.8),
    { at = 1, target = door, to = { position = vec3(0, 6, 0) }, duration = 2 },
    Cutscene.event(3, "gate", "The door is open"),
})
```

- `Cutscene.camera(at, shot, duration?)` cuts immediately or moves from the current camera over `duration`.
  Supply any of `position`, `fov` (1..179), and either `rotation` or `look_at`. A point or live object in `look_at`
  keeps the camera aimed throughout the shot. Stop any active camera rig before taking over the camera.
- `Cutscene.animation(at, actor, clip, opts?, duration?)` plays a model clip. Takes the options of `actor:play`
  but defaults to `loop = false, restart = true`. A later call to `actor:play`, even for the same clip, transfers
  control back to the game.
- `Cutscene.audio(at, path, opts?, duration?)` starts one voice with the same options as `sound.play`, including
  a positional source in `opts.at`. The first argument is the cue time, not the sound position.
- A positive playback `duration` stops that clip or sound at the end of its span and extends the timeline as
  needed. Loops require a duration. Without one, a one-shot only schedules its start and can play past a natural finish.
- `Cutscene.event(at, name, ...)` calls `emit(name, ...)` once. For arbitrary script code use `{ at = 1, action = fn }`.
- `{ at = 1, target = door, to = { y = 6 }, duration = 2 }` moves properties linearly from their values when the
  cue starts. With no duration, it sets them immediately. Conflicting tracks apply in cue order.

The returned handle exposes `active`, `finished`, `paused`, `time`, and `duration`. Use `scene:pause()` and
`scene:resume()` to hold or continue the clock, active clips and individual sounds without pausing a whole mixer bus.
`scene:cancel()` stops owned playback, drops future cues and leaves camera and property values where they are.
Sounds and animations started in an arbitrary callback remain under your control. Try Space in the offline check kit’s `tests/fixtures/games/gameplay/cutscene`.

## Tweens

```lua
tween(door, { rotation = vec3(0, math.rad(90), 0) }, 0.8, "out_back")
tween(camera, { fov = 40 }, 0.3)
tween(lamp, { color = "#ff3010" }, 1, { ease = "in_out_sine", loop = true, yoyo = true })
local t = tween(ui, { alpha = 1 }, 0.5, { delay = 1, done = function() print("shown") end })
t:cancel()
```

- `tween(target, goals, seconds, ease_or_options)` -> handle `{ active, finished, cancel() }`. `target` is an Object, `camera`,
  a light ref or any table; goals are numbers, vectors or colors (fields are read when the tween starts, after `delay`).
- options: `ease` (default `"out_quad"`), `delay`, `loop`, `yoyo` (there and back), `unscaled` (ignores `time.scale`, for pause menus),
  `done` (called when finished, not when cancelled), `owner` (stop when this object is destroyed). Destroyed targets stop the tween.
- eases: `linear in out in_out smooth in_quad out_quad in_out_quad in_cubic out_cubic in_out_cubic in_sine out_sine in_out_sine
  in_expo out_expo in_back out_back out_elastic in_bounce out_bounce`
- `lerp(a, b, t)` works on numbers, vectors and colors.

## Camera, lights

- `camera.position`, `camera.x/y/z`, `camera.rotation` (euler), `camera.fov` (degrees, default 60), `camera.near`, `camera.far`
- `camera:look_at(vec_or_obj)`, `camera:translate(v)`, `camera:forward()`, `camera:right()`, `camera:up()`
- `camera.ortho = 20` - orthographic camera showing 20 m vertically (strategy, 2.5D, editors); `nil` = perspective
- `camera:world_to_screen(pos)` -> `x, y, depth` in window pixels (nil when behind the camera)
- `camera:screen_to_ray(x?, y?)` -> `origin, direction` (default: mouse position)
- Default camera: (0, 3, 8) looking at the origin.
- `sun(direction, color?, intensity?)` - direction the light travels, e.g. `vec3(-0.5, -1, -0.3)`
- `ambient(color)`, `background(color)`, `fog(color, near=10, far=60)`, `fog(nil)` to disable
- `sky({ top = "sky", bottom = "#40382f", cubemap = "sky.png", blend = 1, lighting = 0 })` - sky behind everything
  instead of the flat background; every key is optional, `sky(true)` = default blue sky, `sky(nil)` to remove.
- `sky({ atmosphere = true, turbidity = 2, lighting = 1 })` - a physically based sky (Rayleigh + Mie scattering) baked
  from the current sun: blue overhead, red at sunset, a sun disk and a lit ground below the horizon. With `lighting`
  it also lights and reflects in PBR materials. Moving the sun re-bakes it (a day cycle is just `sun(...)` every
  frame; the sky follows once the sun has turned half a degree, and the lighting follows the sky); `follow_sun = false`
  keeps the first bake.
  `top` / `bottom` = gradient colors straight up / down; `cubemap` = image path of a 6:1 horizontal strip of square
  faces in +X, -X, +Y, -Y, +Z, -Z order (cached by path), drawn over the gradient with `blend` (0..1);
  `lighting` = image-based lighting strength: 0 keeps `ambient()`, above 0 the sky lights objects from every
  direction (blue from above, ground color from below) and PBR metals reflect it (rougher = blurrier)
- `sky({ clouds = 0.5, stars = 1, moon = true, lighting = 1 })` adds clouds whose lighting follows the sun,
  stars that fade in after sunset and a moon opposite the sun. Cloud shapes and star positions stay fixed as the
  sun moves. `clouds` (coverage) and `stars` (brightness) are clamped to 0..1 and default to 0; `moon` defaults to
  false. Setting any of these options, even to 0 or false, selects the procedural sky. Omit all three when using
  an image `cubemap`. With `lighting` enabled, the same sky appears in PBR reflections and lights the scene.
- Point / spot lights (up to 256 nearest visible lights per frame; a light the budget leaves out, or that no cluster lists, is counted in `lights_dropped`, and a pair a full cluster cuts in `cluster_overflow` of the `bench` / `inspect` JSON; up to 256 of them can cast shadows):
  - `light()` creates a point light with default settings. To place and tune it, use e.g.
    `light({ type = "point", color = "#ffd9a0", intensity = 1.5, range = 8, position = vec3(0, 3, 0) })` -> Object (invisible, only light)
  - `light({ type = "spot", angle = 30, softness = 0.3, ... })` - cone along the object's forward (-Z); aim with `rotation` or `obj:look_at(...)`
  - `light({ type = "rect", width = 2, height = 1, ... })` - a glowing panel: windows, lamps, screens. It shines along -Z, and
    PBR surfaces reflect its shape
  - `layers = 2` or `{ 1, 3 }`: the light only reaches objects with one of these `render_layers`
  - `cookie = "window.png"`: a picture in front of a spot light (blinds, leaves); `profile = "lamp.ies"`: how a real lamp spreads its
    light, from the file of its maker
  - `shadows = true` (also `obj.light.shadows`): the light casts shadows (PCF). Only the `graphics.light_shadows`
    nearest such lights in view get one; `obj.cast_shadow = false` keeps an object out. The object the light is attached to
    (a bulb mesh around it) never shadows its own light; a *separate* mesh spawned at the same position does, and hides
    the whole light, so attach the bulb with `spawn(..., { light = ... })` or put the light on the bulb object
  - `spawn(mesh, mat, { position = vec3(0, 3, 0), light = { type = "point" } })` attaches a light to the mesh.
    The nested `LightOptions` table holds only light settings; put `position`, `rotation`, `parent` and `name` on the object.
    Standalone `light(...)` takes a `LightSpec` with these object fields at the top level.
  - `obj.light` is a live handle or `nil`. Read or set `.type .color .intensity .range .shadows`; assign a light with
    `obj.light = {...}` or remove it with `obj.light = nil`. Range defaults to 10 m for point lights, 15 m for spots.
    Only spots accept `.angle` (degrees) and `.softness`; both read as `nil` on point lights.
  - Flicker: change `obj.light.intensity` in `update`; flashlight: spot light that follows `camera.position/rotation`

## Several cameras

`cameras.add({...})` draws the scene once more, into a texture or over a part of the screen.

```lua
local monitor = Texture.target(512, 288)
cameras.add({ position = vec3(6, 5, 6), rotation = vec3(-0.5, 0.8, 0), target = monitor, every = 2 })
spawn(Mesh.quad(3.2, 1.8), Material.texture(monitor):with_unlit(), { position = vec3(0, 2, -3) })

camera.rect = { 0, 0, 0.5, 1 }                                          -- split screen: the main camera on the left
local second = cameras.add({ rect = { 0.5, 0, 0.5, 1 }, object = player2, position = vec3(0, 3, 6), effects = true })
second:look_at(player2)
```

With `object` the camera moves with that object and `position` / `rotation` are relative to it. `every = n` draws every n-th
frame. Every camera costs about as much as drawing the scene again at its size, so small targets are cheap and a second full screen
is not. The 2D canvas (`draw`, `ui`) goes over all cameras. `graphics.taa`, GPU culling and the refresh of light and
reflection probes stay with the main camera; a camera with `effects` uses FXAA in place of TAA. Flat mirrors
(`mat:with_mirror()`) work for every camera, each with pictures of its own; `mirrors = false` saves them where nobody looks
closely. Extra cameras are not part of the scene file and are removed on restart.

## Labels, sprites and outlines

```lua
local name = label("Guard", { position = vec3(0, 2.2, 0), parent = guard, size = 0.3, outline = 0.08 })
name.text = "Guard (sleeping)"
name:set_label({ color = "red" })

spawn(Mesh.quad(2, 3), Material.texture("tree.png"):with_billboard("upright"))       -- turns to the camera
flame.material = Material.texture("fire.png"):with_unlit():with_frame(8, 4, frame)      -- one frame of a sprite sheet
chest.material = chest.material:with_outline("yellow", 4)                                -- seen where the chest is
enemy.material = enemy.material:with_outline("red", 3, true)                             -- also through walls
```

A label is an object: move, parent, hide and destroy it like any other. `billboard = "none"` in its options makes a sign that stays where it
is. The width of an outline is in pixels of a 1080 pixels high screen, so it looks the same at every resolution.

## Render settings and shaders

Plain lit rendering by default; post effects (below) are off and the rest is your own WGSL. Full shader reference:
[SPARK_SHADERS.md](../SPARK_SHADERS.md).

```lua
graphics.height = 240                -- render the 3D scene 240 px tall (width keeps the aspect), nil = native
graphics.upscale = "nearest"         -- how the small image is stretched to the window: "linear" (default) | "nearest" | "fsr"
graphics.filter = "nearest"          -- texture sampling: "linear" (default) | "nearest"

local toon = Shader.load("shaders/toon.wgsl")    -- surface shader: has `fn fragment(...)` and/or `fn vertex(...)`
toon.bands = 4                                   -- fields of `struct Params` in the shader
graphics.shader = toon                             -- every material without its own shader
spawn(Mesh.cube(), Material.color("red"):with_shader(toon):with_data(1, 0, 0, 0))

local lava = Shader.load("shaders/lava.graph.toml") -- a material graph: nodes and wires instead of code
local vhs = Shader.load("shaders/vhs.wgsl")      -- post shader: has `fn post(p: PostInput) -> vec4<f32>`
vhs:set({ grain = 0.4, tint = "#ffd0a0" })
graphics.post = { vhs }                            -- chain of full-screen passes, in order
```

- `graphics.height` (nil or pixels), `graphics.scale` (0.05..2, multiplies the internal resolution), `graphics.upscale`, `graphics.filter`
- `graphics.upscale = "fsr"` stretches a smaller image (`graphics.scale` below 1) along its edges and sharpens it: AMD FSR 1.
  It needs one frame only, so it leaves no trails, but it invents no detail either: thin things still shimmer. With
  `graphics.taa` on prefer `graphics.render_scale`. It works in the finished picture: turn `graphics.tonemap` on.
- `graphics.sharpness` (0..1, default 0.5): how much `"fsr"` and `graphics.render_scale` sharpen. 0 turns it off.
- `graphics.texture_budget` (megabytes, default 1024): video memory for textures. What does not fit is kept at a lower
  resolution, far textures first; details arrive as the camera comes closer. 0 uploads everything in full. Only video memory
  is saved: the images themselves stay in main memory.
- `graphics.render_scale` (0.5..1, default 1): temporal upscaling. With `graphics.taa` on, the 3D scene renders at this
  fraction of the window and TAA puts the full image together from the samples of many frames, then sharpens it. Textures
  are read as sharp as at full size. 0.67 renders about 45% of the pixels and is hard to tell from native; 0.5 renders a
  quarter of them: a still picture keeps its detail, a moving one is softer. It is the same knob as `graphics.scale` in
  that range; below 0.5 (`graphics.scale` pixel-art path) TAA does not run the reconstruction. It is the engine's own code
  and works on any card: the closed libraries of the card makers (DLSS, XeSS) are not part of Spark. The reconstruction is
  not free: measured at 1280x720 (GTX 1660 SUPER) a shading-bound frame costs 3.62 ms of GPU time at 1.0 and 2.25 ms at
  0.67, while a scene where the post chain dominates pays about 0.2 ms more than native.
- `graphics.msaa` = 1 / 2 / 4 (default) / 8 or true/false - anti-aliasing of the 3D scene (falls back to what the GPU supports)
- `graphics.meshlet_lod = true` (default false): on GPUs with indirect culling, the color pass can mix detail
  levels within one draw. Terrain uses 8×8-cell tiles with stitched edges. Outside the browser, run
  `spark import . --lod` to bake whole-mesh levels for static glTF/GLB models. For levels of at least 256
  triangles, Spark can then prepare smaller patches in the background. The GPU culls individual patches and
  chooses detail by projected error. Both versions use the same boundary vertices. The first interactive
  frames keep the ordinary mesh while it loads; a screenshot can wait for preparation.
  Single, opaque draws with the default shader qualify. Instanced batches, deformed meshes, translucent or
  masked surfaces, partial terrain grids, probe captures, shadows and unsupported devices keep the ordinary
  path. The output index stream is capped at 32 MiB and the source index table at 16 MiB; excess draws fall back.
  In `spark bench --json`, see `meshlet_lod.imports` for active imported draws and `preparing` for those still
  waiting. Compare stationary frames: `gpu_coarse` is part of `gpu_visible`; both and `gpu_triangles` are
  asynchronous and can lag the CPU reference by a frame. Fewer triangles need not mean a faster frame.
- Virtual geometry draws meshes of millions of triangles, thousands of times: a mesh is cut into clusters of at most 128
  triangles in many levels of detail, and the GPU picks a level for every part of every copy by its size on the screen.
  The number of triangles follows the pixels, not the scene, and there are no visible steps or cracks between levels.
  Get it for a model with `spark import . --virtual` or `virtual = true` in `spark.import.toml`, and for a mesh made in
  code with `mesh:virtualize()`; nothing else in the scene changes:

  ```lua
  local rock = Mesh.custom(vertices, triangles)     -- say, half a million triangles
  local job = rock:virtualize()                     -- a Loading; the mesh changes over when it is ready
  for i = 1, 5000 do
      spawn { mesh = rock, position = vec3(i % 70 * 4, 0, i // 70 * 4) }
  end
  ```

  - `graphics.virtual_error` (default 1) is how many pixels a surface may be off. 2 or 3 is hard to see in motion and
    saves many triangles. `graphics.virtual_geometry = false` draws the coarse stand-ins instead, `mesh.virtual_geometry`
    does it for one mesh.
  - `graphics.virtual_memory` (default 512 MB) is for the clusters on the GPU. They come in pages of about 128 KB, the most
    needed first; imported models read them from the import cache or the pack. The coarsest level is always there, so a
    scene that needs more than the budget is drawn coarser, never with holes.
  - Built-in materials, custom shaders, normal maps, `alpha_cutoff`, all shadows, outlines, TAA, split screen and moving
    or scaled objects work as with any mesh, and traced shadows, reflections and light fall on every detail. The coarse
    stand-in is used for physics shapes, ray casts, blended materials, baked light, reflection probes, skinned and cloth
    meshes, and on devices that cannot do it (GPUs with fewer than ten storage buffers per shader stage).
    `virtualize({ fallback = n })` sets its triangles (default 32768). Traced rays (`graphics.rt_*`) hit a version of their own,
    as fine as the nearest copy needs and at most 600,000 triangles; until it is read they hit the stand-in.
    The browser draws the clusters of imported models too, but cannot build any: `mesh:virtualize()` is ready at once there
    and the mesh stays as it is.
  - `graphics.debug_view = "clusters"` or `"cluster_levels"` shows the choice, `graphics.virtual_stats` and the debug
    overlay count it, `spark bench --json` has it under `virtual_geometry`.
  - It pays off for dense meshes. Below 1024 triangles `virtualize` refuses, and a scene of simple meshes is faster without.
- `graphics.shadows` (default true), `graphics.shadow_distance` (meters around the camera, default 40),
  `graphics.shadow_size` (shadow map pixels, default 2048), `graphics.shadow_cascades` (1..4 maps that share the distance, near
  ones sharper; default 1, use 3 or 4 with a distance of 100 m and more) - sun shadows; `obj.cast_shadow = false` per object
- `graphics.light_shadows` (0..256, default 32: how many `shadows = true` lights get a shadow map, the nearest first; 0 = off),
  `graphics.light_shadow_size` (pixels per cube face, 64..2048, default 512), `graphics.light_shadow_updates` (how many cubes of
  lights that did not move are re-drawn per frame, round robin; 0 = all, default). A new or moved light is always re-drawn
  at once; with a small number, objects moving through a still light's shadow lag by a few frames.
  `graphics.light_shadow_soft` (default true): 12 filtered taps on a rotated disk per shadowed light; false = 4 (cheaper, slightly harder edges)
- `graphics.volumetric_light` (0..16, default 0 = off): sun light the fog scatters towards the camera, dark inside the
  sun's shadows, so light shafts appear between trees and through windows. Needs `fog(...)` and sun shadows; 0.3 is a light
  haze, 1 strong god rays. Shafts only appear where geometry shadows the sun inside the fog (columns, trees, windows);
  an open scene gets an even glow, and above about 0.5 it washes out. Turn on `graphics.taa` to smooth the march.
  The 64 nearest point and spot lights also scatter in the fog, against both geometry and the sky. Each lights
  only the part of the view ray inside its range. A lamp with an assigned shadow cube casts shadows in the fog;
  other lamps still scatter light but cannot darken the air behind an obstacle.
- `graphics.ssr` (0..1, default 0 = off): screen-space reflections on glossy surfaces (roughness below 0.4). Reflects what was
  on screen the previous frame and falls back to the sky where the ray leaves the screen. `graphics.ssr_distance` (meters,
  default 30) is how far a ray marches. Pair with `graphics.taa` to smooth the march.
- `graphics.ssgi` (0..1, default 0 = off): screen-space global illumination. A few bounce rays per pixel find nearby
  surfaces in the previous frame and their light replaces that share of the sky's diffuse light: a red wall tints the
  floor next to it, creases the sky cannot reach get darker. `graphics.ssgi_distance` (meters, default 3) is how far a
  bounce ray looks. Gathered at half resolution and blurred along depth edges, one frame behind the image (like
  `graphics.ssr`). Only what is on screen bounces; pair it with `graphics.taa` for a steady image.
- Ray tracing: `graphics.ray_tracing` (read-only) tells whether the graphics card and its driver offer ray queries (NVIDIA RTX,
  AMD RX 6000, Intel Arc and newer, through Vulkan; on DirectX 12 also `dxcompiler.dll` has to be found; not in the browser).
  The settings below may be set anywhere: a device without ray queries ignores them with one line in the log and
  keeps `ssr`, `ssgi`, `ssao` and the shadow maps, so set those too as the fallback.
  - `graphics.rt_reflections` (0..1, default 0 = off): reflections of the scene itself, also of what is behind the camera or
    off screen, blurred by roughness (up to 0.75). What a ray hits is lit by the sun, the lamps and the sky with its color,
    texture, emissive and metallic-roughness maps. Where it hits nothing the reflection probes and the sky are seen, as without rays.
  - `graphics.rt_shadows` (default false): shadows of the sun (needs `graphics.shadows`) and of the 7 nearest lamps with
    `shadows = true`, sharp at the contact and soft far from it. `graphics.rt_sun_size` (degrees, 0..45, default 1; the real
    sun is 0.5) and `graphics.rt_light_size` (meters, 0..5, default 0.05) are the sizes of the lights; a `rect` light
    has its own. More lamps, lamps limited to some render layers and what is farther than `rt_distance` keep their shadow maps.
  - `graphics.rt_ao` (0..1, default 0 = off) and `graphics.rt_ao_distance` (meters, default 1.5): creases and contacts get
    darker. `graphics.rt_gi` (0..1, default 0 = off): light that bounced once off the scene, so a red wall tints the
    floor and a room without windows is dark. Both share their rays and stand in for `ssao`, `ssgi` and `gi_probes`; with probes on, rays read them
    for the further bounces. Baked surfaces keep their lightmap.
  - `graphics.rt_distance` (meters around the camera, default 100) is how far rays find anything.
    `graphics.rt_half_resolution` (default true) shoots one ray for four pixels; false is sharper and about four times the work.
  - The result is averaged over up to 48 pictures: a cut or a fast change starts grainy. Pair it with `graphics.taa`.
    `spark screenshot` draws until the average has settled.
  - Cost: `SPARK_PASS_TIMINGS=1 spark report <game> --json` lists the `ray_*` passes. Smoothing alone was measured on a GTX 1660 SUPER in
    1920x1080 at half resolution: 0.2 ms, plus 1.1 for reflections, 1.3 for `rt_gi` or `rt_ao`, 0.8 for shadows (1.7 with more
    than 3 lamps); about four times that at full resolution. The rays themselves depend on the card and the scene.
  - Rays see solid objects at the level of detail the camera would, copies of instance sets, skinned models in their
    current pose, and cutouts through their texture. They do not see transparent objects, crowds (`skin`) and what
    a shader or the wind does to vertices or colors. Crowds still cast their shadow-map shadows. Terrain has the average color of its layers.
    Hair and fur are seen as ribbons, fewer and wider than the strands on the screen: up to 240,000 triangles for a coat, 480,000
    brought up to date per frame.
  - Limits: 32,768 objects and copies (the nearest), 768 MB of vertices and indices, 512 different textures (more are seen as plain colors),
    64 lamps lighting what a ray hits. New meshes are taken in at 1.5 million triangles per frame, moving skinned models at 300,000:
    past that, the ones that waited longest come first and the others keep their pose for some frames.
  - Mirrors (`mat:with_mirror()`), other cameras, reflection probes, see-through surfaces and fog are drawn without rays.
- `graphics.gi_probes` (`nil` / `false` = off, `true` = defaults, or a table): diffuse irradiance probes, the bounce light
  of the whole scene rather than only the screen. The engine voxelizes nearby opaque geometry and traces up to 64 probes
  per frame. Once the grid reflects the current scene and sunlight, tracing and uploads stop until something changes.
  PBR surfaces sample the result: a red wall keeps tinting the floor after the camera turns away from it. The
  table: `min` / `max` (volume corners in meters), `spacing` (meters between probes, 0.25..16, default 2), `strength`
  (0..1, how much of the bounce is added to the sky's indirect light, default 1) and `auto` (default false: use
  `min` / `max`; true ignores them and follows the camera in steps of `spacing`). The automatic grid spans up to
  32 m, with at most 32 probes per axis. When it moves, overlapping probes retain their values while the newly
  exposed region fills in first. A value outside those ranges is an error, as is a `min` that is not below
  `max` on every axis. Each probe also stores
  the mean distance its rays travelled, so a surface behind a thin wall is weighted down instead of lit through it.
- `graphics.gi_volumes` is an array of up to four local GI boxes. Each needs fixed `min` and `max` corners;
  `spacing` and `strength` use the same defaults and ranges as `gi_probes`. No `auto`. A nonempty array overrides
  the single grid without changing it. Assign `nil` or `{}` to restore it. Read back a copy; assign the whole list
  to edit it. A bad box or an over-budget list leaves the old layout intact.
  The boxes share 32,768 probes and a round-robin budget of 64 updates per frame. Count
  `floor((max - min) / spacing) + 1` per axis (at most 32), multiply the three counts for each box, then sum.
  Outside all boxes the diffuse probe contribution is zero. In overlaps, samples nearer the interior of a box
  carry more weight; coincident boxes do not double the light. Geometry changes wake only the boxes whose
  padded voxel bounds they touch. These are live probes, not a saved lightmap.
  In the offline check kit’s `tests/fixtures/games/graphics/gi-probes`, press **M** for two separate rooms and **P** to see only the gathered
  light: red and green with a dark strip between them. Press **C** for probe coverage, which shows
  the uncovered strip in red, or **M** again to return to the single grid.
- `graphics.gi_bake` (game-relative `.sparkgi` path or `nil`) supplies **initial** lighting for fixed grids.
  Set your boxes and `graphics.gi_bake = "assets/rooms.sparkgi"` in `start()`, then run
  `spark bake-gi . --out assets/rooms.sparkgi`. This validates the game and traces every probe on the CPU,
  without a graphics adapter. A missing file leaves the property `nil`, so a new game can be baked before
  it has any cache. To bake a level that is not ready at startup, add `--frames N` (fixed 60 Hz, seed 0).
  For each admitted box the engine checks the positions of its probes, local opaque bounds and materials,
  and the sun. Matching boxes light up at once; a stale or absent box uses normal live updates. Loading
  this cache does not freeze lighting: moving an emitter or changing sunlight still triggers live updates.
  Camera-following grids are not baked. An invalid version, checksum, record or unsafe path is an error,
  not a silently accepted cache. Remove damaged caches before regenerating them. Assign a new path or
  reload the game to read a changed file. This is a bounded warm start, not background disk streaming.
  `graphics.debug_view = "probes"` shows the gathered bounce. Works with `graphics.ssgi`, which adds screen-space detail
  on top.
- `graphics.lightmap` (game-relative `.sparklight` path or `nil`) is light worked out ahead of time by tracing rays, for
  everything that stands still. It holds what costs too much live: light bounced several times between walls, the glow of
  emissive materials, lamps with soft edges, and how much of the sky each place sees.
  Write `graphics.lightmap = "assets/level.sparklight"` in `start()`, then run
  `spark bake-light . --out assets/level.sparklight` and again after changing the level. It needs no GPU.
  `--texels 5` (texels per metre of surface), `--rays 256` (rays per texel, less grain) and `--bounces 4` set the
  quality; `--frames N` first runs the game for N frames, for a level that is built after `start()`.
  - **What gets it:** visible opaque objects without a moving body, cloth, soft body, vehicle or animator, with all
    their `lod` meshes. Tag an object `moving` if a script moves it: it is then left out and throws no baked shadow.
    Terrain, water, instanced copies, glass and unlit materials keep their ordinary light; terrain still throws light back.
  - **Nothing goes stale loudly:** a surface is found by its triangles and its place in the world. An object that has
    moved, or was added after the bake, has ordinary live light until the next bake.
  - **What stays live:** the sun with its shadows, and the color of the sky. Only the light that *bounces* off things
    the sun shines on is baked, for the sun of the baked scene; bake one file per time of day if it matters.
  - **Lamps:** all lamps give baked bounces. A lamp with `baked = true` puts its direct light and shadows into the file
    too, so surfaces skip it while drawing; things that move are still lit by it, but throw no shadow from it onto baked
    surfaces, and there are no highlights from it there. Leave `baked` off for lamps that flicker or switch.
  - Baked surfaces use this instead of `graphics.gi_probes` and `graphics.ssgi`; moving things keep those.
- `graphics.gi_stream` loads fixed rooms in the background on desktop. For example, with two boxes in
  `graphics.gi_volumes`, run `spark bake-gi . --room 1 --out assets/hall.sparkgi` and
  `spark bake-gi . --room 2 --out assets/study.sparkgi`. In `start()` set
  `graphics.gi_stream = { "assets/hall.sparkgi", "assets/study.sparkgi" }`. Room numbers start at 1 in the
  authored list, even for a muted box. A single fixed `gi_probes` grid is room 1. Existing multi-room v1
  caches also work: specify their path in each applicable slot. Slots with the same path share
  one background read and validation while the list is active. Each room still checks its own
  scene key, so a stale room does not invalidate its neighbours. Reassigning the list discards
  the shared snapshot, including any read error. A configured slot takes precedence over
  `gi_bake`; other slots keep their usual behaviour. Use `nil` or `{}` to clear the list.
  Up to four paths are accepted. Invalid names and holes raise an error without changing the old list.
  The setter never opens a file. One reader per renderer checks the file and unpacks matching probes
  while the regular live budget continues. Nearer rooms are requested first by distance to their
  boxes, breaking ties in list order. Camera cuts reprioritize work without evicting valid residents.
  Each simulation frame allows two request attempts and applies up to 4,096 decoded cells across all
  rooms, even with multiple views. A validated room stops tracing while its slices land; other rooms
  still share the normal live budget. Replacing a room uploads only changed atlas pages;
  rooms that keep their offsets and samples need no repack. Disabled or automatic grids do not
  request data. Removing a box, replacing its grid or changing its local scene or sunlight
  prevents obsolete data from landing.
  Changing a room does not continuously reread its file. After a bake or a failed read, reassign the
  list (even the same paths) to retry.
- `graphics.gi_stream_status` is a read-only snapshot in the same order, or `nil` if streaming is off.
  `idle` means no active fixed grid has been rendered for that slot; `queued` waits for a request
  budget or queue space, `loading` awaits or applies a result, and `ready` means the entire room is in use. `missing`, `invalid`
  (unreadable or damaged), `stale` (scene mismatch or later edit) and `unavailable` (no worker)
  use live lighting. Reads return copies. Do not drive gameplay from these labels: file timing is
  asynchronous and GPU-free commands such as `spark check` do not start a renderer.
- `graphics.contact_shadows` (0..1, default 0 = off): adds detail where shadow maps miss small objects.
  PBR surfaces trace the sun and up to two local lights per pixel. Diffuse surfaces trace up to two local lights. 1 is a full
  shadow where the ray hits, 0.5 a half-dark one. Most visible with a long `shadow_distance` or small objects; where the
  shadow map is already sharp it adds little. Traced on screen through the previous frame's depth;
  `graphics.contact_shadow_length` (meters, default 0.4) is how far a ray looks; raise it for objects larger than that.
- `graphics.fog_falloff` (default 0) and `graphics.fog_height` (meters, default 0): height fog. Above `fog_height` the
  `fog(...)` thins out by this much per meter (0.1 leaves a third 10 m up), integrated along the view ray: valleys stay
  misty while hilltops and the sky over them stay clear. Volumetric light follows the fog it is in.
- `graphics.hdr` (`nil` = off): `true` sends highlights brighter than white to a monitor whose HDR mode is on: the sun, fire,
  sparks. Menus, 2D and middle tones look as before. `{ white = 200, peak = 1000 }` sets the brightness of white and of the
  brightest point in nits; without them Spark uses what the system says. `screen.headroom` is how many times brighter
  than white the picture can be: 1 means there is no HDR right now, so an options menu can gray out its switch. Works
  with every `graphics.tonemap`; screenshots and recordings stay ordinary pictures. Own post effects that cut at 1 should
  cut at `headroom()`. Set the environment variable `SPARK_FORCE_HDR` to run this path without an HDR monitor.
- `graphics.clouds` (`nil` = off): clouds with volume. `true`, or a table: `coverage` 0..1, `density`, `bottom` and `top`
  (meters), `scale`, `detail`, `wind` (m/s), `distance`, `shadows`, `brightness`, `steps`. The scene sun and the sky light
  them, they throw shadows on the ground and into volumetric light, and a camera can fly through them and above them.
  Weather is a script: `local c = graphics.clouds; c.coverage += dt * 0.01; graphics.clouds = c`. At 1920x1080 they cost
  about 2.5 ms on a GTX 1660 SUPER; `graphics.quality` changes the number of steps. Mirrors and extra cameras see them;
  reflection probes, the sky light and orthographic cameras do not. `sky { clouds = 0.5 }` is the cheap painted kind.
- `graphics.transparent_layers` (0..16, default 0 = off): see-through surfaces in the right order for every pixel. Without
  it whole objects are sorted by distance, which cannot order glass that crosses glass, a bottle inside a bottle, smoke
  around a window or the far side of the same mesh. The number is how many surfaces cover a pixel on average, and so
  how much memory they get (16 bytes each: 4 layers at 1920x1080 take 135 MB); 4 suits most scenes. What does not fit is
  blended the usual way. Glass with `transmission` still shows only the solid scene behind it.
- `graphics.mirrors` (0..4, default 2) and `graphics.mirror_resolution` (0.1..1, default 0.5): how many flat mirrors
  (`mat:with_mirror()`) are drawn per frame and how large their picture is compared to the 3D image. Every mirror draws
  the scene again, with its shadows. Mirrors that lie in one plane share a picture, the largest on the screen come
  first, and the rest reflect probes and the sky. Every camera has its own, up to this many; an extra camera with
  `mirrors = false` has none. In a shader of your own
  `mirror_color(world_pos, normal, roughness)` returns the picture (rgb) and how much of it there is (a).
- `graphics.debug_view` (default `"off"`): the default surface shader shows one input of the lighting instead of the lit
  image, to find why a surface looks wrong: `"albedo"` (color x texture), `"normals"` (world normal after the normal map,
  as color), `"roughness"`, `"metallic"` (gray, after the ORM map), `"lighting"` (all light on a white material: shadows,
  lights, sky), `"reflections"` (where SSR hits), `"probes"` (the diffuse light the irradiance probes gathered) or
  `"light_complexity"` (local light overlap). Built-in post effects and dithering are off: roughness 0.2 reads 51/255
  on an opaque surface. Custom shaders can change these lighting views. The two geometry views below instead use
  their own fragment shaders and bypass custom post passes. Both keep the current vertex deformation and LOD.
  To inspect a game without editing it, use `spark screenshot . --debug-view light_complexity --out lights.png`.
  - `"probe_coverage"`: effective diffuse GI weight, including visibility, box blending and strength.
    Red means no contribution (outside, disabled, not yet gathered or occluded); green means full
    coverage. A black surface in `"probes"` can still be green here if the probes found no light.
    Example: `spark screenshot . --debug-view probe_coverage --out coverage.png`.
  - `"wireframe"`: cyan triangle edges on black, including hidden edges and the diagonals inside a quad.
    This is an X-ray view of mesh topology, not a silhouette. It does not need a polygon-line GPU feature.
    Example: `spark screenshot . --debug-view wireframe --out edges.png`.
  - `"clusters"`: every cluster of virtual geometry in a color of its own; `"cluster_levels"`: red is full detail, then
    yellow, green and blue for coarser levels. Other meshes are gray.
  - `"overdraw"`: mesh coverage before depth rejection, including opaque surfaces behind other objects.
    Each surviving fragment contributes the same amount, even on blended objects. Normal material back-face
    culling and alpha cutoffs apply; custom fragment discards do not. Black means no mesh. Linear red, green
    and blue saturate at 4, 16 and 64 layers respectively, so orange turns yellow and then white as overlap
    grows. This shows potential overdraw, not measured GPU time. The sky is excluded and 2D layers still draw
    over both geometry views. Example: `spark screenshot . --debug-view overdraw --out layers.png`.
  - `graphics.debug_view = "light_complexity"` counts point and spot lights reaching each surface pixel after the
    renderer's light and cluster limits. **Black** = 0, **blue** = 1, **cyan** = 2–3, **green** = 4–7, **yellow** = 8–15,
    **red** = 16 or more. Check yellow and red areas for overlapping lights whose range or cone you could narrow.
  - A light must emit color and the point must be inside its range and, for a spot, inside its outer cone. The map
    ignores the sun, ambient light, surface orientation, materials and shadow visibility. It measures overlap,
    not brightness or GPU time. The view adds no shadow samples, but the renderer still prepares normal shadow maps.
- `graphics.lut` = `"look.cube"`, an image strip or `{ texture = ..., strength = 0.7 }`: color grading by a table made in a
  photo or video editor. `graphics.lens_flare` = true or a table: ghosts and a halo around bright lights
- `graphics.dynamic_resolution = { fps = 60, min = 0.6, max = 1 }`: lowers the size of the 3D image while the GPU is too slow
  for that frame rate and raises it again after
- `post_zones.add({ position = ..., size = ..., blend = 2, vignette = {...}, lut = "cave.cube" })`: effects of a place. The
  effects named there fade in as the camera comes closer than `blend` meters and replace those of `graphics` inside
- `fog_zones.add({ position = ..., size = ..., shape = "sphere", color = ..., density = 0.4 })`: a cloud of fog of its own
- `graphics.scene_width`, `graphics.scene_height` -> current size of the 3D image in pixels (read-only)
- `graphics.shader` = surface Shader or nil (default lit shader)
- `graphics.post` = Shader, list of Shaders / `{ shader = s, size = "screen" | "scene" }`, or nil. `size = "scene"` runs the pass at
  the internal resolution (cheap, pixel-exact retro effects), `"screen"` (default) at window resolution. Reading
  `graphics.post` gives the same form back (a scene-size pass as a table), so `graphics.post = graphics.post` keeps it.
- `Shader.load(path)` -> Shader (path relative to the game folder; hot-reloads on save, compile errors shown on screen),
  `Shader.new(code, name?)` -> Shader from a string. Compile errors are Luau errors with the WGSL line.
- A file `*.graph.toml` is a surface shader made of nodes and wires. The editor opens it as a graph (Create, New material graph);
  the format and all nodes are in [SPARK_SHADERS.md](../SPARK_SHADERS.md#material-graphs)
- `#include "common.wgsl"` on a line of its own takes another file into a shader: beside the shader first, then from the game folder.
  Each file is taken once; saving it reloads every shader that uses it
- `shader.<param>` read/write: number / bool (f32, i32, u32), vector (vec2 / vec3), vector / Color / `{x, y, z, w}` (vec4).
  A field starts at 0, or at the value in a comment behind it: `speed: f32, // = 0.5`.
  Colors are converted to linear. `shader:set({ a = 1, b = vec3(...) })` sets many. Unknown names error with the list of params.
- `shader.texture1`, `shader.texture2` = Texture / image path / nil (bound as `texture1` / `texture2` in WGSL)
- `shader.name`, `shader.kind` (`"surface"` | `"post"`), `shader.params` -> list of param names
- `shader.vertex` (bool, default true): use the shader's own `fn vertex`. A custom vertex stage makes the engine write a
  corrected depth per pixel (snapped / wobbling geometry keeps its true order), which turns off early depth testing for
  everything drawn with it; `false` = the engine's vertex stage and plain depth (faster, e.g. a "PS1 wobble" option)
- Per material / object: `mat:with_shader(s)`, `mat:with_data(a, b, c, d)`; `obj.shader`, `obj.data` (read/write);
  spawn props `shader = s`, `data = {a, b, c, d}`. Reading `obj.data` returns a copy with named fields `.x .y .z .w`, not
  an array. To edit it, use `local d = obj.data; d.x = 1; obj.data = d`. In WGSL these values are `object.data` (e.g. a hit flash).

### Compute shaders

A shader with `@compute` and `fn compute` draws nothing. It works through a large number of things at once on the graphics
card: a flock, grass that bends, a heat map, a picture. It keeps its state in `GpuBuffer`s (arrays of `vec4<f32>`) or
writes a texture.

```wgsl
struct Params { pull: f32 }

@compute @workgroup_size(64)
fn compute(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= run.size.x) { return; }      // groups are whole: the last one may reach past the end
    var bird = buffer1[id.x];                // xyz = place, w = phase
    bird.y += sin(run.time + bird.w) * params.pull * run.delta;
    buffer1[id.x] = bird;
}
```

```lua
local birds = GpuBuffer.new(20000)
local move = Shader.load("shaders/birds.wgsl")
move.buffer1, move.pull = birds, 2
local look = Shader.load("shaders/bird_look.wgsl") -- a surface shader: `buffer1[...]` in its fn vertex
look.buffer1 = birds

function update(dt)
    move:run(birds.count) -- ids 0 .. count-1; run(width, height) for a picture
end
```

- A compute shader sees `params`, `texture1`, `texture2` (use `textureSampleLevel` or `textureLoad`), `buffer1` to
  `buffer4`, `output` and `run` (`size`, `time`, `delta`, `frame`). A surface or post shader reads `buffer1` and `buffer2`.
- `shader.output = Texture.compute(512, 512)` is written with `textureStore(output, id.xy, color)` and used like any other
  texture. One run cannot read and write the same texture: keep two and swap them.
- Runs, writes and reads happen in the order the script asks for them, before the next picture is drawn; every run keeps
  the parameters it was given. `buffer:write(numbers, first)` puts values in.
- `local answer = buffer:read(1, 10)` brings numbers back some frames later: wait for `answer.ready`, then
  `buffer.readf32(answer.data, 0)`. Do not decide anything in a network game with it: every graphics card rounds a little
  differently, and a server has none. Without a graphics card (`spark check`, `spark test`, `spark serve`) nothing runs
  and an answer never comes.

### Built-in post effects

Each effect is `nil` / `false` (off, default), `true` (default settings) or a table: missing keys keep their defaults,
unknown keys and wrong types are errors. Reading an effect gives its current settings table (or `nil`).
They run before your `graphics.post` passes, in this fixed order:
TAA -> SSAO -> motion blur -> depth of field -> bloom -> auto exposure -> color grading -> tonemap -> FXAA -> chromatic aberration -> film grain -> vignette.

```lua
graphics.tonemap = "aces"                          -- "off" (default) | "aces" | "reinhard" | "hejl"
graphics.bloom = { strength = 0.6 }                -- glow around bright pixels
graphics.auto_exposure = true                      -- eye adaptation, defaults
graphics.render_scale = 0.67                       -- temporal upscale with graphics.taa = true
graphics.vignette = true                           -- defaults
graphics.color_grading = { saturation = 1.2, gain = vec3(1, 0.95, 0.9) }
graphics.fxaa = true
graphics.bloom = nil                               -- off again
```

| effect | settings (defaults) |
|---|---|
| `tonemap` | `"off"` / `"aces"` / `"reinhard"` / `"hejl"` - maps bright (HDR) colors into the screen range |
| `bloom` | `threshold` 0.8 (brightness where glow starts), `knee` 0.2, `strength` 0.4, `radius` 8 (pixels) |
| `auto_exposure` | `min_ev` -4 / `max_ev` 4 (stops the meter may reach), `speed_up` 2 / `speed_down` 0.5 (EV per second when the frame gets brighter / darker), `compensation` 0 (stops added to the metered exposure); off by default, one frame of lag (a still settles it before saving, see `spark screenshot`) |
| `ssao` | `radius` 0.5 (meters), `samples` 16 (1-64), `strength` 1, `bias` 0.05 (meters) |
| `motion_blur` | `strength` 1 (fraction of the frame the shutter is open), `samples` 8 (1-32); camera motion only |
| `dof` | `focus` 10 (meters), `aperture` 2, `focal_range` 3 (meters in focus around `focus`), `samples` 16 |
| `color_grading` | `exposure` 1, `contrast` 1, `saturation` 1, `temperature` 0 (-1 warm .. 1 cool), `tint` 0 (-1 green .. 1 magenta), `lift` vec3(0) / `gamma` vec3(1) / `gain` vec3(1) (per channel, vec3 or `{r, g, b}`) |
| `taa` | `true` / `false` - temporal antialiasing tracks the camera, moving opaque objects and skinned or CPU-deformed meshes. Newly uncovered pixels reject stale history. Transparent layers have no independent motion vectors. Works with or without `msaa` |
| `fxaa` | `true` / `false` - smooths edges MSAA misses (shader / alpha edges) |
| `dither` | `true` (default) / `false` - one 8-bit step of noise on the final image so gradients do not band; turn off for exact pixel-art colours |
| `chromatic_aberration` | `amount` 2 (pixels at the screen edge), `radial` true (false = horizontal split) |
| `film_grain` | `strength` 0.05, `size` 2 (pixels) |
| `vignette` | `strength` 0.5, `inner` 0.3, `outer` 0.85 (0 = center, 1 = screen edge), `color` black |

The 3D scene is rendered in HDR (16-bit float) where the GPU supports it, so lights brighter than 1 survive until
`tonemap` / `bloom`. With `tonemap = "off"` such values are clipped, as before.

## Physics

rapier 3D, stepped in `fixed_update` (1/60). Y up, meters, default gravity `(0, -9.81, 0)`.

```lua
local ground = spawn(Mesh.plane(40), "gray", { body = "static" })
local box = spawn(Mesh.cube(), "orange", { position = vec3(0, 4, 0), body = "dynamic" })
box:on("collision", function(other, info) if info.speed > 3 then sound.play("sounds/thud.wav") end end)
```

**Mass.** Without `mass`, a body weighs its collider volume × density 1 (1 kg/m³): a 1 m cube is 1 kg, a sphere of
radius 0.5 m about 0.5 kg and radius 0.25 m about 0.07 kg. Everything is light: a fast body mostly bounces off a bigger
one. A ball needs several times the mass of what it should move: `mass = 8` on a 0.5 m-radius ball shoves a 1 m box
(1 kg), while the default 0.5 kg barely moves it. Set `mass` explicitly whenever a collision has to transfer momentum.

- `body = "dynamic" | "static" | "kinematic" | true` (dynamic), or a table:
  `{ type, shape, size, radius, height, colliders, mass, friction, bounciness, layer, sensor, lock_rotation, gravity_scale, damping, angular_damping, ccd, solver_iterations, surface, conveyor, one_way, climbable, zone, velocity, angular_velocity }`
- `shape`: `auto` (default, fitted to the mesh), `box` (`size`), `sphere` (`radius`), `capsule` (`radius`, `height`), `cylinder`,
  `convex` (the mesh cut into at most `pieces = 16` convex parts: a dynamic bowl holds things, a table has room below it).
  `auto` on a dynamic custom mesh, model or solid is one hull around everything, without holes
- dynamic = simulated; static = never moves; kinematic = moved by your code (`obj.position`, `obj.y += ...`), pushes dynamic bodies
- Object fields: `body` (type name or nil; set to a type/table/nil), `velocity`, `angular_velocity`, `mass`, `gravity_scale`, `sensor`, `layer`
  Without a 3D body, `obj.mass`, `obj.gravity_scale` and `obj.layer` are `nil`. Even with a body, `obj.mass` reads as
  `nil` when mass is computed automatically; it reports the explicit override, not the simulated mass.
- Object methods: `obj:add_body(spec?)`, `obj:remove_body()`, `obj:impulse(v)` (instant), `obj:force(v)` (this step), `obj:torque(v)`
  Omit the spec or pass `true` for a dynamic body. Use `obj:remove_body()` to remove it, not `obj:add_body(false)`.
- Setting `obj.position` on a body teleports it.
- Character controller: `local moved, grounded = obj:move(delta, opts)` moves an object with a kinematic body by `delta`
  (world space, this frame - multiply by `dt`), sliding along walls, climbing steps up to 0.35 m and slopes up to 50 degrees,
  snapping down to the ground. `grounded` = standing on something afterwards. Gravity is up to you:
  `opts` accepts `up` (vector), `step_height`, `step_width`, `snap` (world units), `max_slope` and `slide_slope` (radians),
  and `slide` / `include_dynamic` (booleans). Set `step_height` or `snap` to 0 to disable that behavior.
  ```lua
  hero:add_body({ type = "kinematic", shape = "capsule", radius = 0.3, height = 1.8 })
  function update(dt)
      vy = if grounded then (input.pressed("space") and 5 or -1) else vy - 9.81 * dt
      _, grounded = hero:move((wish * 4 + vec3(0, vy, 0)) * dt)
  end
  ```
- Events: `obj:on("collision", fn(other, info))`, `obj:on("collision_end", fn(other, info))`, global `on("collision", fn(a, b, info))`.
  `info.speed` is the magnitude of the relative linear velocity (m/s) before the contact solver, including this
  step's impulses and kinematic motion. It is zero on `collision_end`. `info.sensor` is true for sensors, which
  detect overlap without pushing.
- `raycast(origin, dir, max=1000, opts?)` (`max`: a finite number, 0 or more) -> `nil` or `{ object, point, normal, distance, surface }` (hits physics colliders only)
- Query options (`raycast`, `physics.raycast_all`, `physics.overlap`, `physics.sweep`): `ignore = obj`,
  `layers = "enemy"` or a list (only those), `sensors = true` (sensors too; skipped otherwise), `one_way = false` (without
  the platforms that are open from below)
- `physics.raycast_all(origin, dir, max=1000, opts?)` -> every hit, nearest first
- `physics.overlap(shape, position, opts?)` -> the objects touching a shape; `physics.sweep(shape, position, dir, max=1000, opts?)`
  -> the first hit of a moving shape (or nil). `shape`: a number (sphere radius), a vector (box size) or
  `{ shape = "capsule", radius = 0.3, height = 1.8 }`; `opts.rotation` = Euler angles (radians).
- Layers: `body = { layer = "player" }` / `obj.layer` (default `"default"`, at most 32 names). Everything collides until
  `physics.layers_collide("player", "debris", false)`; without the third argument it returns whether they collide.
- Queries synchronize colliders with the scene so they see new and destroyed bodies immediately. Existing kinematic
  bodies reach their target transforms during the physics step.
- Joints: `physics.joint(a, b, { type, anchor, axis, ... })` connects two objects with bodies:
  `fixed` (default), `ball`, `hinge` / `slider` (`axis` in world space, default up; `limits = { min, max }` in radians / meters,
  the older positional `{ -1, 1 }` still parses and any other key is an error;
  `motor = { speed, force = 100 }`), `rope` (`length`), `spring` (`length`, `stiffness` 50, `damping` 2). `anchor` (world point
  or object) defaults to `b`; `rope` / `spring` connect the centers and default to the present distance. `collide = true` lets the
  two still touch. `multibody = true` solves the pair as one articulation, so a chain stays together under load; `softness` (0..1,
  0 rigid) makes the constraint springy. An option of another type is an error (`limits` on a ball, `length` on a hinge). Returns a Joint: `j:set_motor(speed, force?)` (nil = off), `j:remove()`, `j.alive`. A joint goes
  away with either object; `j.alive` is false once one is destroyed. Joints are made by code, not saved in scenes.
- Ragdolls: `physics.ragdoll(model, opts?)` turns a skinned model's bones into bodies joined by cone joints and freezes
  its clips. `model` must be a skinned model file, not a code-made mesh. `opts` also takes `limits = { spine = { swing = 0.4, twist = 0.2 } }` (radians; bones you do not name use
  defaults chosen by their name). Bodies start with the last two poses' velocity. The returned Ragdoll
  has `root`, `bodies`, `joints` and `settled`. `rag:drive(strength)` powers the joints back to rest (`0` limp, `1` full):
  the doll stiffens toward the pose but does not stand up by itself. `rag:recover(seconds)` removes the bodies and
  joints (so `rag.bodies` and `rag.joints` become empty; the bone objects stay under the model) and blends the bones
  back to the animation pose, then the clips resume. Both error once recovery starts.
- `pick(origin, dir, max=1000, { ignore = obj })` -> same result, but tests the **rendered triangles**
  of every visible mesh object - no bodies needed. Use it for interaction and mouse picking:
  `pick(camera.position, camera:forward(), 2.5)`. `ignore` skips an object and all its
  children. `hit.object` is the exact mesh hit - walk `obj.parent` up to find your interactive root.
- `physics.gravity` (vector, read/write), `physics.enabled` (pause simulation)
- Errors on unknown body types, shapes or keys, and on `impulse`/`velocity` for objects without a body.
- Kinematic bodies reject writes to `velocity` and `angular_velocity`; change the transform or use `obj:move`. A
  dynamic body moved by position on consecutive frames warns once: use velocity or forces to let contacts affect motion.
- Querying an unknown layer is an error that lists the known layers.

### Belts, platforms, surfaces

```lua
spawn(Mesh.box(8, 0.3, 2), "gray", { body = { type = "static", conveyor = vec3(2, 0, 0) } })   -- carries things along x
spawn(Mesh.box(4, 0.2, 4), "gray", { body = { type = "static", one_way = true } })              -- jump up through it
spawn(Mesh.box(9, 0.2, 9), "white", { body = { type = "static", surface = "ice" } })

physics.surface("mud", { friction = 1.4, step = "sounds/mud.ogg" })
local hit = raycast(camera.position, camera:forward(), 100)
if hit and hit.surface then sound.play(physics.surface(hit.surface).hit) end
```

- `conveyor` is the speed of the surface in the space of the object; the body itself stays. Characters ride it too.
- `one_way` lets things through from below, along the up of the object. A character falls through after `walker:drop()`.
- `surface` names what a body is made of. Surfaces are tables of `surfaces.toml` in the folder of the game, or made with
  `physics.surface(name, spec)`. `friction`, `bounciness` and `density` (kg per cubic metre, for bodies without a `mass`)
  replace those of the body; all other keys are yours. Layers of a terrain have a `surface` as well, and a hit tells the
  one of the strongest layer at its point.

```toml
# surfaces.toml
[ice]
friction = 0.02
density = 900
hit = "sounds/ice.ogg"
```

### Gravity and wind zones

A `zone` changes how bodies move inside the collider, which is usually a sensor:

```lua
local planet = { type = "static", shape = "sphere", radius = 60, sensor = true, zone = { gravity = { type = "point", strength = 9 } } }
local lift = { type = "static", shape = "box", size = vec3(3, 12, 3), sensor = true, zone = { gravity = vec3(0, 4, 0), damping = 0.5 } }
local gale = { type = "static", shape = "box", size = vec3(40, 10, 40), sensor = true, zone = { wind = vec3(12, 0, 0), grip = 0.8 } }
```

- `gravity`: a vector in the space of the object, or `{ type = "point", strength, radius }` towards its middle; beyond
  `radius` it falls with the square of the distance. Without it the gravity of the world stays. Where zones overlap, the
  one with the highest `priority` decides.
- `wind` in m/s with `grip` per second (1 = bodies reach most of its speed in a second); the winds of zones add up.
  `damping` slows bodies down, per second.
- `physics.gravity_at(point)` tells the gravity somewhere. Character controllers follow it; `obj:move` does not.

### Joints that break, and joints axis by axis

```lua
local rope = physics.joint(hook, crate, { type = "ball", break_force = 5000 })
crate:on("joint_broken", function(other, force) sound.play("sounds/snap.wav") end)

local suspension = physics.joint(car, wheel, { type = "axes", axes = {
    y = { limits = { -0.2, 0.2 }, position = 0, stiffness = 30000, damping = 2500 },
    rx = "free",
} })
suspension:set_axis("y", { limits = { -0.2, 0.2 }, position = 0.1, stiffness = 30000, damping = 2500 })
```

- `break_force` (N) and `break_torque` (N m) tear a joint that has to hold more. Both objects get `joint_broken` with the
  other one and the force; the global event gets both objects and the force. Such a joint is never a `multibody`.
- `type = "axes"` describes a joint by its six axes, in the directions of the world when it is made (`axis` turns x):
  `"free"`, `"locked"` (what is left out), limits `{ min, max }`, or a table with `limits` and a drive. A drive needs
  `stiffness` to reach a `position` and `damping` to keep a `speed`; `force` is the most it can do.

### Compound colliders

Give one body a list of primitives to leave gaps or offset the collision shape from its origin:

```lua
local arch = group({ body = { type = "static", colliders = {
    { shape = "box", size = vec3(0.5, 3, 1), position = vec3(-1, 1.5, 0) },
    { shape = "box", size = vec3(0.5, 3, 1), position = vec3(1, 1.5, 0) },
    { shape = "box", size = vec3(2.5, 0.5, 1), position = vec3(0, 3.25, 0) },
} } })
```

- `colliders` is a dense array. An empty list uses the single body `shape`. In a part, the default shape is a unit
  box; `auto` means a ball of radius 0.5, without looking at the object's mesh.
- Each part accepts the dimensions of its shape, an optional local `position` in meters, and local `rotation` in
  radians (pitch, yaw, roll). An object's full hierarchy transforms the parts, including nonuniform and mirrored
  scale. Curved shapes that cannot use a rigid primitive under that transform are approximated by convex hulls.
- All parts have one layer, friction, bounciness and sensor flag. `mass` applies to the whole body; without it the
  parts contribute mass by volume, counting any overlap in each part. Queries and collision events identify the
  body object once, not the individual parts. Reassign the body spec to change the list.
- Compound bodies work with `obj:move`, joints and [scene files](../SCENE_FORMAT.md#compound-bodies).

## Destruction

Pre-fractured objects: `obj:destructible(spec)` splits a mesh into chunks now, and a strong hit replaces it with
dynamic debris. The split is deterministic - the same seed and bounds give the same chunks - so a wall breaks the same
way on every run.

```lua
local wall = spawn(Mesh.cube(4), "#a5503c", { position = vec3(0, 2, 0), body = { mass = 80 } })
wall:destructible({ pieces = 24, strength = 300, debris_life = 8, seed = 7, inside = "#8a8078" })
wall:on("broken", function(info) sound.play("sounds/crash.wav") end)

function update(dt)
    if input.pressed("fire") then
        local hit = raycast(camera.position, camera:forward(), 100)
        if hit then hit.object:shatter(hit.point, 800) end
    end
end
```

- `obj:destructible(spec?)` pre-fractures the object with everything below it that has no body of its own: a vase, a statue
  or a whole spawned model. The chunks keep the surface, the textures and the materials, and get caps where they broke:
  `inside` is their material. The mesh has to be closed; an open one breaks like the box around it (`shape = "box"` asks for
  that). A large mesh takes a moment, so call it while loading. Other keys:
  `pieces` (whole number 2..64, default 12), `strength` (default 100), `seed` (default 1), `debris_life` seconds
  (default 10; 0 keeps the debris) and `impulse_scale` (default 1). Calling it twice on the same object is an error.
- `obj:shatter(point?, force)` (or `obj:shatter(force)`, which uses the object's position) breaks it when `force` is
  strictly above `strength` and returns `true` when it broke now, `false` when it was already broken or the force was
  too low. `point` is the world-space hit point the chunks fly away from.
- A contact breaks a destructible too: the force is the reduced mass of the two bodies times `info.speed`
  (`m1*m2/(m1+m2)`, or `m1` against static/kinematic geometry). Sensors never break anything. A heavy, slow body and a
  light, fast one can carry the same force: raise `strength` for a wall that should only give way to a cannonball.
- The original object stays in the scene after it breaks - `obj:on("broken", ...)` listeners stay alive - but it turns
  invisible and loses its mesh and body. Chunks are transient objects with dynamic convex bodies (they never overlap); their mass is split
  by chunk volume and they inherit the original body's velocity, so a moving object's pieces keep moving.
  `debris_life` removes them after that many seconds (0 keeps them for the rest of the level).
- Event: `obj:on("broken", fn(info))` with `info.point` (world space) and `info.force`, or global
  `on("broken", fn(object, info))`. A break made by `obj:shatter` is delivered at once; a contact break is delivered at
  the start of the next `fixed_update` / `update`.

## Character controller

`physics.character(obj, opts)` puts a stateful controller on an object with a kinematic capsule body and returns a
`Character` handle. It keeps the movement state that `obj:move` leaves to your script: velocity, ground state, coyote
time, jump buffer and the platform the character rides. Call `move` once per `fixed_update` with the same fixed `dt`.

```lua
local hero = group({ name = "Hero", position = vec3(0, 0.9, 4), body = {
    type = "kinematic", shape = "capsule", radius = 0.35, height = 1.8,
} })
local walker = physics.character(hero, { speed = 6, jump_speed = 6.5, max_step = 0.45 })

function fixed_update(dt)
    local wish = input.vector("left", "right", "back", "forward")
    if input.action_pressed("jump") then walker:jump() end
    if input.down("ctrl") then walker:crouch(true) else walker:crouch(false) end
    walker:move(wish, dt)
    if walker.grounded then hero:look_at(hero.position + wish) end
end
```

- `move(direction, dt)` treats `direction` as the wish (length 0..1, 1 = full `speed`), applies gravity and air
  control, jumps when a press is buffered, and returns the actual world movement and `grounded`.
- Stairs up to `max_step` are climbed; the controller snaps down up to `snap`; slopes up to `max_slope` are walkable and
  the character slides down anything steeper than `slide_slope`.
- Standing on a kinematic or dynamic body carries the character with it, including its turn. The character pushes
  dynamic bodies at or below `push_mass` with `push_force`; a heavier body blocks it.
- `jump()` remembers the press for `jump_buffer` seconds and still works for `coyote_time` after walking off a ledge.
  `gravity_scale` and `terminal_velocity` tune the fall; `air_control` (0..1) is the share of `air_acceleration` used in
  the air.
- `crouch(on)` shrinks the capsule to `crouch_height` and keeps the feet on the floor. Standing up needs headroom:
  `crouch(false)` returns `false` under a ceiling and the character stays crouched.
- Fields: `object`, `grounded`, `ground_normal`, `velocity` (m/s), `on_platform` (or nil), `crouching`, `height`.
  `set_velocity(v)` replaces the velocity for a teleport or an external impulse. The object needs one capsule body (not
  a compound one); defaults come from the collider when `radius` / `height` are omitted.

### Ladders, swimming, planets, steps

```lua
local ladder = group({ position = vec3(0, 2, -1), body = {
    type = "static", shape = "box", size = vec3(1, 4, 0.2), sensor = true, climbable = true,
} })

function fixed_update(dt)
    walker.up = -vector.normalize(physics.gravity_at(hero))   -- only for a game with planets
    walker:move(wish, dt)
    if walker:footstep(0.8) then
        local ground = walker.surface and physics.surface(walker.surface)
        sound.play(if ground then ground.step else "sounds/step.ogg")
    end
end
```

- `moving` is `"walking"`, `"climbing"` or `"swimming"`; `move` takes the same wish in all three.
- **Ladders.** Walking into a body with `climbable = true` (a sensor or not) catches it. The wish towards it climbs up,
  away from it down, aside along it; at the top the character steps over the edge. `jump()` pushes off, `let_go()` lets
  go. It keeps to a ladder that moves. `climb_speed` is the speed, 0 turns climbing off.
- **Swimming** starts when more than `swim_depth` of the capsule is under a water surface. There is no gravity; the wish
  may point up and down (use the direction of the camera), the flow of the water carries along, and without a wish the
  character floats up. `jump()` near the surface leaps out onto a shore. `in_water` is the share under water.
- **Gravity** comes from the zones at the place. `up` can be written: the capsule turns with it.
- **Steps.** `footstep(length)` is true once for every `length` metres walked on the ground, however fast. `ground` is the
  object below, `surface` the name of what it is made of there.
- `drop()` falls through a `one_way` platform.

## Water

A water volume is a box from `min` to `max` whose top surface is `level`. Make as many as a level needs (a pool, a lake,
a fountain). A volume made by code is not saved in scenes; a `water` component is.

```lua
local sea = physics.water({
    min = vec3(-40, -5, -40), max = vec3(40, 5, 40), level = 0,
    waves = { amplitude = 0.35, length = 6, speed = 1.5, direction = vec3(1, 0, 0.3) },
})
local hull = spawn(Mesh.box(2, 0.6, 4), "#8a5a3a", { position = vec3(0, 1, 0) })
hull:add_body({ type = "dynamic", mass = 900, colliders = {
    { shape = "box", size = vec3(2, 0.6, 4) },
    { shape = "box", size = vec3(0.3, 1, 3.6), position = vec3(0, -0.7, 0) },
} })
```

- `physics.water({ min, max, level, density = 1000, drag = 2, angular_drag = 0.5, flow, waves })` returns a Water
  handle. `density` is kg per cubic meter, `drag` and `angular_drag` are 1/s, and `flow` is the water's own velocity in
  m/s. `min` must be below `max` on every axis and `level` must lie between their Y (a volume with no size, or a
  surface outside the box, is an error rather than a volume nothing can touch).
- Every fixed step, a dynamic body whose collider overlaps the volume gets buoyancy from its submerged part (8-27
  samples of the body's box, or of each compound part). The force acts where the submerged volume is, so a boat with a
  low keel rolls back upright. `in_water` is the share (0..1) below the surface.
- A body floats only when it displaces its own mass: with water density 1000, a 1 m cube needs less than 1000 kg and
  500 kg puts half of it under the surface. Without `mass` a body weighs 1 kg per cubic meter and rides almost on top.
- `drag` pulls the body towards `flow`; `angular_drag` slows its spin. `obj.in_water` (0..1, read-only) is the share
  under the surface after the last step.
- `obj:on("water_enter", function(water) ... end)` and `obj:on("water_exit", function(water) ... end)` fire when the
  share crosses zero; global listeners receive `(obj, water)`.
- `w.level` and `w.flow` are writable, `w:height(x, z)` returns the surface height including waves at the current fixed
  step (move a water mesh with it), and `w:remove()` drops the volume. Waves are a deterministic sum of three sine
  waves driven by the fixed-step clock, so a replay shows the same surface.
- `look = true` draws the surface: waves and ripples, reflections, the color of the depth, foam at the shore, moving light
  on the floor and the view from below. `look = { color, clarity, foam, ripples, caustics, mirror }` changes it, also later with
  `w.look = {...}`. `clarity` is how many metres one can see through the water. `w.camera_inside` tells when the camera is
  under the surface.
- In a scene, add a `water` component. Its surface is at the object, `size` is width, depth and length, and the waves run
  along the object's X axis:

  ```toml
  [node.water]
  size = [90, 12, 90]
  clarity = 8
  wave_height = 0.2
  ```

- Overlapping volumes use the highest surface at each point. A body below a volume's `min.y` is dry.

## Terrain

### A heightmap in a scene

Use a `terrain` component for a surface owned by a scene. This is a node excerpt inside
a `.scene` file (project-relative path, not relative to the scene file):

```toml
[[node]]
id = "ridge"
name = "Ridge"
[node.terrain]
width = 64
depth = 48
height_scale = 12.75
chunk_size = 16
heightmap = "assets/terrain/ridge.png"
```

Load the scene normally with `scene.load("scenes/main.scene")`. The engine builds the
visible chunks and static ground together; do not spawn a second collider or a second
`terrain.create` at that location. A physics hit belongs to the authored node, not to an
internal mesh. Prefer a square grayscale PNG, 2–8193 samples per side, with 16 bits per sample: 8 bits show steps on
gentle slopes. Raw `.r16` files work too. The grid is centered on
the node: columns run from local X=`-width/2` to `+width/2`, rows from local Z=`-depth/2`
to `+depth/2`. Black is at the node's local Y=0, white at Y=`height_scale`; the red channel
is linear data. An empty heightmap means flat ground. Width and depth are 1–10,000 m,
height scale 0–2,000 m, and chunk size 16–512 cells.

`layer1` to `layer4` name the textures of the ground, `tiling` the metres one repeat of each covers. `splat` is a picture
whose red, green, blue and alpha say how much of each layer is where; without it steepness and height decide. Without
any layer the surface is white. In the editor, select the terrain and use the brushes at the bottom of the scene view:
they shape the relief, paint the layers and save new pictures in the `terrain` folder.
When the image changes outside the editor, reapply the property or reopen the scene.
Use `scene.snapshot()` or a scene document for authored properties, not for rewinding
simulation state. In Rust, `Snapshot` and `SnapshotRing` store a terrain node and its
current sculpted grid, so restoring a checkpoint does not reread the source PNG.
Authored terrain requires at least checkpoint v2. Animation layers and fabric materials can require a newer format.
Script-created `terrain.create` surfaces keep their current state in the receiving world.
They are not serialized or rewound.

### Creating a layered terrain in Luau

`terrain.create` builds a height grid centred on the origin, draws it as chunks with distance LOD and gives it a
matching rapier heightfield collider. The four layers share one texture atlas per terrain and are blended per pixel by
the surface shader, so terrain is lit, shadowed and picked like any other mesh.

```luau
local ground = terrain.create({
    size = vec3(256, 0, 256),
    resolution = 257,
    height = function(x, z) return math.sin(x * 0.05) * 4 + math.cos(z * 0.04) * 3 end,
    max_height = 40,
    layers = {
        { texture = Texture.checker("#5b8c3e", "#47702f", 8), tiling = 12 },
        { texture = Texture.checker("#8a7a63", "#6f6150", 6), tiling = 6 },
    },
})
local y = ground:height(10, -4)
ground:set_height(10, -4, 6, 2)   -- raise a 6 m radius bump by 2 m
```

- `size` is the full extent in metres (x, z); the terrain is centred on the origin and spans `±size/2`. `resolution`
  samples per side (2..8193, default 129). Above 513 the ground is drawn from a tree of pieces, fine near the camera
  and coarse far away, and gets a collider in tiles, so 4 x 4 km with a sample per half metre is fine.  `height` is a function `(x, z) -> metres`, a greyscale image path (red
  channel, 8 or 16 bit, maps to 0..`max_height`), a raw `.r16` path or nil for a flat grid. `hills = { height, scale,
  ridges, seed, ... }` makes rolling land or mountains without a source. Heights are clamped to `±max_height` (default 50).
- `layers` takes 1..4 layer tables, each with a `texture` (a `Texture` or an image path), an optional `normal_map` and
  `tiling` (metres per repeat, default 8, must be positive). Layer 1 is the base.
- Without `splat` the layers are chosen by slope (layer 2 on steep faces) and height (layer 3 on high ground, layer 4
  in a lake bed below sea level). The chosen layer covers the base there instead of tinting it, so a four-layer terrain
  reads as grass, rock, pale tops and a dark basin. A `splat` image (RGBA, an image path or a `Texture`) sets the four
  layer weights directly.
- Every layer is sampled triplanar on steep faces, so the texture keeps its scale instead of stretching. The four
  layer textures are packed into one atlas (with per-tile mips, so a repeat has no visible seam) shared by every chunk;
  a sculpt rebuilds meshes and the collider, never the atlas.
- The terrain is drawn as chunks of 32 cells with three LOD levels (96 m and 224 m switch distance) and skirts, each
  frustum culled on its own. The physics collider is a rapier `HeightField` built from the same heights, so bodies rest
  on the drawn surface.
- `ground:height(x, z)` and `ground:normal(x, z)` sample the surface in world metres; outside the extent they use the
  nearest edge sample. `ground:set_height(x, z, radius, delta)` raises (or lowers) the surface with a smooth falloff and
  rebuilds the touched chunk meshes and the collider in the same frame.
- `ground:smooth(x, z, radius, strength)` evens out bumps, `ground:flatten(x, z, radius, height, strength)` makes a flat
  place, `ground:paint(x, z, radius, layer, strength)` paints a layer over the others and `ground:layers_at(x, z)` tells what
  covers a spot: the sound of a step, the dust of a wheel.
- `size`, `resolution` and `max_height` are read-only. A ground built by `terrain.create` is a runtime object:
  recreate it in `start`. To author the surface in a scene, use the heightmap component above.

## Levels from pieces

A `blocks` component keeps a level that is built from pieces on a 3D grid: walls, floors, ramps, parts of a model kit. The
pieces are listed in a palette, a text file that ends in `.blocks`:

```toml
# castle.blocks
cell = [2, 2, 2]              # size of a cell in metres; one number for a cube

[stone]
shape = "box"                 # box, slab, floor, wall, ramp, corner, inner_corner, stairs, pillar
texture = "textures/stone.png"
surface = "stone"             # a name from surfaces.toml

[arch]
model = "models/castle.glb"   # or prefab = "prefabs/arch.prefab"
part = "Arch_01"              # one node of the model
collision = "mesh"            # none, box, hull, mesh; default: what suits the piece

[lava]
shape = "slab"
emissive = "#ff5a1e"
nav = false                   # agents do not walk on it
```

```lua
local level = group({ name = "castle" })
local blocks = level:blocks({ palette = "castle.blocks" })
blocks:fill(vec3(-8, 0, -8), vec3(7, 0, 7), "stone")
blocks:set(vec3(0, 1, 0), "arch", Blocks.turned(0, "y", 1))

function update()
    -- a building game: the left button builds, the right one breaks
    local origin, dir = camera:screen_to_ray(input.mouse())
    local hit = blocks:raycast(origin, dir, 50, { floor = 0 })
    if hit and input.mouse_pressed("left") then
        blocks:set(hit.place, "stone")
    elseif hit and hit.cell and input.mouse_pressed("right") then
        blocks:set(hit.cell, nil)
    end
end
```

- Cells are vectors of whole numbers in the space of the object. `cell_at` and `position` go between cells and the world.
- A piece stands in its cell in one of 24 ways, numbered 0 to 23. Do not count them: `Blocks.turned(turn, axis, quarters)`
  turns further and `Blocks.turn_of(rotation)` finds the closest one.
- The level is drawn, cut off and lit in chunks of 16 x 16 x 16 cells, and an edit builds only the chunks it touches again.
  Pieces that are covered by full boxes on all sides are not drawn. `full = true` says so of a model.
- Colliders, surfaces and `nav` come from the pieces. A hit of `raycast` or a collision names the object of the level;
  `blocks:raycast` also tells the cell, the side and where a new piece goes. A navigation grid made by `nav.world`
  bakes the places that changed again.
- `origin` (`bottom`, `center`, `corner`), `offset`, `angle` and `scale` fit a model into its cell. `color`, `texture`,
  `normal_map`, `metallic`, `roughness` and `emissive` replace what the model has.
- A saved palette changes the running game. A piece that is missing shows as a magenta box and in `blocks.problems`; its
  cells are kept.
- In the editor choose the object and press **Build** in the scene view: paint, erase, fill boxes, pick. `PageUp` and
  `PageDown` or Alt and the wheel change the floor, `T`, `V` and `N` turn the piece.
- The scene file keeps the cells as text, a line per chunk. `to_text` and `from_text` do the same for saves.

## Levels from solids

A `solid` component makes an object out of a form with flat faces: walls, floors, ramps, a whole house. It is the quickest
way to try a level before there are models, and good enough to stay for plain architecture. In the editor press **Shape** in
the scene view; a script does the same:

```lua
local wall = group({ name = "wall" })
wall:add_body({ kind = "fixed" })
wall:solid({
    shape = Solid.box(vec3(6, 3, 0.3)),
    tile = 2, -- a texture repeats every 2 m, on every face
    paints = { { name = "brick", texture = "textures/brick.png", surface = "brick" } },
})

local door = group({ parent = wall, position = vec3(-1, 0, 0) })
door:solid({ shape = Solid.box(vec3(1, 2.1, 1)), mode = "cut" })

wall:solid():edit(function(shape)
    shape:paint(shape:facing(vec3(0, 0, 1)), 1) -- the front is brick
    shape:extrude(shape:facing(vec3(0, 1, 0)), 0.5) -- and the wall is higher
end)
```

- `mode` says what a solid does to the solid it is a **child** of: `cut` makes a hole, `join` makes one body of both, `common`
  leaves what is inside of both. Move, turn or hide the child and the hole moves, turns or closes. A child that cuts or joins
  has no body and no look of its own; its paints are those of the parent. Solids inside of solids work the same way.
- The component makes the mesh of the object, so `obj.mesh` is not yours to set. A body with the shape `auto` has every face,
  a dynamic body one convex hull: a hole, an arch or the inside of a cup is closed for other bodies, and the log warns
  about it. With `shape = "convex", pieces = 16` the body is made of several parts, which keeps them open. Rays,
  navigation, shadows and baked light treat it like any other mesh.
- `obj.color`, `obj.texture` and the rest are the material of all faces without a paint. Textures lie in metres and do not
  stretch when a face is pulled.
- Equal solids share one mesh. Changing a shape builds it again, so animate `position` and `scale` and not the points.
- Only closed shapes join and cut well: `shape.closed` tells, `shape:fill()` closes holes. `problem` says why it failed.
- `solid:bake()` makes one plain shape out of a solid and everything that cuts it.
- In a scene file the shape is a list of lines, `"p x y z"` for a point and `"f 0 1 2 3 paint=1"` for a face, counted from 0.

## Instances and foliage

```lua
local stones = instances.create(Mesh.sphere(0.4), { distance = 200, solid = true })
stones:add(vec3(3, 0, 5), { scale = 1.4 })
stones:add({ vec3(1, 0, 1), { position = vec3(4, 0, 2), rotation = 0.7, color = "#998" } })

foliage.create("grass", { terrain = ground, density = 6, layers = 1 })
local trees = foliage.create("tree", { terrain = ground, density = 0.01, slope = 25, solid = true, impostor = true })
trees:remove(house.position, 12)
graphics.wind = vec3(0.4, 0, 0.1)
```

- A set is one object for the engine and thousands of copies on the screen. Copies have a place, a turn, a size and a
  color, but no scripts and no handles. Use objects for what lives and instances for what only stands there.
- The pattern is a `Mesh`, a model, an object of the scene (it becomes the pattern and disappears as an object) or a
  built-in plant: `"grass"`, `"flowers"`, `"bush"`, `"tree"`, `"pine"`. `Mesh.plant(kind, opts)` gives just the mesh.
- `foliage.create` grows copies by a rule around the camera: `density` per square metre, `slope`, `altitude`, `layers` of the
  terrain, `patches`, a painted `mask`. The same rule and `seed` always give the same plants, so nothing has to be stored
  for a forest of a million trees. Sculpting or painting the terrain changes them where it happens.
- Far copies thin out from `thin_from` on and end at `distance`. LODs of the pattern are used; `impostor` adds pictures of the
  object for the far distance. Levels are cross-faded over `graphics.lod_fade` (0 to 1).
- `solid` gives the copies near the camera a body. `remove(at, radius)` clears a place, also in foliage.
- `graphics.wind` (direction and strength; the length is at most 2) bends plants and everything with `material:with_wind(amount)`.
- In a scene, put an object with a `foliage` component under the terrain. In the editor its brush paints the `mask`:

  ```toml
  [node.foliage]
  plant = "pine"          # or the path of a model
  density = 0.02
  distance = 600
  solid = true
  mask = "terrain/pines.png"
  ```

## Crowds

```lua
local people = crowd.create("man.glb", { idle = "idle", walk = "walk", walk_speed = 1.4 })
local square = {}
for i = 1, 5000 do
    square[i] = vec3(math.random(-60, 60), 0, math.random(-60, 60))
end
local ids = people:add(square)
people:walk(ids, { vec3(80, 0, 0), vec3(80, 0, 90) })
people:play(1, "wave", { loop = false })
people:avoid(player, 1.5)
```

- A crowd is for people in the background: streets, stands, armies. A person is a number in the crowd, without a script, a
  body or bones of its own. Whom the player talks to or fights should be an ordinary object with the same model.
- The clips are stored as poses, up to 30 a second and 4096 in all, and the graphics card bends the model. Long clips
  lower the rate; name the ones you need in `clips` to keep it. The model may move up to 256 bones. Shape keys, inverse
  kinematics and uneven scaling of bones are left out.
- Levels of detail are made from the model by itself, also for a model that has none.
- `walk` leads straight from point to point and keeps people from stepping on each other. It knows nothing about walls: take the
  points from `nav:path` for a way around them. Those who arrive last stop at the edge of the group.
- `crowd:get(id)` tells the place, the clip and whether the person still walks; `crowd:near(at, radius)` finds people.

## Vehicles

A vehicle is a component on an object with a dynamic body. The most common one is a raycast-wheel car: describe the wheels, say which ones steer,
drive and brake, then set the input fields. `vehicle.attach` builds it in one call and returns the handle. A level can
also author it as a `[node.vehicle]` table (see [scene files](../SCENE_FORMAT.md#vehicles)); then `vehicle.of(car)` returns
the handle for the car the file made.

```luau
local car = spawn(Mesh.box(1.8, 0.5, 4), { position = vec3(0, 1, 0) })
car:add_body({ type = "dynamic", mass = 1200, colliders = { ... } })
local v = vehicle.attach(car, {
    wheels = {
        { position = vec3(-0.8, 0, -1.4), steer = true, drive = true }, -- front left
        { position = vec3(0.8, 0, -1.4), steer = true, drive = true },  -- front right
        { position = vec3(-0.8, 0, 1.4), brake = true },                -- rear left
        { position = vec3(0.8, 0, 1.4), brake = true },                 -- rear right
    },
})
v.throttle = 1
v.steer = -1
```

- Every fixed step casts one ray from each wheel's local `position` down the body's -Y, `suspension_rest + radius` long,
  and ignores the car's own collider. A hit applies a spring-damper force along its normal at the contact point, so the
  car rests at `suspension_rest - weight / (4 * stiffness)`.
- `drive` wheels get `throttle * engine_force` along the wheel forward; `brake` wheels (and every wheel while
  `handbrake` is on) get `brake * brake_force` against the wheel's forward speed. `steer` wheels turn by
  `steer * max_steer`. Forces are split between the wheels of each kind.
- Sideways slip is cancelled in one step but never by more than `grip * suspension load`, so a low `grip` slides like
  ice. The car's own body needs real colliders: the wheels only look for ground, they do not collide for it.
- Inputs `throttle` (-1..1), `steer` (-1..1), `brake` (0..1) and `handbrake` are clamped on write. Read `speed` (m/s
  along the body's local -Z, negative when reversing) and `wheels`: one
  `{ contact, compression, position, spin, slip_ratio, slip_angle }` per wheel, in attach order. `v:detach()` removes the
  vehicle; the handle then raises a stale-handle error.
- `vehicle.of(obj)` returns the handle of the vehicle `obj` already has (an authored component, or one from
  `vehicle.attach`) and is an error when it has none; unlike most `*.of` lookups, test it with `pcall` rather than
  `== nil`. Inputs and per-wheel state are runtime state: a scene file saves the wheels and the tuning, never the
  driving.
- Defaults: `radius` 0.35 m, `suspension_rest` 0.3 m, `stiffness` 25000 N/m, `damping` 3000 N·s/m, `engine_force` 8000 N,
  `brake_force` 12000 N, `max_steer` 30 degrees, `grip` 1. Attaching to an object without a dynamic body is an error.

Add a `drivetrain` table for a full car: an engine torque curve, gearbox with reverse and automatic or manual shifting,
a clutch, an open or limited-slip differential, one Pacejka tyre per axle, wheel inertia (wheels spin up and lock),
anti-roll bars, downforce, ABS and traction control. With the throttle closed a car in gear engine-brakes (about 30% of
the engine torque at that speed, fading out below 2 m/s), so it slows instead of coasting forever. Without the table the
simple force model above runs unchanged, so existing cars keep their handling.

```luau
local v = vehicle.attach(car, {
    wheels = { ... }, -- the four wheels above
    drivetrain = {
        torque = { { rpm = 1000, torque = 220 }, { rpm = 6000, torque = 330 } },
        gears = { 3.8, 2.4, 1.7, 1.3 },
        final_drive = 3.4,
        rear_tire = { d = 0.7 }, -- less rear grip: the tail slides
        differential = "limited_slip",
        abs = true,
        traction_control = true,
        anti_roll_front = 8000,
        downforce = 4,
    },
})
v.throttle = 1
-- Telemetry: engine speed, engaged gear and slip at each wheel.
print(v.rpm, v.gear, v.wheels[3].slip_angle)
v:shift(2) -- an explicit shift makes the gearbox manual
```

The same component makes everything else that drives, swims and flies. All of it can be mixed: wheels under a plane, wings
on a car, a screw behind a tank.

- `tracks = { speed = 14, turn = 1 }` turns wheels into two tracks: those left of the middle and those right of it. `steer`
  makes one side faster, also on the spot. `engine_force` has to beat the weight: about half of `mass * 9.8`. Scroll the track
  texture with `v.wheels[i].spin`.
- `balance = true` holds up a machine whose wheels stand in one line and leans it into turns. The steering narrows with
  speed. After a crash on its side nobody holds it. A machine without wheels, such as a helicopter or a hovercraft, is held
  level instead and tilts up to `max_lean` with `pitch` and `roll`.
- `thrusters` push at a point of the body: `throttle` runs them, or `pitch`, `roll` and `steer` with `control`. `medium = "water"`
  makes a ship's screw that does nothing in the air; `swing` turns an outboard motor with `steer` and tilts a rotor.
- `wings` lift across the flow of air or water, drag, and stall when they meet it too steeply (`v.stalled`). `control` makes
  ailerons (`"roll"`), an elevator (`"pitch"`) or a rudder (`"yaw"`): the engine works out which way each must turn from where it
  sits. In water a wing is a keel, a rudder or a hydrofoil. The body floats by its own colliders and the density of the water.

```luau
-- A small plane: mass 900, about 30 m/s to take off.
local v = vehicle.attach(plane, {
    wheels = {
        { position = vec3(-1.2, -0.4, 0.5), brake = true }, -- a little behind the centre of mass
        { position = vec3(1.2, -0.4, 0.5), brake = true },
        { position = vec3(0, -0.4, -2.5), steer = true },
    },
    thrusters = { { position = vec3(0, 0, -2), force = 5000, top_speed = 90 } },
    wings = {
        { position = vec3(-2.5, 0.2, 0.1), area = 8, angle = 0.05, control = "roll", swing = 0.12 },
        { position = vec3(2.5, 0.2, 0.1), area = 8, angle = 0.05, control = "roll", swing = 0.12 },
        { position = vec3(0, 0.2, 4), area = 2.5, control = "pitch" },
        { position = vec3(0, 0.8, 4), up = vec3(1, 0, 0), area = 1.6, aspect = 2, control = "yaw" },
    },
})
-- A motor boat.
vehicle.attach(boat, {
    thrusters = { { position = vec3(0, -0.4, 2.2), force = 9000, medium = "water", swing = 0.35 } },
    wings = { { position = vec3(0, -0.4, 1), up = vec3(1, 0, 0), area = 0.8, aspect = 1 } }, -- a keel, behind the middle
})
-- A motorcycle and a tank.
vehicle.attach(bike, { balance = true, max_steer = 0.6, engine_force = 2500, wheels = {
    { position = vec3(0, 0, -0.7), steer = true, brake = true },
    { position = vec3(0, 0, 0.7), drive = true, brake = true },
} })
vehicle.attach(tank, { tracks = { speed = 12, turn = 0.9 }, engine_force = 200000, brake_force = 300000, wheels = road_wheels })
```

A helicopter is one thruster with `direction = vec3(0, 1, 0)`, one with `control = "yaw"` and `direction = vec3(1, 0, 0)` on the
tail at the height of the centre of mass, `balance = { max_lean = 0.35 }` and a body with `angular_damping`. Without `balance`
give the rotor `swing = 0.1` and hold it level by hand.

## Cloth

A deterministic Verlet cloth is a component on an object. `cloth.attach` replaces the object's mesh with a
`columns x rows` grid and returns a handle. Flags, capes, curtains and banners are the same call with different pins.

```luau
local pole = spawn(Mesh.cylinder(0.06, 3), "gray", { position = vec3(0, 1.5, 0) })
local flag = spawn(Mesh.plane(1, 1), "red", { position = vec3(1.1, 2.4, 0) })
local cloth_handle = cloth.attach(flag, {
    width = 2, height = 1.2,
    columns = 20, rows = 12,
    pin = "left",
    wind = vec3(0, 0, 6),
    gust = 0.4,
})
```

- The grid spans `width x height` metres in the object's local XY plane (normal +Z, UVs 0..1). `columns` and `rows`
  are 2..128 (default 20 x 12). `stiffness` is 0..1 (default 0.9) and `damping` is the share of velocity lost per fixed
  step (default 0.02).
- `pin` is `"top"` (the top row), `"left"` (the left column), or a list of `{ col, row }` particles. Pins follow the
  object's current transform, so moving or rotating the pole moves the flag. Omitted, nothing is pinned.
- Every fixed step the grid is written back into the object's mesh (positions, normals and UVs), so it is drawn and
  picked like any other mesh. The ground plane `y = 0` always collides. `colliders` adds spheres: pass an object (its
  radius comes from its mesh bounds, or 0.5 m when it has none) or `{ center = vec3(...), radius = ... }`.
- `wind` (m/s) pushes every particle along its world-space direction at 4 m/s² per m/s; `gust` adds deterministic
  noise so a still flag ripples. A flag pinned along one edge cannot stretch along that edge, so give the wind a
  component across the sheet (a +Z wind on an XY flag) to make it billow. Both are writable on the handle. `particles` is a read-only list of world-space positions, row-major.
- `h:pin(col, row, on)` pins or unpins one particle (false outside the grid), `h:reset()` returns to the rest pose in
  the object's current space, and `h:detach()` removes the simulation. The mesh keeps its last pose; the handle then
  raises a stale-handle error.
- To make a cape, attach the cloth to a **separate** object near the shoulders, not to the skin mesh. For example,
  `h:pin_to(0, 0, assert(actor:find("shoulder.L")), vec3(0, 0, 0.05))` binds the top-left corner to a bone. Bind
  the other corner to the other shoulder. The target can be any object; the optional offset is in its local space
  and defaults to zero. Both indices start at zero. An out-of-range index returns false.
- Bound pins follow the final animation, IK or ragdoll pose on the same frame. Simulation still advances at the
  fixed rate. `h:pin(col, row, false)` releases a binding; `true` replaces it with an ordinary local pin.
  Destroying a target restores the particle's previous local pin state. Bindings are runtime-only; rebind on spawn.
- The solver is deterministic: the same spec, positions and fixed steps give the same particle positions, and a
  NaN or infinite wind, gust or particle write is an error and leaves the value unchanged; a non-finite step resets the
  cloth instead of poisoning later frames. Unknown spec keys are errors.
- Cost is linear in particles: about 3.5 ms per fixed step for 32 x 32 and 15 ms for 64 x 64 on a GTX 1660-class
  desktop CPU. Keep one big cloth at 48 x 48 or less for 60 fps; 128 x 128 (the maximum) runs near 16 fps.
- `cloth.attach` on an object that already has a cloth replaces it, and older handles of that object then point at the
  new cloth. `particles` is a copy: write positions with `pin` / `reset`, not by assigning into the list.
- The engine reclaims replaced cloth meshes automatically. A detached object keeps displaying its last pose.

## Clothes on a character

`cloth.wear` gives weight to a part of a skinned model: a cape, a skirt, the tails of a coat, long hair made of a mesh.
The mesh is the one from your 3D editor, skinned to the skeleton like the rest of the figure.

```luau
local hero = spawn("models/hero.glb", { position = vec3(0, 0, 0) })
hero:play("walk")
cloth.wear(hero:find("Skirt"), { loose = 0.4 })
local cape = cloth.wear(hero:find("Cape"), { loose = 1, wind = vec3(0, 0, -5), gust = 2 })
```

- Every point follows the animation and may leave its animated place by `loose` metres (default 0.4) times how loose the
  point is, 0..1. That comes from the red vertex colour if the part has painted colours, otherwise from the height: the
  top tenth of the part is held, the lowest edge is completely loose. `mask = function(place, color) return 1 - place.y end`
  decides it for each point: `place` is in the box of the part, 0..1 on each axis, y = 1 at the top. Points with 0 stay
  exactly where the skeleton puts them, so clothes that share a mesh with the body need only a mask.
- The cloth keeps out of the body: capsules are fitted to the bones from the model itself (`body = false` turns them off).
  `thickness` is the distance to them (default 0.01 m), `colliders` adds spheres as in `cloth.attach`. `inward` limits how far
  a point may sink against its normal; use a small number when a leg still shows through. Garments do not push each other:
  give the outer one more `thickness`.
- `stiffness` 0..1 (default 0.3) runs from silk to leather, `damping` is the share of speed lost per second (default 0.6),
  `gravity_scale`, `wind` and `gust` work as in `cloth.attach`. `inertia` 0..1 (default 1) is how much of the character's own
  way the cloth feels: lower it for a car driver or a very fast runner. A teleported character takes the cloth along.
- The handle has `wind`, `gust`, `loose`, `stiffness`, `damping`, `inertia`, `gravity_scale` and `distance` to write, `points`
  (world positions, a copy) and `awake` to read, `reset()` and `take_off()`.
- Beyond `distance` (default 40 m) from the camera, or while hidden, the part is skinned as usual and costs nothing.
- It is a picture: it runs once per drawn frame, moves nothing else, and is neither saved nor sent over the network.
  A saved `obj.mesh` handle, another object or an LOD keeps that geometry alive. Do not call `mesh:free()` on it.
- A scene file authors a cloth as `[node.cloth]` (see SCENE_FORMAT.md): it gets its mesh on the first step and
  settles from its rest pose. `cloth.of(obj)` returns the handle of the cloth an object already has.

## Hair and fur

`hair.grow` covers a mesh with strands. A few of them, the guides, are simulated; the graphics card places all the others
between them. `hair.fur` is the same for a short coat that only bends.

```luau
local head = spawn(Mesh.sphere(0.12), "#c99a7a", { position = vec3(0, 1.6, 0) })
local mane = hair.grow(head, {
    count = 40000, guides = 200, length = 0.45,
    density_map = "scalp.png",       -- white where hair grows
    curl = 0.01, curl_turns = 5, clump = 0.5,
    color = "#2b1a10", tip_color = "#6b4326",
})
graphics.wind = vec3(1, 0, 0)
mane.color = "#8a1f14"               -- dyed at once

local cat = spawn("models/cat.glb")
hair.fur(cat:find("Body"), { density = 400000, length = 0.02, direction = vec3(0, -0.3, -1), lay = 0.7 })
```

- Strands grow evenly over the mesh: `count` in all, or `density` per square metre. The pictures `density_map`, `length_map`,
  `direction_map` and `color_map` lie on it by its texture coordinates. `direction` combs in the space of the object and
  `lay` says how flat. `clump`, `curl`, `noise` and `length_variation` give it form. The same `seed` grows the same hair.
- Hair made in a 3D editor comes in as lines: `curves = "models/hair.glb"` reads every line of a glTF file as a strand, in the
  space of the object. A `.blend` file gives its hair curves and hair particles (Blender has to be installed, as for any
  `.blend`). `count = 0` draws those strands, a larger number grows more between them. `hair.strands(obj, list)` takes the
  points from a script.
- The hair follows the bones of a skinned mesh. Put it on the part that carries the skin (`hero:find("Head")`), not on the empty
  object above it. It keeps out of the body by capsules fitted to the bones, or to the mesh when it has none; `collide =
  false` ends that. `colliders = { object, { center = p, radius = r } }` adds spheres, at most 24 shapes in all. Strands do
  not push each other.
- `stiffness` is how well a strand keeps its form, `damping` the share of speed lost per second. `wind` multiplies
  `graphics.wind`. `mane:reset()` puts it in order after a cut; a teleported character takes its hair along.
- Light: `specular` and `roughness` shape the highlight, `shift` moves it along the strand, `scatter` is the light that comes
  through, `self_shadow` darkens the inside. Hair takes and throws the shadows of the sun and of lamps. The strands are
  thinner than a pixel, so turn on `graphics.taa = true`; without it they are drawn with a pattern that shimmers more.
- From `lod_distance` on there are fewer and wider strands, and none beyond `distance`. Hair out of sight costs no drawing.
- A scene file writes `[node.hair]` with the same keys, and the editor has it under "Hair and fur". `hair.of(obj)` returns the
  handle. Points from `hair.strands` and `colliders` are not saved.
- It is a picture: it runs once per drawn frame and moves nothing else. The mirror images of reflection probes do not
  show it.

## Soft bodies

`soft.attach` makes a mesh bend, squash and spring back. It is a real body: it lies on the ground, rolls, is pushed by
others and pushes them, floats in water and is found by raycasts.

```luau
local jelly = spawn(Mesh.sphere(0.6), "#e05070", { position = vec3(0, 3, 0) })
local wobble = soft.attach(jelly, { mass = 20, stiffness = 4, damping = 0.15 })

local balloon = spawn(Mesh.sphere(0.4), "yellow", { position = vec3(2, 2, 0) })
soft.attach(balloon, { kind = "shell", mass = 0.05, pressure = 1.2, gravity_scale = -0.1, drag = 1 })

wobble:push(vec3(60, 0, 0), jelly:world_position() + vec3(0, 0.5, 0), 0.5)
```

- A `"solid"` is filled with cells, `detail` of them along its longest side, and the drawn mesh hangs in them, so a detailed
  model costs no more than a plain one. Its mesh has to be closed. A `"shell"` is the mesh itself with air inside: every
  corner is simulated, so keep it simple; `pressure` changes while it runs.
- `stiffness` is how often per second it swings back, whatever the mass: about 2 for jelly, 8 for foam, 30 for a tyre.
  `plastic` makes it keep dents: 0.05 is clay.
- `h:pin(point, radius, object)` hangs a part of it on an object: a bone, a car, a hand. A dynamic body feels the pull.
  `h:unpin()` lets go. `pins` in the spec are there from the start and hang on the body above the object.
- `h.volume` tells how far it is squeezed, `h.velocity` how fast it moves; `obj:on("collision", ...)` works as for any body.
- The object follows its body, so children and `obj.position` do too; setting the position moves the whole body as it is.
  `body`, joints and forces of the object do not apply to it: use the handle.
- Cost is about the number of cells: 2 to 3 ms of a step for one body of `detail` 6, a third of that at 3. Nothing while it
  lies still.
- The mesh of a character that bones move cannot be soft. A scene file writes `[node.soft_body]` with the same keys.
- A saved game or a rewind keeps where a soft body is, not how it is bent.

## Ropes and articulations

`physics.rope(a, b, opts?)` builds a physical rope between two objects or world points: a chain of capsule segments
joined by ball joints and drawn as one smooth tube. Winches, hanging cables, chains and grappling lines are the same
call with different numbers.

```luau
local hook = spawn(Mesh.cube(), { position = vec3(0, 6, 0), body = "static" })
local crate = spawn(Mesh.cube(), { position = vec3(0, 2, 0), body = { mass = 20 } })
local rope = physics.rope(hook, crate, { segments = 16, length = 4 })
print(rope.length, rope.tension)   -- 4, the force in the chain
rope.length = 3                    -- winch: the crate comes up
-- rope:cut()                      -- drop the crate; the rope hangs from the hook
```

- `a` and `b` are objects with bodies or world points (a point becomes a hidden fixed anchor). An object end is tied
  at its surface facing the other end, so a rope on a crate starts at the crate, not its centre; `anchor_a` /
  `anchor_b` give a local point instead. The rope spans the distance between the two tie points. `length` defaults to
  that distance; a shorter rope is taut and pulls `b`, a longer one sags into a deterministic V. `segments` is 2..128
  (default 16), `radius` 0.03 m, `density` 0.25 kg/m, `friction` 0.5, `bounciness` 0, `stiffness` 0..1 (default 1,
  rigid); unknown keys are errors.
- The capsule bodies are engine-owned transient objects: `spawn` never returns them, they carry no scripts and are not
  saved. Ropes are made by code only. They live on `layer` (default `"rope"`, which does not collide with itself).
- `length` is writable: reeling it in moves the chain and the load up (a winch), paying it out leaves the load to
  fall. Only a dynamic `b` can be winched in; a fixed far end refuses it. `tension` is the force the chain
  exerts on its dynamic parts in the last fixed step, in newtons: the load plus the rope's own links. A rope that
  hangs slack still carries its own weight, so it is not 0; `tension` reads 0 only before the first fixed step.
  `alive` is false once the rope is gone.
- `rope:cut(index?)` severs the joint at `index` (0..=`segments`) and destroys everything past it; the default index is
  the load joint, so `b` drops and the rope hangs from `a`. `index = 0` removes the whole rope, as does
  `rope:remove()` (it returns false when the handle is already gone). A cut rope cannot be winched.
- At `stiffness = 1` the rope keeps its length under a load thousands of times heavier than its links, also when it
  swings or lies over a beam: besides the joint between neighbours, points 2, 4, 8... links apart are held no further
  apart than the rope between them. A hard jerk opens the joints by a few centimetres for a moment. Links do not
  collide with each other, but the rope hits the rest of the world. Only the rope and what hangs on it cost extra
  solver steps, not the rest of the world.
- `physics.joint(..., { multibody = true })` opts a single joint into an articulation. A fixed or kinematic second
  body, coupled rope/spring limits and softened locked axes use the impulse solver instead. An articulation suits
  doors, arms and short chains; while one exists, the whole world is solved as one group. For a heavy load on a long
  chain take `physics.rope`.
- With `stiffness < 1` the cable stretches along each link under load, then contracts on unloading. The links bend
  freely but cannot slide sideways at a joint. Extension is limited to 50% of rest length at stiffness 0, scaled by
  `1 - stiffness`. The material stiffness is scaled by segment length, so increasing `segments` refines the curve
  rather than making it softer. The `length` property still reports the unstretched length. Winching updates both
  capsule sizes and the mass corresponding to the new length. A springy cable with a light load is an articulation
  (see above) for exact springs, so it also has the whole world solved as one group. A swinging load of about 13 kg
  stretches any springy cable to its limit; from there on the limit holds it, and the cable costs the world nothing.
  The mass at the moment of `physics.rope` decides which of the two it is.
- The rope is deterministic: anchors, length and fixed steps alone decide its shape; nothing reads a clock or a random
  source. The tube is rebuilt from the simulated centres every fixed step, so the drawing matches the physics.

## Trails, lines and splines

A trail samples an object's world position every frame and draws the recent samples as one ribbon that narrows and
fades towards its tail. It is a component (`obj:trail(spec)` or `trail.attach(obj, spec)`), so `[node.trail]` in a
scene starts one with no script. Camera-facing trails suit sword swings and sparks; ground-aligned ones suit skid
marks and footprints.

```luau
local sword = spawn(Mesh.cube(0.1), "#c0c0c8")
sword:trail({ length_seconds = 0.35, width = 0.25, color = "cyan" })

local car = spawn(Mesh.box(2, 0.5, 4), "red")
car:trail({
    length_seconds = 2, width = 0.35, width_end = 0.3, min_distance = 0.1,
    color = "black", color_end = Color.rgba(0, 0, 0, 0), align = "up",
})
```

- `length_seconds` is how long a sample stays (default 0.5); `width` and `width_end` are the widths in metres at the
  head and the tail (defaults 0.2 and 0). `color` and `color_end` fade the ribbon, `texture` maps U across it and V
  along it, and `min_distance` (default 0.05 m) drops samples that would not add shape.
- `align = "view"` turns the ribbon towards the camera (the default); `align = "up"` lays it flat on the ground.
- The handle writes the component, so the scene saves the look: `t.length_seconds`, `t.width`, `t.width_end`,
  `t.min_distance`, `t.color`, `t.color_end`, `t.texture`, `t.align` and `t.emitting` are writable, while `t.count` is
  the number of samples right now. `t.emitting = false` stops new samples and lets the rest fade; `t:remove()` drops the
  trail. `trail.of(obj)` returns the handle of a trail an object already has.
- The samples and the drawn ribbon are runtime state: a saved trail starts empty and fills as the object moves.

`line.create(points, spec)` draws a standalone polyline in world space (`2` to `1024` points, one fewer for a loop);
`line:set_points` replaces them. `width` (default 0.1), `color` (white), `loop` (false; needs three points) and
`texture` describe the ribbon,
and `camera_facing = false` lays it on the ground. Debug paths, roads and map routes use it when nothing follows an
object.

A spline is a smooth curve through points; both `"catmull"` and `"bezier"` kinds pass through every authored point.
`Spline.new(points, { closed = false, kind = "catmull" })` returns a handle; editing its `points`, `closed` or `kind`
never changes a path that is already running.

```luau
local curve = Spline.new({
    vec3(-6, 0, 0), vec3(-2, 3, 0), vec3(2, 3, 0), vec3(6, 0, 0),
}, { kind = "catmull" })

local ball = spawn(Mesh.sphere(0.3), "orange", { position = curve:point(0) })
path.follow(ball, curve, { speed = 3, loop = true })

local near = curve:closest(ball.position)
local ribbon = spawn(Mesh.extrude(curve, { vec3(-1, 0), vec3(1, 0) }), "gray")
```

- `s:point(t)` and `s:tangent(t)` sample a normalized parameter (`0..1`; a closed curve wraps). `s:length()` is the arc
  length in metres, and `s:at_distance(d)` is the point `d` metres along the curve, which is what constant-speed motion
  needs. `s:closest(p)` returns `{ t, point, distance }`; `t` is the normalized curve parameter, not a distance.
- `path.follow(obj, spline, { speed = 1, loop = false, orient = true })` moves an object at `speed` m/s in the fixed
  simulation step. `orient` turns the object's -Z along the tangent. An open path stops at its end (`finished` holds
  the last pose); `loop` wraps. The follower keeps its own copy of the spline, and its writable `distance` / `speed`
  and `remove()` steer it.
- `Mesh.extrude(spline, profile)` sweeps a 2D cross-section along the curve and returns a static mesh. Two profile points
  make a flat strip (a road; use `{ vec3(-w/2, 0), vec3(w/2, 0) }`); three or more make a closed cross-section (a pipe).
  Profile X is the curve's side, Y its up, and the UV `u` runs around the profile while `v` runs along the curve.
- A scene file authors a spline as `[node.spline]` (see SCENE_FORMAT.md); `Spline.of(obj)` returns it in world space
  (the node transform applied) for `path.follow` and `Mesh.extrude`.

## 2D physics (physics2d)

An independent XY solver uses the same fixed ticks as 3D. Positive Y points down by default, matching Canvas.
The default gravity is `vec3(0, 9.81, 0)`; set `physics2d.gravity` to match the scale of your game. Set
`physics2d.enabled = false` to pause simulation without losing queries. Positions are in world units, rotation is
about Z, and shape dimensions are explicit (visual scale does not resize them). 2D input ignores Z and query
results set Z to zero. A scene object can have `body2d` or `body`, not both; the solvers never collide with each other.

```luau
local floor = group({ position = vec3(300, 120, 0), body2d = { type = "static", size = vec3(600, 16, 0) } })
local player = group({ position = vec3(50, 15, 0), body2d = { type = "kinematic", size = vec3(20, 28, 0) } })
function fixed_update(dt)
    local delta, grounded = player:move2d(vec3(60 * dt, 200 * dt, 0), { snap = 2 })
end
```

- Set `body2d` at spawn with `"dynamic"`, `"static"`, `"kinematic"`, `true` (dynamic), or a spec table. Read
  `obj.body2d` for the type or `nil`; assign a new spec to replace it or `false`/`nil` to remove it. Methods:
  `add_body2d(spec?)`, `remove_body2d()`. Specs accept `type`, `shape`, `size`, `radius`, `height`, `points`, `colliders`,
  `mass`, `friction`, `bounciness`, `layer`, `sensor`, `lock_rotation`, `gravity_scale`, `damping`, `angular_damping`,
  `ccd`, `solver_iterations`, and initial `velocity` and `angular_velocity` for dynamic bodies.
- Shapes: `box` (the default, full `size`), `circle` (`radius`), `capsule` (`radius`, full `height` along Y,
  including both caps), and `polygon` (`points`, 3 to 8 corners of a convex outline). A nonempty `colliders` list replaces `shape`. Each part accepts the shape keys plus XY
  `position` and Z `rotation` in radians; mass, material and collision settings apply to the entire body.
- Dynamic bodies accept `velocity2d` and `angular_velocity2d` writes, `impulse2d(vec)`, `force2d(vec)` (one fixed
  step), and `torque2d(number)` (angular impulse). Kinematic bodies use position/rotation or `move2d`. The latter needs
  a solid kinematic body (not dynamic, not a sensor): it tests the body's real collider and layer and returns the
  corrected world delta and grounded.
  It defaults to `up = vec3(0, -1, 0)`, sliding on, no step/snap; `step_height`, `step_width`, `snap`, `max_slope`,
  `slide_slope`, `include_dynamic` (for steps), and `slide` work like their 3D counterparts.
- `obj:on("collision2d", function(other, info) ... end)` and `collision2d_end`; global listeners receive `(a, b, info)`.
  `info.sensor` is true if either body is a sensor. `info.speed` is the magnitude of the difference between the
  bodies' linear velocities at their centres of mass before contact resolution, not the speed at the contact point.
  It is zero on `collision2d_end`. `physics2d.layers_collide(a, b, on?)` reads or sets an independent pair.
- `physics2d.raycast(origin, dir, max?, opts?)`, `raycast_all`, `overlap(shape, position, opts?)`, and
  `sweep(shape, position, dir, max?, opts?)` see current positions, even before the first tick. Query filters:
  `ignore` (object), `layers` (name or list), `sensors = true`; overlap/sweep also take scalar `rotation` in radians.
  Query shapes can be a circle radius, box-size vector, or shape spec. Ray and sweep hits have `object`, `point`,
  `normal`, `distance`; `raycast_all` is sorted by distance. Overlap returns the objects, once each.
- `physics2d.joint(a, b, opts?)`: two 2D bodies, with `type = "fixed" | "hinge" | "slider" | "rope" | "spring"`.
  `anchor` is a world point (defaults to the second body's origin; for rope/spring both body origins are used if
  omitted). For sliders, set `axis` (default +X). Hinges/sliders accept `limits = { min, max }` and a velocity
  `motor = { speed, force? }`. Rope/spring accept `length`; springs also take `stiffness` and `damping`. `collide`
  defaults to false. The handle has `alive`, `remove()`, and `set_motor(speed?, force?)`.

## Navigation (nav)

```lua
nav.bake({ min = vec3(-30, -1, -30), max = vec3(30, 10, 30), cell = 0.5, radius = 0.4, height = 1.8, layers = "level" })
nav.go(enemy, player, { speed = 3 })
```

- `nav.bake(opts)` -> number of walkable places: rays and the agent's capsule are tested against the physics bodies inside
  `min`..`max` (defaults: 20 m around the origin), several floors included. `cell` 0.5 m, `step` 0.4 m, `slope` 50 degrees (in radians).
  `layers` / `ignore` as in physics queries: leave characters and things that move out. Bodies spawned, moved or
  destroyed in the same frame count. Bake again when the level changes.
- `nav.world(opts)` is `nav.bake` for a large world, up to 400 million cells. It returns at once and bakes tiles of 64 x 64
  cells while the game runs, near the camera and the agents first; `speed` is the number of tiles per fixed step (2).
  `wait = true` bakes everything before it returns, for a loading screen: 4 million cells take about a second. `nav.ready()`
  is the baked share, 0 to 1; places in tiles that are not baked cannot be reached yet. Long ways are searched over
  tiles first and walked out in detail as the agent goes, so they may be a little longer than the shortest. Trees and other
  solid instances count even far from the camera. Sculpted terrain is baked again by itself; after other
  changes call `nav.refresh(min, max)`.
- **Units of several sizes** need a surface each: `nav.bake({ ..., radius = 1.5, height = 3.5, name = "big" })` (also
  `nav.bake_mesh` and `nav.world`) makes one beside the main one. Its name is the `mode` of `nav.path` and `nav.nearest` and
  the `surface` of `nav.go`; a `nav_agent` component has it as `surface`. Links, prices and carving obstacles count for all
  of them; an obstacle keeps more room for wider units. At most 15.
- `nav.path(from, to)` -> corners (points) or nil; `nav.nearest(point, reach=5)` -> walkable point or nil
- `nav.go(obj, target, { speed = 3, radius = 0.4, stop = 0.1, turn = true, avoidance_priority = 0.5 })` -> false when
  there is no way. `max_speed` is another name for `speed`. The object walks in `fixed_update`, keeps away from other
  walkers; 0 gives way, 1 keeps its line. With a (kinematic) body it moves like `obj:move`. `nav.walking(obj)`,
  `nav.arrived(obj)`, `nav.stop(obj)`. Call `nav.go` again for a target that moves (a few times per second).
  If a new obstacle or removed link blocks the only path, both `walking` and `arrived` are false. The saved
  goal is retried when the route reopens. Call `nav.stop(obj)` to abandon it.
  For objects with `[node.nav_agent]` or `[node.nav_obstacle]`, `nav.go` and `nav.obstacle` use the component for
  omitted options (`priority` maps to `avoidance_priority`). An explicit option, even false or zero, overrides only
  that call. Adding a component alone does not start walking or register an obstacle.

`nav.bake_mesh(opts)` uses the same bounds, clearance, slope, layers and vertical step settings, but returns a
polygon count. It merges equal-height walkable samples and tests clearance between cells before connecting them.
Routes search those connected polygons, then take corners through the actual shared edges. Bake at a resolution
fine enough to capture the narrow passages and slopes in the level; this is a heightfield bake, not arbitrary
surface traversal. Re-bake if the static level changes. The previous mesh remains usable if a bake fails.

- `areas = { { name = "mud", min = vec3(...), max = vec3(...), cost = 4 } }` paints volumes in world space. The
  default distance cost is 1; later volumes win. Cost multipliers (0.01 to 1000) affect route selection, not speed.
- `links = { { from = vec3(...), to = vec3(...), bidirectional = false, cost = 1 } }` adds authored connections.
  Anchors must be near baked polygons. The agent travels a straight 3D segment without ground snap on a link, so
  place links only where that motion is allowed. Moving platforms and other custom link behavior are game logic.
- The last successful bake is the default. Both surfaces remain available: pass `"mesh"` or `"grid"` as the last
  argument to `nav.nearest`/`nav.path` or set `mode` in `nav.go`. Re-baking a surface stops only its old agents.
  Mesh agents use an empty/visual object or a kinematic body, not a dynamic or 2D body. Local avoidance works for
  both surface types. Give groups separate goals instead of ordering them all to stand at one point.
- `nav.polygons(first?, count?)` gives polygon vertices and area labels for debug overlays; `nav.route(obj)`
  gives the corners still ahead. See the enemies recipe for agents that follow a moving target.
- `nav.obstacle(obj, { carve = false, radius = 0 })` makes a dynamic obstacle: other agents steer around its current
  bounds. `carve` also cuts the baked surface where it stands, so a crate or a closing door removes walkable places
  without a rebake; moving the object moves the cut. `nav.unobstacle(obj)` restores the surface. This is local repair,
  not a bake: bake again when the static level changes.
- `nav.link(from, to, { bidirectional = true, cost = 1, on_traverse })` adds a runtime connection between two points,
  for example a gap, a ladder or a lift. It joins the grid or mesh search and returns a handle; `nav.unlink(handle)`
  removes it. The agent crosses the straight 3D segment without a ground snap, so only link places where that motion is
  allowed. `on_traverse(object, link)` runs once per crossing, on the next fixed step, after the object has left the
  link's exit corner. Handles survive a rebake of the same surface.
- `nav.mark(name, min, max)` paints a world-space volume; `nav.area(name, cost)` sets its distance multiplier (0.01 to
  1000, 1 is the default road). Paths avoid expensive areas and prefer cheap ones; later volumes win overlaps. Both
  surfaces use the mark; call `nav.mark` again after a rebake.

## AI (behavior trees, perception, steering)

Enemies and any other agents: a behavior tree picks what to do, perception says what the agent knows, and steering
moves it on the navigation surface. Everything is deterministic: trees advance by the `dt` you pass, and perception
uses `time.elapsed`, never the wall clock.

```lua
local guard = spawn(Mesh.cube(), "#c84a4a", { position = vec3(-5, 0.9, 0), body = { type = "kinematic", shape = "capsule", radius = 0.3, height = 1.8 } })
local player = spawn(Mesh.cube(0.5), "blue", { position = vec3(-5, 0.5, 6) })
local eyes = ai.perceive(guard, { sight = { range = 15, fov_deg = 120, targets = { player }, memory = 2 } })
local PATROL = { vec3(-5, 0, -3), vec3(-5, 0, 3) }
local brain = ai.tree({ "selector",
    { "sequence",
        { "condition", function(agent) return eyes:sees(player) end },
        { "action", function(agent) ai.move_to(agent, player, 4) return "running" end },
    },
    { "sequence",
        { "condition", function(agent, board) return eyes:last_known(player) ~= nil end },
        { "action", function(agent, board)
              local at = eyes:last_known(player)
              if at == nil or not ai.move_to(agent, at, 3) then return "failure" end
              return "running"
          end },
    },
    { "action", function(agent) ai.patrol(agent, PATROL, 2) return "running" end },
})
function update(dt) brain:tick(guard, dt) end
```

Behavior trees (`ai.tree(node) -> BehaviorTree`):

- A node is a table whose first entry names its type. Composites: `{ "selector", ... }` tries children from the first
  on every tick until one runs or succeeds (a running child below is skipped, so a higher-priority branch interrupts
  it), `{ "sequence", ... }` runs them in order until one fails (a running action resumes; the condition children above
  it are re-checked each tick, so a `sees` gate ends the branch when it turns false), `{ "parallel", ... }` ticks every
  child and succeeds when all have. Decorators take one child: `{ "inverter", child }`, `{ "succeeder", child }` (never fails),
  `{ "repeat", n, child }` (n passes, one per tick; 0 = forever), `{ "cooldown", seconds, child }` (returns failure
  while cooling down; the cooldown starts when the child finishes), `{ "wait", seconds, child? }` (running until the
  time passes, then ticks the child; without one it succeeds).
- Leaves: `{ "condition", fn }` returns true/false, `{ "action", fn }` returns `"running"`, `"success"` or
  `"failure"`. A bare function is an action. Actions receive `(agent, board, dt)`.
- `tree:tick(agent, dt)` returns the root status and keeps the running step of a sequence, wait/cooldown timers and
  a blackboard per agent; a selector re-tests its children from the first one every tick, so a higher-priority
  condition (the player became visible) can take over a lower branch that was running (patrol). A sequence re-tests the
  conditions it already passed, so a running branch stops (the player hid behind a wall) and the selector falls through
  to the next branch. `tree:blackboard(agent)` returns that table, `tree:reset(agent?)` drops the state. Pass the agent
  the tree controls; a tree can be shared by a whole group.

State trees (`ai.states(root) -> StateTree`) fit logic that stays in one state for a while: bosses, doors, quests, rounds.

```lua
local BOSS = ai.states({
    { name = "sleep", go = { { to = "fight", on = "hurt" } } },
    { name = "fight", pick = "score",
        go = { { to = "rage", when = function(boss, board) return board.health < 30 end } },
        { name = "swing", score = function(boss, board) return board.near and 2 or 0 end,
          enter = function(boss, board) boss:play("swing") end,
          go = { { to = "fight", after = 1.2 } } },
        { name = "chase", run = function(boss, board) ai.move_to(boss, board.target, 4) end,
          go = { { to = "fight", after = 0.5 } } },
    },
    { name = "rage", enter = function(boss, board) boss:play("roar") end },
})
function update(dt)
    BOSS:blackboard(boss).health = health
    BOSS:tick(boss, dt)
end
function on_hit() BOSS:send(boss, "hurt") end
```

- A state may have states inside; the innermost one and all its parents are active together. A state is entered through
  its first inner state whose `when` allows it, or with `pick = "score"` through the one with the highest `score`.
- `enter` runs once, `run` every tick, `exit` once. `run` ends the state by returning `"success"` or `"failure"`.
- `go` lists where to go, checked after `run`, the innermost state first: `on` (`"success"`, `"failure"`, `"done"` or an event
  from `tree:send`), `after` seconds, `when`. A rule whose target may not be entered now is passed over. Parents that both
  states share are neither left nor entered again. A state that ends without a rule for it makes the tree choose from the top.
- One tree serves any number of agents; each has its own `tree:blackboard(agent)`. `tree:state(agent)` is a path such as
  `"fight/chase"`, `tree:is_in(agent, "fight")` is true for the inner states too.

Perception (`ai.perceive(obj, { sight = ..., hearing = ... })`):

- `sight = { range = 20, fov_deg = 90, layers = "level", memory = 6, targets = { obj }, tag = "perceivable" }`.
  `per:sees(target)` checks distance, the cone around `obj:forward()` and a `raycast` line of sight (the first hit
  must be the target). A sighting stores its position; `per:last_known(target)` returns it until `memory` seconds
  pass, then nil. `per:visible()` lists what is seen now: `targets`, or every object with `tag`.
- `hearing = { range = 10, memory = 6 }`: `ai.noise(position, loudness = 1)` reaches perceivers within
  `range * loudness` and returns how many heard it; `per:heard()` lists those positions (with loudness) until they
  decay. `per:forget(target?)` clears memory.

Steering (on top of `nav`):

- `ai.move_to(obj, point_or_object, speed = 3)` follows a nav route and slows down over the last 2 m; it re-plans when
  the goal moves or the route ends. Returns false when there is no route (the object stays put).
- `ai.flee(obj, from, speed = 3, distance = 8)` picks the nearest walkable point away from `from` and moves there.
- `ai.patrol(obj, points, speed = 3)` walks a cycle of vectors or objects, advancing when it arrives; returns the
  current goal (or nil when no point is reachable). Pass the same list every frame.
- `ai.separate(objects, { radius = 1.2, strength = 1 })` keeps a group apart: kinematic bodies use `obj:move`, dynamic
  bodies get an impulse, plain objects shift `position`. `nav` also separates its own walkers.

## Sound

kira. Paths are relative to the game folder. wav, ogg, mp3, flac.

- `sound.play(path, { volume=1, pitch=1, pan=0, loop=false, fade_in=0, bus })` -> Sound
- 3D sound: `sound.play(path, { at = vec3(...) | object, range = 20, loop = true })` - volume falls to 0 at `range`, panned relative to the camera, follows the object every frame; `s:set_position(vec_or_obj)` moves it (only for a sound played with `at`; on a 2D sound it is an error)
- Add `hrtf = true` to a positional sound for analytic binaural headphone playback. It models interaural delay and
  frequency-dependent head shadow using a generic head; recorded individual HRTF measurements are not required.
  The sound follows the camera orientation and is mixed through the requested bus.
- `occlusion = true`: a physics body between the camera and the sound makes it quieter and removes its high
  frequencies. The change is smoothed over a quarter second, so a wall appearing or vanishing is not a click.
- `bend = true`: behind a wall the sound comes around it. The engine looks for the shortest way through the open doors and
  past the corners: the sound is heard from the corner, as loud as the way is long, and duller the more it turns. With no
  way around it is only damped, as with `occlusion`. The search takes a few rays a frame for each such sound, so the
  corner may take a moment to be found.
- `doppler = true`: the pitch follows the relative speed of the source and the listener - it rises while they close
  in and falls while they move apart. The camera counts as the listener, and teleporting a source does not create a
  sonic boom.
- `s:pause(fade=0)` and `s:resume(fade=0)` affect just this voice, not its bus.
- `s:stop(fade=0)`, `s:set_volume(v, fade=0)`, `s:set_pitch(v, fade=0)`, `s:set_pan(-1..1)`, `s.playing`
- `sound.volume` (master, read/write), `sound.stop_all(fade=0)`, `sound.enabled()` (false when no audio device, e.g. tests; calls then do nothing)
- Missing file or unknown option -> error with the looked-up path.
- `near` keeps the full volume up to a distance, and `falloff` shapes the way from there to `range`: `"smooth"` (default),
  `"linear"`, `"inverse"` (the open air), `"flat"`, or your own points `{ { 0, 1 }, { 0.2, 0.5 }, { 1, 0 } }` (share of the
  way, volume).

**Sounds with a name.** Steps, shots and hits need several recordings, or the ear hears the machine. `sounds.toml` next to
`game.toml` describes them once, and `sound.play` takes the name instead of a path:

```toml
[step_grass]
files = ["sounds/grass1.ogg", "sounds/grass2.ogg", { path = "sounds/twig.ogg", volume = 0.6 }]
volume = [0.8, 1]
pitch = [0.94, 1.06]
range = 15
bus = "sfx"

[alarm]
files = "sounds/alarm.ogg"
range = 80
near = 5
falloff = "inverse"
limit = 1
cooldown = 2
```

- `pick = "shuffle"` (default) plays every file once in a random order, never the same twice in a row; `"random"` follows
  the `weight` of the files, `"order"` goes down the list.
- `limit` is the most of them at once: the oldest makes room, or with `steal = false` the new one is not played. The same goes
  for `cooldown` seconds after one was played. `sound.play` then returns a sound that is not `playing`.
- `sound.define(name, spec)` does the same from a script, `sound.names()` lists them. Options of `sound.play` go on top.
- A surface can carry the name: `step = "step_grass"` in `surfaces.toml`, then `sound.play(physics.surface(name).step, { at = p })`.

**The sound of an object** is its `sound` component: `radio:sound({ sound = "sounds/radio.ogg", range = 12 })`, or the
Inspector. It starts with the scene (`autoplay = false` waits for `radio:sound():play()`), loops, follows the object and
ends with it.

**Voices.** At most `sound.max_voices` sounds (128) are heard at once, and `bus.max_voices` limits a bus. The higher
`priority` stays, then the louder and the newer one. A loop that lost its voice, or that is out of range, costs nothing: it
goes on in silence and comes back at the place it would have reached. `sound.voices()` counts both kinds.

Reverb zones: a box in world metres gives every sound the reverb of the room its listener stands in. Zones fade in
over 3 metres beyond their edge, so walking from a hall into a cave crossfades the two instead of switching.
Presets are `"hall"` (large, long tail), `"room"` (small), `"cave"` (long and bright) and `"outdoor"` (short and damped).

- `local z = sound.reverb_zone({ min = vec3(-8, 0, -8), max = vec3(8, 4, 8), preset = "cave", mix = 0.6 })`
- Your own walls: `decay` (seconds until a sound is gone) and `damping` (how much of the highs they swallow, 0..1) instead of
  a preset or on top of one; `fade` is the width of the edge in metres. A tiled bathroom is `{ decay = 1.2, damping = 0.05 }`.
- `z.mix` (0..1, read/write), `z.decay`, `z.damping` (read/write), `z.preset` (read), `z:remove()`; overlapping zones add up and clamp at 1.
- A restart drops the zones, so a game that creates them in `start` does not stack them across runs.

Mixer buses: groups of sounds with their own volume / pause / stop (music, sfx, ui, voice...). A bus is created
by name on first use; sounds without `bus` go straight to the master output (`sound.volume` affects everything).

- `sound.bus(name)` -> Bus; `sound.play(path, { bus = "music" })` (name or Bus)
- `b.volume` (read/write, instant), `b:set_volume(v, fade=0)`, `b.paused` (read/write), `b:pause(fade=0)`,
  `b:resume(fade=0)`, `b:stop(fade=0)` (stops every sound on the bus), `b.name`
- `b:effects({ lowpass = 800, reverb = 0.4, room = 0.9 }, fade=0)`: under water, caves; `lowpass = false` / `reverb = 0` turn them off
- `sound.playlist({"music/one.ogg", "music/two.ogg"}, { bus = "music", crossfade = 2, looped = true })` starts a sequence, crossfading tracks using the actual playback position. The handle exposes `index` (1-based), `playing`, `paused`, `next`, `stop`, `play`, `pause`, `resume`, and `destroy`. Without an audio backend it is silent but still runs: `playing` is true and `index` advances by the length of each track in game time (`time.scale` does not change the pace, a pause stops it), so logic that follows the playlist works in tests.
- Bus effects also accept `compressor_threshold` and `compressor_makeup` (dB), `compressor_ratio`, `compressor_attack` and `compressor_release` (seconds). Set ratio to 1 to disable compression. The three-band EQ takes `eq_low`, `eq_mid`, `eq_high` (dB), `eq_low_frequency`, `eq_mid_frequency`, `eq_high_frequency` (Hz), and `eq_mid_q`.
- `delay_time` sets an echo delay between 0.001 and 2 seconds, `delay_feedback` controls repeats (0..0.99), and `delay_mix` controls the wet signal (0..1).

- Colour: `chorus_mix` with `chorus_rate` (Hz) and `chorus_depth`; `phaser_mix` with `phaser_rate` and `phaser_feedback`;
  `distortion_mix` with `distortion_drive` (dB); `pitch_shift` in semitones at the same speed; `limiter` in dB is a ceiling
  nothing gets through (`false` = off). A radio voice is `{ eq_low = -18, eq_high = -12, distortion_mix = 0.5 }`.
- `music:duck("voice")` turns the music bus down while something can be heard on the voice bus. `{ to = 0.35, attack = 0.15,
  hold = 0.3, release = 0.8 }` are the defaults, `music:duck("voice", false)` ends it.

If the output stream fails, the game keeps running and Spark tries to open the current default output.
Changing the OS default alone need not interrupt a working stream. After 20 failed attempts Spark reports
`unavailable` / `gave-up` but keeps probing every five seconds while the mixer is updated. There is no
guaranteed time to recovery. Reopening restores the mixer (bus volumes, effects and pause state) and resumes
playlists on the same track. One-shot and 3D sounds are not replayed.

`spark report --json` always includes `audio`. Without `--audio` it reports `unavailable` / `no-device`; with
`--audio` it tries to open the default output, reporting `open-failed` if that fails. Check `status`, not just
`device`: an `active` or `recovered` stream can have an empty name if the OS could not provide one. During an
outage the status is `lost` or `unavailable`. The `event` values are `opened`, `stream-error`, `lost`, `reopened`,
`reopen-failed`, `gave-up`, `no-device`, `open-failed` and `unreported`. The report also includes `recoveries`,
`last_gap_ms` (last completed outage, capped at 60,000 ms), the buses and `active_streams`. These numbers
describe the backend, not a measured audible interruption. With no backend, `sound.enabled()` is false.

**Music that follows the game** is made of sections, and a section of layers that play in step. The clock of the output device
starts them, so layers never drift apart and a change comes on the bar line:

```lua
local music = sound.music({
    bus = "music",
    sections = {
        { name = "calm", tempo = 96, layers = { pads = "music/pads.ogg", drums = { path = "music/drums.ogg", volume = 0.8 } } },
        { name = "fight", tempo = 140, bars = 16, layers = { all = "music/fight.ogg" } },
        { name = "won", tempo = 140, layers = { all = "music/won.ogg" }, next = "calm" },
    },
})
music:layer("drums", 0) -- not yet
function on_danger(on) music:layer("drums", if on then 1 else 0, 1.5) end
function on_fight() music:go("fight", { at = "bar", stinger = "music/hit.ogg" }) end
on("music_beat", function(m, bar, beat) if beat == 1 then emit("pulse") end end)
```

- `music:go(section, { at = "bar", fade = 0 })`: `"now"`, `"beat"`, `"bar"` (default) or `"end"`. With a `fade` both sections
  overlap.
- `bars` cuts a loop to a length; the files must be at least that long. `next` names the section that follows by itself.
- `music.section`, `music.bar`, `music.beat`, `music:set_volume(v, fade)`, `music:pause(fade)`, `music:resume(fade)`,
  `music:stop(fade)`. Without an audio device the music keeps its time and its beats, so a game that follows it can be tested.

**Sounds from numbers.** `sound.synth` makes a sound without a file:

```lua
sound.synth({ wave = "square", frequency = "A5", sweep = { to = "A4", time = 0.12 }, length = 0.12 })          -- a jump
sound.synth({ wave = "noise", decay = 0.5, sustain = 0, length = 0.6, filter = { cutoff = 900, envelope = 2 } }) -- a blast
local engine = sound.synth({ waves = { "saw", { wave = "square", ratio = 0.5 } }, frequency = 60,
    filter = { cutoff = 400 } }, { at = car, range = 60 })
function update() engine.frequency = 60 + speed * 3; engine.cutoff = 400 + speed * 40 end
```

- Without a `length` it goes on until `release()` (it fades within its release time) or `stop()`.
- The options are those of `sound.play`; `engine.sound` is the Sound itself for volume, position and pauses.
- `sound.render(patch, seconds)` gives the samples in a buffer of f32 (`buffer.readf32`), and
  `sound.from_samples(buffer, rate, opts)` plays samples of your own.

**The microphone** is closed until `mic.start()`. `mic.level` is how loud it is now, and `mic.read()` gives what was heard since
the last call. A device that is unplugged or that the player forbids closes it and leaves the reason in `mic.error`. In a
browser there is no microphone yet. Tests speak with `test.speak(samples)`.

```lua
-- pause menu: game sounds stop, the menu keeps its own bus
sound.bus("sfx"):pause(0.2)
```

## Video

Engine-native `.spv` clips, decoded in pure Rust: no system codec, no ffmpeg, the same file on Windows, Linux and macOS.
The format is RLE-compressed RGBA frames plus an optional WAV soundtrack (ADR 0015 in the engine repository). Author the
clip once (the encoder is `spark_video::Encoder`; an ffmpeg-based helper can build `.spv` from a video on the author's
machine), ship it under `assets/` and load it like any other asset.

- `Video.load(path, { looping=false, volume=1, autoplay=false })` -> Video; starts paused on the first frame unless
  `autoplay`, so the picture is ready before the first draw. `Video.max` is the per-world limit (destroy clips you no
  longer show).
- Fields: `width`, `height`, `fps`, `duration` (seconds), `time` (seconds, follows the simulation clock), `frame` (index
  shown now), `texture` (the current frame as a Texture), `playing`, `paused`, `looping`, `ended`.
- Methods: `play()`, `pause()`, `seek(seconds)`, `stop()`, `set_volume(v)`, `set_looping(on)`, `destroy()` (true when it
  removed the clip).
- Draw it on a material: `spawn(Mesh.quad(16, 9), Material.texture(clip.texture):with_unlit(true))`. The texture is
  updated in place every frame, so the quad keeps sampling the newest frame.
- `seek` waits for that exact frame, which makes it deterministic and good for scrubbing; normal playback may show a
  frame one update behind the clock because decoding runs on a worker thread.
- A non-looping clip stops at its duration and sets `ended` once; `on("video_ended", function(clip) ... end)` reports it.
  Playing an ended clip starts it again from the first frame. A looping clip wraps with `rem_euclid`.
- The embedded soundtrack starts, pauses, seeks and loops with the picture.

```lua
local clip = Video.load("assets/intro.spv", { autoplay = true })
spawn(Mesh.quad(16, 9), Material.texture(clip.texture):with_unlit(true), { position = vec3(0, 2, 0) })
camera.position = vec3(0, 2, 12)
camera:look_at(vec3(0, 2, 0))
on("video_ended", function() clip:destroy() end)
```

### Recording

`recording.start({ fps = 60 })` writes what the game shows and plays into an `.avi` file that any player opens, in the
`recordings` folder next to the saves; it returns the path. `recording.stop()` finishes the file: one that was not
finished does not play. While it runs, `recording.active` is true and `recording.time` counts.

```lua
function update()
    if input.pressed("f9") then
        if recording.active then recording.stop() else print("recording to", recording.start()) end
    end
end
```

- The files are large (about 100 MB a minute at 1080p). A new part (`name-2.avi`) begins before 2 GB and when the window
  changes its size.
- The volume of the speakers is not in the recording, the volume of the buses is.
- Checks, tests and servers record nothing.
- For a trailer: `spark mygame --headless --frames 1800 --size 3840x2160 --record trailer.avi` draws every frame, however
  long it takes, with even steps of time and without sound. `--record` with a window records it as it is played.

## 2D drawing (draw, screen, Font)

Immediate mode: call `draw.*` inside `render()` every frame. Coordinates are virtual pixels: origin top-left,
Y down, the screen is `screen.height` = 720 units tall (settable), width follows the window aspect
(`screen.width`). Everything scales with the window. Later calls draw on top.
Colors: `Color` or `"#rrggbb"` / `"#rrggbbaa"` strings; default white.

- `draw.rect(x, y, w, h, color?, { align="top_left", line=width })` (`line` = outline only). More options: `radius` (one, or four
  corners), `gradient` (a color, or `{ to, angle, radial }`), `border` + `border_color`, `shadow` (`true`, or `{ x, y, blur, spread, color }`),
  `blur` (of what is behind the box: frosted glass), `texture` + `region` (a rounded picture)
- `draw.nine(texture, x, y, w, h, { border=12, scale=1, color, tile, fill })`: a frame picture; its corners keep their size
- `draw.on_top(function() ... end)`: over everything else of the layer
- `draw.circle(x, y, r, color?, { line })`, `draw.line(x1, y1, x2, y2, color?, width=2)`
- `draw.polygon({x1, y1, x2, y2, ...}, color?, { line })` (convex fill; any shape with `line`)
- `draw.sprite(tex_or_path, x, y, { w, h, scale, rotation, color, align="center", flip_x, flip_y,
  region={x, y, w, h} (pixels), grid={cols, rows}, frame=1 (1-based, wraps), fps=12 + frames={1, 2, 3} (plays them in a loop;
  all of the grid without `frames`), filter="nearest"|"linear" })`
- `draw.text(text, x, y, { size=24, color, align="top_left", font, width (wrap), line_height, shadow=true|Color })` -> w, h.
  `outline=2, outline_color`, `glow=8, glow_color`; `smooth=true` for text that grows or turns every frame
- `draw.measure(text, { size, font, width })` -> w, h
- align: `top_left top top_right left center right bottom_left bottom bottom_right`
- transform stack: `draw.push()`, `draw.pop()`, `draw.translate(x, y)`, `draw.rotate(radians)`, `draw.scale(sx, sy?)`
- `draw.layer("ui"|"scene")` -> previous. `ui` (default): crisp, over everything. `scene`: inside the 3D image,
  gets the look's pixelation/post effects.
- `draw.filter("nearest"|"linear")` default sprite filter; `draw.stats()` -> triangle/batch counts
- `draw.spark_badge({ align="bottom_right", margin=18, width=140, alpha=0.55, x, y })` -> hovered, clicked:
  small "POWERED BY SPARK" logo (ui layer) for the main menu, in the screen corner given by `align` (or at `x, y`).
  Brightens on hover (hand cursor); a click opens https://acelate.com/spark. Only reacts while the mouse is not
  locked. `width`/`margin` are in units of a 720-tall screen. Ignore your own click when `hovered` is true.
- `draw.camera(x, y, zoom=1, rotation=0)`: what follows is seen with (x, y) in the middle of the screen; wrap it in `draw.push()` / `draw.pop()`
- `draw.pixel_camera(x, y, zoom=1)` snaps the camera translation to the active layer's pixel grid (internal resolution
  for `scene`, output resolution for `ui`) and sets the default sprite filter to `nearest`. `draw.pop()` restores only
  the transform. For pixel art, select the `scene` layer first, use an integral zoom at the chosen virtual resolution,
  and select nearest upscaling for the final image.
- `Font.load(path)` -> font for `{ font = f }` (ttf/otf). Built-in font: Noto Sans (Latin, Cyrillic, Greek).
  `Font.fallbacks(japanese, symbols)`: fonts asked for characters that a font does not have (the built-in one comes last).
- Emoji come in their own colors from a font that has them (COLR, sbix or CBDT, for example Noto Color Emoji or Twemoji):
  `Font.fallbacks(Font.load("fonts/NotoColorEmoji.ttf"))`. `Font.emoji()` is the font of the player's system: nothing to
  ship, but the pictures differ between systems. The color of the text does not change an emoji, its alpha does; it has no
  outline, glow or shadow.
- `screen.width`, `screen.height` (read/write), `screen.scale` (real px per virtual px),
  `screen.pixel_width`, `screen.pixel_height`, `screen.mouse()` -> x, y in virtual pixels, `screen.center()` -> x, y

### 2D lights, particles and skeletons

```lua
function render()
    draw.layer("scene")
    draw.camera(0, 0, 3)                 -- world pixels in the middle of the screen
    screen.ambient = "#222233"           -- everything starts dark
    draw.light2d({ x = 120, y = 80, radius = 260, color = "#ffaa55", shadows = true, soft = 8 })
    draw.tilemap(map, 0, 0)              -- solid cells block the light
    draw.bones(hero, { color = "#ffe9a0" })
end
```

- `screen.ambient = color` tints every 2D draw: white (default) changes nothing, a dark color plus lights is a night
  level. The GPU applies it to the whole frame, so its position among the draws does not matter.
- `draw.light2d({ x, y, color, energy=1, radius=256, falloff=1, shadows=false, soft=0, layer })` lights what is drawn
  **after** it, on its layer (the current `draw.layer` unless given). Lighting is per pixel on the GPU, so a big shape
  or sprite gets the full gradient without being split. Up to 64 lights per frame.
- `shadows = true` blocks the light with the visible `body2d` colliders (box, circle, capsule, polygon) and, in `draw.tilemap`,
  with solid cells (merged into long rectangles, the same way `collide2d` merges them). `soft` is the width of the
  shadow edge in pixels. Up to 4096 occluder segments per frame.
- `particles2d.emit({ x, y, rate, life, speed, direction, spread, radius, gravity, drag, size, color, max, duration,
  seed, layer })` -> emitter. It lives in canvas pixels (Y down), is simulated deterministically from `seed`, and is
  drawn after `render()` on the `scene` layer when that layer has vertices, else `ui`. `direction` is an angle in radians
  (0 = right, `math.pi / 2` = down) or a vector; `color = { from, to }`; `size = { birth, death }`.
- `gpu = true` lets the graphics card move the particles: up to a million per emitter (`max`) instead of 4000. Only
  these take `texture`, `blend = "additive"` (fire, sparks, magic), `angle` and `spin` (radians, a number or
  `{ from, to }`). `emitter.count` then also counts those that ended before the longest `life`.

  ```luau
  local rain = particles2d.emit({
      x = 640, y = -10, radius = 700, rate = 60000, max = 200000, gpu = true,
      direction = math.pi / 2, spread = 0.05, speed = { 500, 700 }, life = 1.5, size = { 2, 2 },
      color = { "#9fd0ff", "#9fd0ff" },
  })
  ```
- `emitter.count`, `emitter.emitting` (false lets live particles finish), `emitter.x` / `emitter.y` / `emitter.rate`,
  `emitter:burst(n)`, `emitter:stop()`, `emitter:remove()`, `particles2d.clear()`.
- `Skeleton2d.load("hero.skeleton.json")` -> skeleton; `hero:attach_skeleton2d(skeleton)` and
  `hero:play_skeleton2d("walk")` animate it. `hero.bones.arm` (or `hero:bone("arm")`) is `{ x, y, rotation, length,
  tip_x, tip_y }` in canvas pixels, recomputed every frame from the object's x, y and Z rotation; place sprites on bones
  with it. The JSON holds `bones` (`name`, `parent`, `x`, `y`, `rotation`, `length`) and `animations` (`duration`,
  `looped`, `tracks` of `{ bone, keys = { { time, x?, y?, rotation? } } }`); a parent comes before its children.
  `draw.bones(obj, { color, width })` draws the attached skeleton as lines.

```lua
function render()
    draw.text("Score: " .. score, 20, 20, { size = 32, shadow = true })
    draw.rect(screen.width / 2, screen.height - 40, 200, 16, "#5ad1ff", { align = "center" })
end
```

A complete 2D game with drawing, input and `physics2d` is [the 2D platformer recipe](../GAME_RECIPES.md#a-2d-platformer-physics2d).

### Tile maps

Use `Tilemap.load("maps/level.tmj")` or pass its stable asset ID. Export a Tiled JSON map with CSV layer
data (arrays in JSON, no Base64 or compression). Use one atlas image per tileset. A `.tmj` can embed tilesets or point
to external `.tsj` files. Each image or tileset path is relative to the file that names it, within the game folder.
The asset registry follows those links when you rename or move a map, a tileset or its image. Image and object
layers do not create sprites, scene objects or colliders automatically.

**Place a player and a finish zone.** In Tiled, put a point named `Start` and an unrotated rectangle named
`Finish` on the `Route` object layer inside the `Port` group. Use the same origin and scale as `draw.tilemap`:

```lua
local map = Tilemap.load("maps/port.tmj")
local placement = { origin = {48, 72}, scale = 1.8 }
local startPoint = assert(map:object("Port/Route", "Start", placement), "Missing Start")
local finish = assert(map:object("Port/Route", "Finish", placement), "Missing Finish")
assert(startPoint.shape == "point" and finish.shape == "rectangle")
local player = { x = startPoint.x, y = startPoint.y }

local function atFinish()
    return player.x >= finish.x and player.x < finish.x + finish.width
       and player.y >= finish.y and player.y < finish.y + finish.height
end

function render()
    draw.tilemap(map, 48, 72, { scale = placement.scale })
    draw.rect(finish.x, finish.y, finish.width, finish.height, "#28ab80")
    draw.circle(player.x, player.y, 8, "#ff9d42")
    if atFinish() then draw.text("Docked", 48, 24) end
end
```

**Isometric, staggered and hexagonal maps** load the same way, with every setting of Tiled: stagger axis and index, side
length, tiles taller than their cell, tile offsets, flips and the turns of hexagonal tiles, infinite maps, animated tiles.
Tiles are drawn from the back to the front, so a tall wall covers what stands behind it. Everything that takes a cell
works on each of them:

```lua
local map = Tilemap.load("maps/battle.tmj")
local place = { origin = {40, 60}, scale = 2 }
local unit = { column = 3, row = 4 }

function render()
    draw.tilemap(map, 40, 60, { scale = 2 })
    for _, cell in map:reachable(unit.column, unit.row, 4, { cost = { [7] = 2 }, blocked = { 9 } }) do
        draw.polygon(map:cell_corners(cell.column, cell.row, place), "#ffffff30")
    end
    local mx, my = screen.mouse()
    local column, row = map:cell((mx - 40) / 2, (my - 60) / 2)
    for _, cell in map:path(unit.column, unit.row, column, row) or {} do
        local x, y = map:cell_center(cell.column, cell.row, place)
        draw.circle(x, y, 5, "#ffd23f")
    end
end
```

- `map.orientation`, `map.stagger_axis`, `map.stagger_index`, `map.side_length`, `map.tile_width` and `map.tile_height`
  describe the grid. `map:cell(x, y)` finds the cell at a point of the map; `map:cell_center` and `map:cell_corners` go
  back, in map pixels or, with the same `{ origin, scale }` as object queries, on the screen.
- `map:neighbors(column, row, { diagonal })`, `map:distance`, `map:line`, `map:range(column, row, steps)` and
  `map:find(tile, layer?)` answer with lists of `{ column, row }`.
- `map:path(column, row, to_column, to_row, opts?)` returns the cells of the cheapest way and its cost, or nil.
  `map:reachable(column, row, cost, opts?)` returns all cells in reach with their `cost`. Options: `layer`, `blocked` (tile
  IDs), `solid = false` to walk through walls, `cost` (by tile ID), `diagonal`, `max_cost`, `max_cells`.
- `map:animate(tile, { 5, 6, 7 }, 0.2)` plays pictures in place of a tile; animations made in Tiled play by themselves.
- `map:collide2d` bakes diamonds and hexagons as polygons, and `map:move` slides a box along their slanted sides.
- In code: `Tilemap.new({ texture = "hex.png", orientation = "hexagonal", tile = {56, 64}, side_length = 32, art = {56, 80},
  columns = 9, data = {...} })`. `art` is the size of one picture when it is not that of the cell.
- `map.object_layers` lists full paths; `map.layers` still lists only tile layers. `map:objects("Port/Route")`
  returns fresh snapshots in source order, including hidden entries (`visible = false`). `map:object(layer, nameOrId)`
  also accepts a numeric Tiled ID. A missing object returns `nil`; an unknown layer or ambiguous match raises an error.
- Coordinates are pixels, not one-based cells: `origin + (position + inherited offsets) * scale`. Default origin is
  `{0, 0}`, default scale is 1. Rectangles start at the top left; `points` holds their
  corners, which form a diamond on an isometric map. Camera and parallax do not affect these queries.
  Rotated shapes, ellipses, paths, text, templates and tile objects are skipped. A map containing only object layers
  needs no tileset; a blank starter grid with no tileset is ignored.
- `entry.type` uses the Tiled class or legacy type. `entry.properties` maps custom names to plain JSON values,
  including nested class data. File paths stay strings and object references stay IDs. Queries allow up to 16 levels
  of nested containers and 65,536 objects and property values combined.

- `Tilemap.new({ texture = "tiles.png", tile = 16, columns = 3, data = { 1, 1, 0 }, solid = { 1 } })` builds a grid in
  code. Use `layers = { { name = "ground", data = {...} }, { name = "walls", data = {...} } }` for ordered layers.
- `draw.tilemap(map, x, y, { scale, layer, color, filter })` draws the visible tiles in map order. Each tileset can have its
  own tile size, margin, spacing and artwork offset. Group layers pass their offset, visibility, tint, opacity and
  parallax to their children. Pass a `group/layer` name to draw or edit just that layer.
- To paint spawn points or pickups, set the Tiled boolean property `spark.markers = true` on a tile layer or
  group. Its cells are editable and `map:get` still reads them. They don't appear in an ordinary `draw.tilemap`
  or contribute to `map:solid`, `map:move` or an unfiltered `map:collide2d`. Selecting the layer explicitly still
  lets you draw its icons or bake its solid cells as sensors.
- `map:get(column, row, layer?)`, `map:set(column, row, tile, layer?)` and `map:cell(x, y)` use one-based cell coordinates:
  a Tiled cell at `(-2, -1)` is `(-1, 0)` in Spark. `0` is empty; tile IDs start at 1 and retain gaps between sets.
  On infinite maps, `map.width` and `map.height` describe the loaded chunk span, not a limit on where you can place tiles.
- `map:autotile(column, row, connected, variants, layer?)` recomputes the cell and those around it in one operation.
  `connected` lists IDs in the same family. `variants[mask]` selects the new ID. Bits from 0 to 7 stand for N, E, S, W,
  NE, SE, SW, NW. North is the upper right side of an isometric or staggered cell; hexagons have 6 bits (0 to 63), clockwise
  from the top. If a needed rule is missing, none of the cells change.
- `map:solid(column, row)` tests the cell across layers. Mark a tile with the Tiled boolean property `solid = true` or use
  `map:set_solid(tile, true)`. `local x, y, hit = map:move(x, y, w, h, dx, dy)` moves an axis-aligned box from its top-left
  corner in map pixels (`hit.down` means it hit a floor). Movement uses layer offsets and full solid cells; the camera,
  parallax and a tileset's artwork offsets do not move the collision grid. A move of thousands of tiles is an error.
- `map:collide2d(object, opts?)` bakes the solid cells into a static `body2d` on `object`, merging adjacent cells.
  It returns the number of shapes; zero removes the old XY body. Use an empty object at the map's draw origin and
  the same positive `scale` as `draw.tilemap`. `layer` limits baking to one named tile layer (by default all non-marker
  layers, including hidden ones); `collision_layer`, `sensor`, and `friction` apply to the whole body. Bake again after
  edits to cells or solid flags. An object with a 3D body is rejected without changing it.

## UI widgets (ui)

Immediate-mode widgets on the UI layer, in the same virtual pixels as `draw` (top-left origin). Call them every
frame from `render()` (or `update()`); they draw themselves and return the result right away. Interactive widgets take
an **id** first: any string or integer that stays the same every frame (a click is a press and a release in
different frames).

```lua
local volume, music = 0.5, true
function render()
    ui.panel(10, 10, 240, 150)
    if ui.button("play", 20, 20, 220, 36, "Play") then start_game() end
    volume = ui.slider("volume", 20, 70, 220, 16, volume, 0, 1)
    music = ui.checkbox("music", 20, 100, 20, music)
    ui.label(50, 102, "Music")
    ui.progress(20, 135, 220, 10, hp / max_hp, "#e04040")
end
function update(dt)
    if input.mouse_pressed("left") and not ui.hovered() then shoot() end   -- clicks on the UI don't shoot
end
```

- `ui.button(id, x, y, w, h, text)` -> true on the frame it is clicked (pressed and released over it)
- `ui.slider(id, x, y, w, h, value, min = 0, max = 1)` -> the value (changed while dragged)
- `ui.checkbox(id, x, y, size, checked)` -> the state (flipped when clicked)
- `ui.panel(x, y, w, h, color?, border_color?)` -> true when the mouse is over it
- `ui.label(x, y, text, size = 16, color = white)` - text, top-left at x, y
- `ui.image(x, y, w, h, texture)` - Texture or image path, stretched over the rect
- `ui.progress(x, y, w, h, t, color?)` - bar filled to t (0..1)
- `name, done = ui.text_field(id, x, y, w, h, name, { hint = "Name", max = 20 })` - one line of text; click to type,
  `done` is true on the frame Enter is pressed. Escape leaves it. While `ui.focused()` the game should ignore its own keys.
- `ui.scroll(id, x, y, w, h, content_height, function(top) ... end)` - draws what the function draws, cut to the rectangle;
  place things from `top` down, the wheel scrolls
- `ui.split(x, y, w, h, "column" | "row", { 40, "*", "2*" }, gap = 0)` -> cells `{ x, y, w, h }`: pixels, or shares of the rest
- Flex rows and columns (grow, shrink, basis, gap, padding, alignment, wrapping): see [UI layout](#ui-layout-uiflex).
- `ui.navigation(true)`: arrows, Tab, d-pad and left stick move the focus between buttons, checkboxes, sliders and text
  fields; Enter / pad A presses it, Shift + left / right moves a slider. `ui.focus(id)` sets it, `ui.focused(id?)` asks. Off by default.
- `ui.hovered()` -> true when the mouse is over UI drawn this or the previous frame
- Widgets never change `draw.layer` or the draw transform. Only the left mouse button interacts.

### Moving, dragging, hints

```lua
local slots = { "sword", "apple", nil, nil }
function render()
    for i = 1, 4 do
        local x = 20 + (i - 1) * 70
        local lit = ui.animate(`slot {i}`, if ui.dragging() then 1 else 0, 0.2)   -- goes there smoothly
        draw.rect(x, 20, 64, 64, Color.rgb(0.1, 0.1 + lit * 0.1, 0.2), { radius = 8 })
        local dropped = ui.drop(`to {i}`, x, 20, 64, 64)
        if dropped then slots[dropped], slots[i] = slots[i], slots[dropped] end
        local item = slots[i]
        if item then
            ui.label(x + 8, 40, item)
            ui.drag(`from {i}`, x, 20, 64, 64, i, function(px, py) ui.label(px + 8, py + 20, item) end)
            ui.tooltip(x, 20, 64, 64, `A {item}`)
        end
    end
end
```

- `ui.drag(id, x, y, w, h, payload, preview?)` -> `"click"`, `"start"`, `"drag"`, `"drop"` or nil. With `ui.navigation(true)` the accept
  button picks up and puts down. Escape and `ui.cancel_drag()` let go.
- `ui.drop(id, x, y, w, h, accepts?)` -> what was dropped, what hangs over it. `ui.dragging()` -> the payload in the air.

### Interfaces in files

A `*.ui.toml` file holds the tree of `ui.mount` and its styles. Spark Editor opens it as a picture: elements are added, moved and styled
with the mouse, drawn by the game's own code.

```toml
# hud.ui.toml
size = [1280, 720]

[styles.card]
background = "#141824d0"
radius = 12
blur = 12

[root]
kind = "overlay"

[[root.children]]
kind = "label"
id = "score"
text = "0"
text_align = "center"
text_valign = "middle"
style = { name = "card", text_size = 28 }
anchor = { x0 = 0.5, y0 = 0, x1 = 0.5, y1 = 0, left = -80, right = -80, top = 16, bottom = -64 }
```

```text
ui.mount("hud", "hud.ui.toml")
ui.view_set("hud", "score", { text = tostring(score), visible = playing })
for _, e in ui.view("hud", 0, 0, screen.width, screen.height) do print(e.id, e.kind, e.value) end
```

`anchor` holds an element to parts of its parent: `x0 y0 x1 y1` are fractions of it, `left top right bottom` pixels inwards from there. A
file that is saved while the game runs shows at once; what the player entered stays.

### An interface in the world

```lua
local target = Texture.target(512, 320)
local monitor, on = nil, false
function start()
    monitor = spawn(Mesh.quad(1.6, 1), Material.texture(target):with_unlit(), { position = vec3(0, 1.5, 0) })
    camera.position = vec3(0, 1.5, 2)
    camera:look_at(monitor.position)
end
function render()
    ui.surface(target, { object = monitor, reach = 4 }, function()
        if ui.button("lamp", 156, 130, 200, 60, if on then "Off" else "On") then on = not on end
    end)
end
```

The widgets work through the mouse, or through the middle of the view while the mouse is locked. Something in the way or a menu over
the world stops it. `screen.width`, `screen.height` and `screen.mouse()` inside are those of the surface.

### Named styles

A node's `style` is a style name or a table of fields, and `ui.define_style` names a set of fields once so a node or a
whole `ui.with_style` block uses them instead of repeating them. `extends` starts from another named style.

```lua
ui.define_style("menu", { background = "#1e2430", text = "#e6edf2", text_size = 18, pad = 10, gap = 6 })
ui.define_style("primary", { extends = "menu", background = "#2f6fdb", text = "#ffffff" })
ui.mount("menu", { kind = "column", style = "menu", children = {
    { kind = "label", text = "Options" },
    { kind = "button", id = "go", style = { name = "primary", pad = 6 }, text = "Go" },
} })
```

A field resolves lowest first: (1) the theme from `ui.theme`, (2) the named style chain, `extends` root first and the
style itself last, (3) what the parent node hands down - text colour and text size only, (4) the node's own inline
fields or the scope `ui.push_style` / `ui.with_style` opened. `pad` and `gap` are per-node layout values and are never
inherited. `ui.style(name)` returns the resolved fields (colours as `"#rrggbbaa"`), `ui.style_fields(name)` only the ones
the chain sets, `ui.styles()` the sorted names. An unknown name is the coded error `ui.style.unknown_style` naming the
styles that do exist; `ui.mount` raises it while the tree is mounted, so a typo never draws.

Looks of a style: `hover`, `pressed`, `radius`, `border_width`, `gradient`, `shadow`, `blur`, `image` with `image_border` (a frame picture),
`outline`, `glow` of the text, and `transition`: the seconds a change of color takes. `ui.theme({ radius = 6, transition = 0.12 })` does it for
every widget.

### Focus order

Enable `ui.navigation(true)` for focus navigation. With `ui.initial_focus(true)`, focus starts at the first eligible
widget in drawing order. `ui.focus_skip(id)` leaves a widget out of that order, and `ui.focus_first()` jumps to its start. A direction key
picks the nearest widget ahead along that axis, counting sideways distance three times, and ties by drawing order; with
nothing ahead it wraps to the farthest widget behind, nearest sideways first. Tab and Shift + Tab walk drawing order and
wrap. The d-pad and a left-stick push are the same steps as the arrow keys, and the stick moves once per push.

## UI layout (ui.flex)

`ui.flex(x, y, w, h, options)` returns one `{ x, y, w, h }` per item in `options.items`, in order: the flex layout of
a row or a column, with growth, shrink, limits, alignment and wrapping. Every size is in virtual pixels (the same
space as `ui.split`). `options` keys:

- `direction` = `"row"` (default) lays items left to right; `"column"` lays them top to bottom.
- `gap` = 0: space between items, and between wrapped lines, in virtual pixels.
- `padding` = 0: space between the rectangle's edge and the content, in virtual pixels; one number for all four sides.
- `align` = `"stretch"`: where items sit on the **cross axis** (top/bottom in a row, left/right in a column);
  `"start"`, `"center"`, `"end"` or `"stretch"` (fills the line).
- `justify` = `"start"`: where the items sit as a group on the **main axis**; `"start"`, `"center"` or `"end"`.
- `wrap` = false: start a new line when the items do not fit. With no explicit `cross` on the items, the container's
  cross axis is divided evenly between the lines.
- `items` (required, at least one), each `{ basis = 0, grow = 0, shrink = 1, min_size = 0, max_size = no limit, cross = nil }`:
  `grow` and `shrink` are **unitless weights** (2 takes twice the free space, or gives up twice the overflow, of 1);
  `basis`, `min_size`, `max_size` and `cross` are **virtual pixels**. `basis` is the main-axis size before growing
  and shrinking, and also takes `"*"` / `"2*"` as a share weight (basis 0, grow 1 / 2; an explicit `grow` overrides
  the share weight), exactly like a `ui.split` size. `cross = nil` fills the line. The limits are called `min_size` /
  `max_size` (not `min` / `max`), because a slider node uses `min` / `max` for its range.

```lua
-- menu row: File and Edit start at 80 px and grow by one share, Help by two; 8 px gaps
local file, edit, help = table.unpack(ui.flex(16, 16, 480, 32, { gap = 8, items = {
    { basis = 80, grow = 1 }, { basis = 80, grow = 1 }, { grow = 2 },
} }))
ui.button("file", file.x, file.y, file.w, file.h, "File")
ui.button("edit", edit.x, edit.y, edit.w, edit.h, "Edit")
ui.button("help", help.x, help.y, help.w, help.h, "Help")

-- padded column: 40 px rows with 6 px gaps do not fit 140 px, so it wraps into a second column
local rows = ui.flex(16, 160, 240, 140, { direction = "column", padding = 12, gap = 6, wrap = true, items = {
    { basis = 40 }, { basis = 40 }, { basis = 40 }, { basis = 40 },
} })
for i, r in rows do ui.button("menu" .. i, r.x, r.y, r.w, r.h, "Item " .. i) end
```

## Retained view layout

A `row` or `column` container of a retained view lays its children out with the same solver as `ui.flex` when its
style sets `align`, `justify` or `wrap`, or when any child sets `grow`, `shrink`, `basis`, `min_size`, `max_size`
or `cross`. `pad` and `gap` keep their meaning, in virtual pixels. On a child, `grow` and `shrink` are unitless
weights, `basis` is a number of virtual pixels or `"*"` / `"2*"` shares, `min_size` / `max_size` are main-axis
limits in virtual pixels, and `cross` is the cross-axis size in virtual pixels (omitted: fill the line). A child
with no `basis` inherits its `size`: a number becomes the basis in pixels, `"*"` / `"2*"` becomes basis 0 with
grow 1 / 2, and a child with neither a `size` nor a `grow` takes one share, the same as `"*"` under `ui.split` —
so adding an `align` key to an existing row never collapses its unsized buttons. A row or column with none of those
keys keeps the old `ui.split` behavior exactly. `min` and `max` on a `slider` node still mean its value range;
that is why the flex limits are called `min_size` / `max_size`.

```lua
ui.mount("menu", {
    kind = "row", style = { gap = 8, align = "center" },
    children = {
        { kind = "label", text = "File", basis = 64, cross = 24 },
        { kind = "button", id = "save", text = "Save", grow = 1 },
    },
})
```
## Input and time

- `input.down(key)`, `input.pressed(key)` (this frame), `input.released(key)`
- `input.repeated(key)` - went down **or auto-repeated** this frame (key held, OS repeat rate): menus, text fields, held Backspace
- `input.text()` -> string typed this frame (keyboard layout and IME aware: `"A"` with shift, `"ё"`, `"日本"`; no control
  characters - check `"enter"` / `"backspace"` with `input.pressed` / `input.repeated`). `""` when nothing was typed.
  ```lua
  name ..= input.text()
  if input.repeated("backspace") and #name > 0 then name = string.sub(name, 1, utf8.offset(name, -1) - 1) end
  ```
- keys (physical positions, US layout names; work the same on every OS):
  - letters / digits: `"a"`..`"z"`, `"0"`..`"9"`
  - `space enter escape tab backspace left right up down`
  - modifiers: `shift ctrl alt super` (either side) or `lshift rshift lctrl rctrl lalt ralt lsuper rsuper`
    (`super` = Windows key / Cmd on macOS; aliases `meta cmd win`)
  - punctuation: `minus equal bracketleft bracketright backslash semicolon quote comma period slash backquote`
    (or the character itself: `"-" "=" "[" "]" "\\" ";" "'" "," "." "/" "`"`)
  - `insert delete home end pageup pagedown capslock numlock scrolllock printscreen pause menu`
    (aliases `ins del pgup pgdn`)
  - numpad: `numpad0`..`numpad9`, `numpad_add numpad_subtract numpad_multiply numpad_divide numpad_decimal`
    (numpad Enter is `enter`)
  - `f1`..`f24`; `esc`, `return` also work. An unknown name is an error that lists every key.
- `input.mouse_down(btn="left")`, `input.mouse_pressed(btn)`, `input.mouse_released(btn)`;
  buttons `left right middle back forward` (side buttons 4 / 5; aliases `mouse4 mouse5`)
- `input.mouse()` -> x, y in pixels; `input.mouse_delta()` -> dx, dy; `input.wheel()` -> number
- `input.lock_mouse(on=true)` - hide and capture the cursor for FPS mouse look (`mouse_delta` = raw motion); released automatically when the window loses focus, re-locked on focus. `input.mouse_locked()` -> bool. Typical: lock on click, unlock on Escape.
- Gamepads (XInput / DirectInput / SDL mappings, hot-plug). `pad` = 1-based pad number; omit it to accept any pad.
  - `input.pad_down(button, pad?)`, `input.pad_pressed(button, pad?)`, `input.pad_released(button, pad?)`
  - buttons (Xbox names; PlayStation: a = cross, b = circle, x = square, y = triangle):
    `a b x y lb rb lt rt back start lstick rstick up down left right` (d-pad = `up down left right`)
  - `input.pad_axis(axis, pad?)` -> number; axes `left_x left_y right_x right_y` (-1..1, up = +1, dead zone applied),
    `lt rt` (0..1). `input.pad_stick("left"|"right", pad?)` -> x, y
  - `input.pads()` -> number connected, `input.pad_name(pad=1)` -> string or nil
  - `input.rumble(low, high, seconds, pad?)`: vibration, 0..1 for the heavy and the light motor; `input.rumble(0)` stops it
  - `input.motion(pad?)`: motion sensors (DualShock 4 and DualSense, by cable or Bluetooth; `nil` for other pads): `gyro` in
    radians per second, `acceleration` in g, `down` = where the ground is. Aiming with the pad:
    `local m = input.motion() if m then yaw += m.gyro.y * time.dt pitch += m.gyro.x * time.dt end`. Steering with it:
    `math.atan2(m.down.x, -m.down.y)` is how far it is rolled (right = positive). The first call turns the sensors on, and drift is removed
    while the pad lies still. Not in the browser. On Linux the player needs access to the `hidraw` devices (Steam sets that up)
- `input.any_pressed()` -> any key, mouse button or pad button this frame ("press any key")
- `time.dt`, `time.elapsed` (seconds), `time.frame`, `time.fps`, `time.unscaled_dt`, `time.unscaled_elapsed`
- `time.scale` (read/write: 1 normal, 0.5 slow motion, 0 pause), `time.fixed_dt` (read/write, default 1/60). Presses made during a
  pause are seen by `update`, never by `fixed_update` after it

### Actions (rebindable input)

Use WASD or the left stick to move the sphere. Hold the left mouse button to go faster.
Press Space or the gamepad's A button to return to the center.

In strict Luau, give the bindings table a type before passing it to `input.bind`.
This lets actions with a single binding and actions with a list share the same table.

```luau
--!strict
local controls: {[string]: string | {string}} = {
    reset = { "space", "pad:a" }, boost = "mouse:left",
    left = { "a", "pad:left_x-" }, right = { "d", "pad:left_x+" },
    down = { "s", "pad:left_y-" }, up = { "w", "pad:left_y+" },
}
local hero: Object

function start()
    input.bind(controls)
    hero = spawn(Mesh.sphere(0.35), "#74e9cf", { name = "Hero" })
    camera.position = vec3(0, 5, 8)
    camera:look_at(hero.position)
end

function update(dt: number)
    local move = input.vector("left", "right", "down", "up")
    local speed = if input.action("boost") then 8 else 4
    hero.x = math.clamp(hero.x + move.x * speed * dt, -3, 3)
    hero.z = math.clamp(hero.z - move.y * speed * dt, -3, 3) -- forward is -Z
    if input.action_pressed("reset") then hero.position = vec3(0, 0, 0) end
end
```

- Bindings: a key name, `mouse:left`, `pad:a` (any pad), `pad:left_x+` / `pad:left_x-` (half of an axis; down from 0.5 on), and several
  at once: `ctrl+s`, `pad:lb+pad:a`
- `input.held(a)` -> seconds it has been held; `input.held(a, 0.6)` -> true in the frame the press gets that long; `input.tapped(a)` -> let go
  after a short press
- Action sets: `input.action_set("menu", { confirm = "enter" })`, `input.use_sets("menu")`. An action of a set that is off is up; the key that
  turned a set on counts there only after it was let go.
- Combos: `input.combo("hadouken", { "down", "right", "punch" }, 0.3)`, then `if input.combo("hadouken") then ... end`
- `input.bind(action, binding_or_list)` / `input.bind({ action = bindings, ... })` replace the bindings; `input.bindings(action?)` reads them
- `input.action(a)`, `input.action_pressed(a)`, `input.action_released(a)` (also correct in `fixed_update`), `input.strength(a)` 0..1,
  `input.axis(minus, plus)` -1..1, `input.vector(left, right, down, up)` -> vector with `x`, `y` and length at most 1.
  A key counts 1, a stick binding its analog value. An unknown action is an error.
- `input.dead_zone(value)` sets a radial dead zone for the sticks, 0..0.95 (default 0.15): inside it an axis is 0, and the
  remaining travel is rescaled to 0..1, so the output has no jump at the edge.
- Controls menu: `local b = input.captured()` is what was pressed this frame (`"k"`, `"pad:x"`, nil), bind it and keep it
  with `save.set("controls", input.save_bindings())`; at start `local c = save.get("controls") if c then input.load_bindings(c) end`.
  `save_bindings()` returns plain data (`{ jump = { "space" } }`); `load_bindings(t)` checks it first (an unknown binding is an
  error naming the action and the text) and replaces every action.
- `restart()` and hot reload forget the actions: bind them in `start()`.

## Type checking

Every game gets `docs/spark.d.luau`: type definitions of this whole API for [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp)
(written by `spark new` / `spark docs`, matching the engine version). With it the editor completes `input.`, `draw.`,
object fields and key names, and underlines wrong names and arguments while you type.

- VS Code: install the "Luau Language Server" extension. `spark new` / `spark docs` also write (only if missing)
  `.vscode/settings.json` (`"luau-lsp.types.definitionFiles": { "@spark": "docs/spark.d.luau" }`, standard platform,
  requires relative to the file) and `.luaurc` (`nonstrict` mode, alias `@game` = the game folder).
  Other editors: pass the same definitions file to luau-lsp (`luau-lsp analyze --definitions=@spark=docs/spark.d.luau main.luau src/*.luau`).
- Types: `Object`, `Color`, `Mesh`, `Texture`, `Material`, `Model`, `Shader`, `Font`, `Timer`, `Task`, `Listener`,
  `Tween`, `Sound`, `Bus`, `Camera`, and the option aliases `Key`, `MouseButton`, `PadButton`, `ColorLike`,
  `SpawnProps`, `BodySpec`, `ParticleSpec`, ... (`local enemies: { Object } = {}`, `local key: Key = "space"`).
  Key names are a literal type: for a key held in a `string` variable use `key :: Key`.
- Use `spark api show SpawnProps.body` for one option, or `spark api show SpawnProps` for the whole record.
  `spark api show Object:rotate_x` and `spark api show Object.rotate_x` both find the instance method.
  `spark api show Model` lists both constructors and instance members.
- Add `--!strict` at the top of a file for full type checking of that file.
- `spark check . --types` uses the game's **local** definitions. If they differ from the installed engine's API,
  `check` adds a note and `spark doctor .` warns. A passing check still applies to that local copy.
  Neither command overwrites it.
- Back up the game, including `docs/spark.d.luau`. Before replacing that file, use the **new** CLI in the game
  folder to run `spark api compat docs/spark.d.luau`. Exit 1 means a breaking declaration or a change to review.
  Exit 2 means the comparison could not run. Exit 0 does not check the game's types or runtime behavior.
- After reviewing the result, run `spark docs .` to replace the bundled definitions. Adapt the code, run
  `spark check . --types` and play the affected scenes before updating `spark` in `game.toml`. If the game never
  had a definitions file, skip the comparison, not the type check or gameplay check.
- A field typed `number?` can return `nil`. For example, `obj.mass` is absent both without a body and with automatic
  mass. Guard the read (`local m = obj.mass; if m ~= nil then print(m) end`). Use
  `local m: number = assert(obj.mass)` only if the game requires an explicit mass. A point light has neither
  `angle` nor `softness`; these are spot-light properties.

When migrating strict scripts from early 1.0 previews:

- If Luau reports a **missing optional field** on an explicitly typed options table, update its annotation to
  match the current signature. For `obj:play_layer` add `fade: number?, order: number?`; for `nav.go` add
  `max_speed: number?, avoidance_priority: number?`. Each `obj:animation_events` marker now includes
  `payload: ({ [string]: number | string | boolean | vector })?`. You need not supply values for these fields.
- For a conditional body, use `if enabled then obj:add_body() end`, or set `SpawnProps.body` to `true` when
  enabled and leave the key out otherwise. Use `obj:remove_body()` for an existing body.
- `SpawnProps.data` accepts several input shapes. Keep a typed array in its own local if you need to reuse it;
  read `obj.data` through `x`, `y`, `z`, `w`. Use `LightOptions` inside `SpawnProps.light`, with position,
  rotation, parent and name on the object, rather than passing a standalone `LightSpec`.
- `UiViewNode.style` also accepts a style name. Check `type(style) == "table"` before accessing its fields.
  `save.delete(key)` now returns whether the key existed; calls that ignore the result still work.

What static checking does **not** cover:

- It runs only with `--types` (or the editor's luau-lsp); `spark check` alone compiles and runs the game but does not
  type-check it.
- Values computed at runtime (save data, a table read from a file, a config chosen by the player) are checked only at
  the type of their container, not at the value they will hold. Validate them in code.
- Dynamic access is invisible: `obj[name]`, `t[key]`, `loadstring` and a function called by a string name are not
  resolved. Prefer a literal field or an explicit branch.
- Event names and widget ids are strings. A misspelled `"colision"` or a changed `ui.button` id is found by running
  the game (`spark check`, `spark test`), not by the analyzer.
- The analyzer sees the API of this engine version, not the state of your scene: a script that is never required, a
  branch no frame reaches, a missing asset and a wrong physics setup need a scenario that reaches them.

`spark check` finds errors at runtime, without a window or GPU (CI, AI agents):

```
spark check path/to/game [--frames N] [--seed N] [--json] [--types]
spark bake-gi path/to/game --out assets/rooms.sparkgi [--room 1..4] [--frames N] [--json] # GPU-free; 0 frames means start() only
spark bake-light path/to/game --out assets/level.sparklight [--texels N] [--rays N] [--bounces N] [--frames N] [--json]
```

1. compiles **every** `.luau` file of the game (syntax errors also in modules nothing requires yet) and checks every
   `.wgsl` shader, `.png` / `.jpg` image and `.gltf` / `.glb` model in the folder, even those no script loads;
2. runs `main.luau` headless for N frames (default 60): `start()`, `update`, `fixed_update`, `render`, timers, tasks,
   physics and every required module. No audio, no rendering.

Prints `file:line: message` per error and exits with code 1 (0 = ok). `--json` prints one line:

```json
{"ok":false,"errors":[{"file":"src/player.luau","line":12,"message":"attempt to index nil with 'x'"}],"profile":"frames","requested_frames":60,"frames":4,"objects":17,"files":5,"types":null,"notes":[],"seed":0}
```

`profile` says how far the check got: `static` (a static check failed, the game never started), `startup`
(`start()` ran but no frame ran) or `frames` (at least one frame ran). `requested_frames` is the number asked
for and `frames` the number that ran. `seed` is the `math.random` seed the run used (`--seed`, 0 by default), so a
report can be replayed. A zero-frame check (`--frames 0`) proves startup only: `update`,
`fixed_update`, `render`, timers and input-driven code are not exercised, and the report says
`profile: "startup"` with a note.

`--types` also runs luau-lsp with `docs/spark.d.luau` and reports its type errors the same way: unknown globals,
misspelled fields, wrong argument types, a `string` passed where a `Key` is expected. For a type mismatch,
`expected` and `actual` describe the outer types; `message` keeps the nested causes, including missing fields.
The report names what ran:

```json
{"types":{"requested":true,"ran":true,"tool":"luau-lsp","version":"1.70.1","files":5}}
```

Without `--types` the field is `null`. Without luau-lsp it is an error, not a note: nothing was type-checked,
so a green check never hides a missing analyzer. The release gate downloads the pinned luau-lsp (version and
checksum in the offline qualification kit) with `python tools/release.py --install-tools`, so a clean checkout and a
clean game receive the same diagnostics. `spark doctor` reports the analyzer on PATH.

`line` is `null` when the error has no location (e.g. a `game.toml` mistake). Input is empty during the check:
code behind `input.pressed(...)` only runs in a real session (`spark . --headless` with a script that drives it, or a window).
For that use scenario tests:

## Pictures and inspection

```
spark screenshot path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--out FILE] [--json]
spark inspect path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--screenshot FILE] [--json]
```

Both run headless, with the same `--seed` and scripted `--input` file (one event per line, see `spark . --help`), so
the same command gives the same frame. `spark screenshot` renders N frames and writes the last one; `spark inspect`
dumps the scene after N frames and may save that same frame with `--screenshot`. In JSON both report the run they
made:

```json
{"command":"inspect","ok":true,"requested_frames":5,"frames":5,"object_count":2,"run":{"seed":7,"frame":5,"viewport":[320,180],"input":null},"screenshot":{"path":".../shot.png","width":320,"height":180},"scene":{...}}
```

`run.frame` is the frame that was inspected, not the one requested (`--frames 0` is a startup snapshot); `screenshot`
is absent unless asked for. `--frames 0 --screenshot` is a usage error: before a frame ran there is no picture.

In the MCP server, `spark_inspect` with `screenshot: true` returns the scene and the PNG of one run, and a tool that
runs a long headless job (check, screenshot, inspect) no longer delays the answers to other requests.

## Benchmarks and render counters (spark bench, spark report)

```
spark bench path/to/game [--frames N] [--size WxH] [--json]     # draw every frame, report frame times
spark report path/to/game [--frames N] [--size WxH] [--json]    # one run: profile, bench, render and scene
```

`spark bench` runs the game headless, draws every frame and reports `update_ms`, `record_ms`, `gpu_ms` and `frame_ms`
(`p50`, `p95`, `p99`, `max`), `all_frame_ms`, `frames_over_60hz_budget`, the loaded resources and the render counters of the
last frame. `frame_ms` leaves out the first frames (a tenth, at least five: shaders and textures load then);
`all_frame_ms` covers every frame, so its `max` is usually the higher of the two and is not the steady-state cost.
`spark report` returns those same numbers under `bench` and `render`, with the scene of the same frames.
`gpu_ms` is wall time from submission to completion, not a hardware timestamp. `warmup_frames` gives the excluded count;
`steady_frames_over_60hz_budget` excludes those frames, while `frames_over_60hz_budget` includes them.
`warmup_frame_ms` measures only the excluded draws (null if none). `draw_samples.first`, `.worst` and
`.worst_steady` each preserve one actual draw: its one-based `draw` in the capture, `warmup` flag,
`frame_ms`, `update_ms`, `record_ms` and `submit_wait_ms`. Ties select the earliest draw; no draw means null.
These timings exclude process startup. `bench.resources.gpu_profile` identifies the renderer's desktop or
limited path, not the debug/release build or a user-selected graphics preset.
`bench.timing_mode` is `offscreen_cpu_submit_wait`, not presented FPS. `bench.adapter` separates the device name,
backend, type and driver so a fallback device cannot be mistaken for another run's hardware.
`bench.resources.wgpu_allocator` is a single snapshot after the last frame: live `allocated_bytes` and block
`reserved_bytes`, or `null` if unsupported. Neither is peak VRAM. They may include host-visible memory and overlap
the mesh, texture, particle and `bench.scene_residency` buffer counts. Do not sum those fields. The four
`*_upload_bytes` fields of `scene_residency` count CPU writes on the last draw, not GPU-internal copies.
`bench.diffuse_gi` and `render.diffuse_gi` describe the last draw: active volumes and probes, live
traces, remaining live work, request attempts, streamed cells and atlas upload bytes. Normal updates
write only changed 40,960-byte pages. A layout repack can write the entire 1,310,720-byte atlas.
`bench.gi_budget` compares the run's peaks (including startup) to the per-frame trace, request and
streamed-cell limits. Its `cpu_ms` measures frame-thread GI preparation and upload enqueue time
within `record_ms`, not disk worker or GPU time. Only active draws after warmup count; with no such
samples the distribution is null. The atlas byte count excludes the small box uniform.
`bench.probe_refresh` counts submitted, completed, stale, failed and blocking captures and reports whether one is still
pending. Only successful asynchronous refreshes started after warmup contribute to `latency_ms` and `latency_frames`
(capture start to publication). The latest 1024 completions are retained. Check `samples` and `truncated`;
both distributions are null without samples, not a measurement of zero latency.
`bench.stream` is what `world.stream` did during the run (`cells_loaded`, `loads`, `unloads`, `errors`,
`max_cells_per_frame`); `active` is false and every count is 0 when the game streamed no world.

The 3D pass and the 2D canvas are counted separately, so neither kind of game looks empty:

| field | what it counts |
|---|---|
| `draw_calls` | 3D color-pass batches (one per shader, material and blend run) |
| `instances` | objects the 3D color pass drew; `occluded` and `culled` are the ones culling removed |
| `gpu_culled` / `gpu_visible` | what the GPU cull pass itself rejected and kept (one frame old); 0 when the device runs the CPU path |
| `triangles` | triangles the 3D color pass submitted |
| `canvas_draw_calls` | 2D canvas batches, both layers: one per run of vertices that share a texture and filter |
| `canvas_quads` | 2D canvas quads, both layers, six vertices each: a shape, a sprite and one glyph are one; a circle's fan counts one per six vertices |

A game that draws only `draw.rect`, `draw.circle`, `draw.sprite` or `draw.text` reports 0 for `draw_calls`,
`instances` and `triangles` (it has no 3D objects) and its real work in `canvas_draw_calls` / `canvas_quads`. The
same fields appear under `scene.render` from `spark inspect --json` and in the MCP tools `spark_bench`,
`spark_report` and `spark_inspect`.

## Snapshots: save a frame, restore it (spark state-diff --restore)

```
spark path/to/game --headless --frames 120 --snapshot-ring 4 --snapshot-out frame-120.snap
spark state-diff --restore frame-120.snap --game path/to/game [--expect sha256:...] [--json]
spark state-diff --restore frame-120.snap [--json]
```

A snapshot is the simulation state of one frame: every object (name, node id, transform, bounds, tags, mesh and
material handles, body, light, particles, animator), the camera and lighting of the scene, the physics settings and
the clock. It is not the world's assets, the sound mixer, the GPU or the Luau VM: restoring rewinds the state a game
reads through `spark inspect`, not the variables a script holds. `--snapshot-ring N` keeps the state of the last N
frames (default 8) and evicts the oldest first; `--snapshot-out PATH` writes the newest one at exit, which is "the
state at the last frame of this run". The size limit is 8 MiB including the header. If the file or its decoded
state exceeds the limit, `--snapshot-out` fails with `SPK-1405` and leaves the previous file intact.
One snapshot of the 5000-instance reference scene is about 1.0 MiB and takes about 6 ms to restore.

The writer uses the oldest format that can preserve the state: v1 for ordinary scenes, v2 for authored terrain,
v3 for animation layers, v4 for independent fabric colors or maps, and v5 for a non-identity fabric UV transform.
A scene using several features needs the highest of their versions. This build reads v1–v5 from the same
engine version. Older builds reject newer formats with `SPK-1404` instead of dropping fields. A different
engine version also gives `SPK-1404`; damaged data gives `SPK-1405`. These versions do not apply to the
text returned by Luau `scene.snapshot()` or to test snapshots.

`spark state-diff --restore FILE` puts the snapshot back into a fresh headless run of the game (`--game DIR`, the
current folder by default) and prints that run's canonical state hash - the same `state_hash` a `spark replay` file
records. The run starts the game, restores before the first frame and prints (`--frames 0`), so the objects keep the
assets that run loaded; the snapshot holds the simulation state and never the assets, which is why a restore always
runs a game. `--expect HASH` turns it into a check: exit `0` when the restored hash matches, `1` when it differs, `2`
for a bad file or flag.

```json
{"command":"state-diff","ok":true,"snapshot":{"path":"frame-120.snap","frame":120,"objects":5002,"bytes":1071596,"engine_version":"1.0.0"},"state_hash":"sha256:...","game":"path/to/game","exit_code":0}
```

## The scene as a map (spark map)


```
spark map path/to/game [--frames N] [--summary] [--json]
```

`spark map` runs the game through the same headless path as `spark check` (seed 0, no window, no GPU) and then
describes every object once: its stable node id, name, parent and children, world position, effective visibility,
the components it really has, the script attached to it with its props, and the prefab it came from. A first
**role** groups each object, derived from the scene and never from names or tags:

| role | comes from |
|---|---|
| `camera` | a `camera` component |
| `light` | a `light` component |
| `body3d` / `body2d` | a `body` / `body2d` component |
| `script` | a `script` component |
| `prefab_root` / `prefab_member` | a live prefab instance |
| `mesh` | a mesh |
| `group` | none of the above (a pivot object) |

Objects are sorted by their first role in that order, then by name, then by node id. One JSON object is printed:

```json
{"command":"map","ok":true,"exit_code":0,"requested_frames":60,"frames":60,"seed":0,"path":"C:/games/arena","camera":{"position":[0.0,5.0,10.0],"forward":[0.0,-0.4,-0.9],"fov":60.0,"ortho":null,"node":"a1b2c3d4"},"objects":[{"id":"a1b2c3d4","name":"Crate","role":"body3d","roles":["body3d","script","prefab_root","mesh"],"parent":null,"children":[],"world_position":[0.0,0.5,0.0],"visible":true,"components":["transform","mesh","material","body","script"],"script":{"path":"src/turn.luau","props":{"speed":2}},"prefab":{"path":"prefabs/crate.prefab","node":"crate","instance":"a1b2c3d4","root":true}}],"groups":[{"role":"body3d","objects":[{"id":"a1b2c3d4","name":"Crate"}]}],"scripts":[{"path":"src/turn.luau","objects":[{"id":"a1b2c3d4","name":"Crate"}]}],"audio":{"enabled":false,"buses":["music"]},"ui":[{"name":"save","kind":"button","text":"Save","rect":[40.0,600.0,120.0,40.0]}],"errors":[],"summary":{"total":1,"roles":{"body3d":1},"ui":1,"texts":1}}
```

A script's `props` are the values the `script` component overrides; a prop still at the default the script declares
is not listed, so the map stays small. Exit code `0` = the run worked, `1` = the map is complete but a script
failed (the errors carry their `SPK-` code), `2` = bad usage or no game folder: `SPK-1403` means the folder does
not exist or has no `main.luau`, so pass the folder that contains `main.luau` or create the game with `spark new NAME`.
`--summary` reports counts by primary role and the scene files loaded from the project. It skips per-object,
per-script and widget listings. The JSON `state` field identifies the source and mode of the run with or without
`--summary`. `state.loaded_scenes` only contains scene files; `state.restored` distinguishes a restored snapshot.
`summary.ui` counts named widgets. A HUD drawn with `draw.text` can have zero widgets: `summary.texts` counts
strings drawn in that frame, including widget captions and repeated labels but not extra copies for shadows.
For the strings themselves, read `scene.texts` from `spark inspect . --frames N --json` with the same frame count.

`spark inspect` dumps raw geometry for one frame with visibility at the requested aspect ratio. For a canvas-only
game read `scene.texts` (ordered HUD strings) and `scene.ui` (widget positions and, for ranges, `value`, `min`, `max`).
`spark map` is the grouped picture an agent plans against.
In the MCP server the same run is `spark_map` (`path`, `frames`, `summary`).

## Diagnosis (spark diagnose)

```
spark diagnose path/to/game [--object NAME] [--why] [--frames N] [--seed N] [--input FILE] [--size WxH] [--json]
```

`spark diagnose` runs exactly the same headless state as `spark inspect` and explains why the scene is not doing
what the author expects. Every finding is a stable code, so an agent can branch on it without parsing prose:

| code | severity | meaning |
|---|---|---|
| `SPK-TRS-NONFINITE` | error | a position or scale is NaN/infinite |
| `SPK-TRS-ZERO-SCALE` | error | a scale component is zero, so the object collapses |
| `SPK-HIER-ORPHAN` | error | the parent id does not exist |
| `SPK-VIS-HIDDEN` | error/info | `visible = false` (error when it would otherwise draw) |
| `SPK-VIS-PARENT-HIDDEN` | error | the object is visible, but a parent is hidden |
| `SPK-CAM-OUTSIDE` | warn | drawable but outside the camera frustum; the fix names the camera |
| `SPK-MESH-NO-BOUNDS` | warn | the mesh has no bounds, so `in_view` and culling cannot work |
| `SPK-DRAW-NOTHING` | warn | no mesh, light, script or children: nothing can happen |
| `SPK-PHYS-IDLE` | info | a dynamic body with zero velocity and no script only moves when hit |
| `SPK-CAM-FOV` | error | the camera field of view cannot produce a projection |
| `SPK-DOC-DUP-NODE` | error | two objects share a persistent node id and will overwrite each other |

`--object NAME` narrows the report to matching names (case-insensitive substring). Exit code is `1` when any
finding is an error and `0` otherwise; with `--json` the report is one object:

```json
{"command":"diagnose","ok":false,"exit_code":1,"objects":2,"frames":5,"run":{"seed":0,"frame":5,"viewport":[1280,720],"input":null},"issues":[{"code":"SPK-VIS-HIDDEN","severity":"error","object":"Ghost","id":0,"node_id":null,"problem":"visible = false","fix":"set visible = true, or remove the code or parent that hides it"}],"summary":{"error":1,"warn":0,"info":0}}
```

`--why --object NAME` asks the narrower question the user actually has - why this one object did not move, animate,
appear or run - over the same dump. It needs `--object` (alone it is a usage error, exit `2`) and takes the exact name
there, or a single partial match, instead of the substring filter above. Each of the four systems answers once, in this
order, `{"system": ..., "ok": true}` when it is not the cause, or one verdict with its code, its `severity` (`error`
means the object cannot work, `warn` that it probably does not, `info` that the state explains a surprise), the dump
field it read, the value found, the problem in one line and the next command to run:

| system | code | meaning |
|---|---|---|
| physics | `SPK-PHYS-NO-BODY` | the object has a script but no body, so any velocity or impulse the script writes is ignored |
| physics | `SPK-PHYS-NO-GRAVITY` | physics is off, gravity is `[0,0,0]`, or a dynamic body has `gravity_scale = 0` |
| physics | `SPK-PHYS-BLOCKED` | a contact this frame holds it in place |
| physics | `SPK-PHYS-SLEEPING` | a dynamic body rests against something and the solver skips it |
| physics | `SPK-PHYS-NO-IMPULSE` | a dynamic body at rest, with no script and no contact, so nothing starts it |
| animation | `SPK-ANIM-NO-INSTANCE` | an authored animator never became a model instance, so no clip plays |
| animation | `SPK-ANIM-PAUSED` | the time scale is 0, so the animation clock does not advance |
| animation | `SPK-ANIM-SPEED-ZERO` | the instance or the state plays at speed 0 |
| animation | `SPK-ANIM-NO-CLIP` | the machine is in a state that names no clip |
| render | `SPK-RENDER-ALPHA` | the material alpha is 0, so the mesh draws nothing visible |
| render | `SPK-CAM-OUTSIDE` | `in_view` is false while it and its ancestors are visible and nothing occludes it: it is outside the camera (the same code plain `spark diagnose` gives) |
| render | `SPK-RENDER-CULLED` | `in_view` is false and occlusion culling removed objects this frame: something in front of it hides it |
| render | `SPK-RENDER-LOD` | the LOD list names a mesh that does not exist, so no level can draw it |
| render | `SPK-DRAW-NOTHING` | a mesh with no bounds and no `in_view`: culling cannot place it and the draw is not guaranteed |
| script | `SPK-SCRIPT-ERROR` | a recorded failure, with its own code and `file:line` |
| script | `SPK-SCRIPT-REPLACED` | a failure recorded for an object that was replaced since |
| script | `SPK-SCRIPT-NONE` | an object that simulates on its own (a body or an animator) carries no script, so nothing applies an impulse or plays a clip for it |
| any | `SPK-DIAG-UNKNOWN-OBJECT` | `--object` names nothing in the dump, or more than one object matches it (never an empty answer, never a panic) |

`cause` is the first of `physics`, `animation`, `render` and `script` with an error verdict, so fixing the systems in
that order fixes the object; `null` means nothing is broken and `ok` is true. The render system answers for something
that can draw: an empty node or a particle-only emitter is deliberately `ok` there, while plain `spark diagnose` still
reports `SPK-DRAW-NOTHING` for it. With `--json` the reply is one object:

```json
{"command":"diagnose","ok":false,"exit_code":1,"why":{"object":{"name":"Hero","id":7,"node_id":null,"frame":60},"ok":false,"cause":"physics","systems":[{"system":"physics","ok":false,"code":"SPK-PHYS-NO-GRAVITY","severity":"error","field":"physics.gravity","value":[0.0,0.0,0.0],"problem":"physics.gravity is zero on every axis, so nothing pulls the body down","next":"spark inspect . --json"},{"system":"animation","ok":true},{"system":"render","ok":true},{"system":"script","ok":true}],"summary":{"error":1,"warn":0,"info":0,"ok":3}},"frames":60,"run":{"viewport":[1280,720]}}
```

An unknown object is a clean coded error, with the same exit code `1`:

```json
{"command":"diagnose","ok":false,"exit_code":1,"code":"SPK-DIAG-UNKNOWN-OBJECT","error":"no object named 'ghost' in the scene dump"}
```

In the MCP server the same check is `spark_diagnose` (`path`, `frames`, `seed`, `input`, `size`, `why`, `object`).

## Scenario tests (spark test)

```
spark test path/to/game [NAME...] [--update] [--ci] [--json] [--max-time SECONDS]
```

Every `tests/**/*.luau` file is one test (files starting with `_` are helpers for `require`). For each test the game
starts fresh: headless, fixed 1/60 s steps, physics on, no audio, no GPU, save data in memory only (player saves are
never touched). The test file runs as a task next to the game and plays it: it presses keys, waits, checks the state.
The game's globals are visible, so call your own helpers to jump to a chapter (`goto_chapter(3)`).

A test **fails** on a failed check, on **any** script error of the game, when it does not finish within `--max-time`
seconds of game time (default 300), when the game calls `quit()` first, or when a snapshot changed.

```lua
-- tests/ch1_door.luau
test.step("open the door")                  -- shown when the test fails
local door = test.find("door")              -- waits up to 5 s for the object, returns it
test.tap("e")                               -- press + release (one frame each)
test.wait_until(function() return door.position.y > 2 end, 3, "door to open")
test.eq(save.get("door_open"), true, "door flag")
test.snapshot("door_open", { quest = Quest.state })  -- the world + your state vs tests/snapshots/
```

| function | |
|---|---|
| `test.press(key)` / `test.release(key)` | hold / release a key from the next frame on |
| `test.tap(key)` / `test.hold(key, seconds)` | press and release (waits) |
| `test.mouse(x, y)` / `test.button(name, down)` / `test.click(x?, y?, button?)` | mouse (window pixels) |
| `test.pad_button(button, down)` / `test.tap_pad(button)` / `test.pad_axis(axis, value)` / `test.pad_motion(gyro, acceleration?)` | virtual gamepad input, applied on the next frame. Triggers accept 0 to 1 and sticks accept -1 to 1 |
| `test.text(s)` / `test.type(s)` | text input |
| `test.wait(s)` / `test.frames(n)` | wait for unscaled seconds or a number of frames |
| `test.wait_until(fn, timeout?, what?)` | wait for a condition, fail after `timeout` s (default 10) |
| `test.wait_event(name, timeout?)` | wait for an event, fail on timeout; returns its arguments |
| `test.find(name, timeout?)` | wait for an object by name (default 5 s) |
| `test.expect(cond, msg?)` / `test.eq(actual, expected, msg?)` / `test.near(a, b, eps?, msg?)` / `test.fail(msg)` | checks (`near` works on numbers and vectors, eps 0.01) |
| `test.texts()` / `test.sees(s)` | strings the game drew last frame (`draw.text`, `ui.label`, ...) / whether one contains `s` |
| `test.sees_exact(s)` | whether one drawn string equals `s` |
| `test.played_sounds()` | ordered project-relative file paths requested for playback in the last completed frame. Works when headless; it checks requests, not audio output or decoding |
| `test.expect_script_error(text)` | a script on an object is meant to fail with this text; any other failure of an object script fails the test |
| `test.expect_text(s, msg?)` / `test.wait_text(s, timeout?)` | check the screen shows `s` now / wait up to `timeout` s (default 5) for it |
| `test.widgets()` / `test.widget(id)` / `test.click_widget(id)` | the buttons, sliders, checkboxes, text fields and scroll areas drawn last frame, by the id the game gave them (`{id, kind, x, y, w, h, text}`); a wrong id lists the ones on screen. A UI click is a press and a release in different frames, and the release is reported while `render()` runs; the test task resumes before that render, so the reaction is drawn after it. Use `test.wait_text("Playing")`, or `test.frames(2)` to read the frame the click changed |
| `test.step(name)` | name of the current step, printed on failure |
| `test.snapshot(name, state?)` | compare the world (+ `state` table) with `tests/snapshots/<test>.<name>.snap` |
| `test.player` / `test.players` | this instance's number and how many run the test (1 and 1 unless `-- players: N`) |
| `test.sync(name, timeout?)` | wait until every player reached `test.sync(name)` (default 10 s) |

Scenario waits, timeouts, key holds and `spark test --max-time` use unscaled simulation seconds.
They keep advancing at `time.scale = 0`. Game timers such as `wait()` and `after()` follow `time.scale`.

**Checking a sound on key press.** After `test.press("e")`, `test.frames(1)` resumes after the game's next
`update()` but before `render()`. A score changed in `update()` is already visible, but `test.played_sounds()`
and `test.texts()` still describe the previous frame. For a single chime, use `test.tap("e")` (it already
waits two frames) and immediately check `test.eq(test.played_sounds()[1], "assets/chime.wav")`. Another
frame replaces that list. To keep the key held, use `test.press("e")` then `test.frames(2)` instead.

**UI tests and frames.** The scenario resumes before the current frame's `render()`. A button reports
its click during the `render()` of the frame after the release (a click is a press and a release in two frames), so a
reaction that switches a branch at the top of `render()` is drawn one frame later than the task resumed.
`test.wait_text("Playing")` waits for it and is the shortest reliable check; `test.frames(2)` is the exact wait when
the frame matters (asserting `test.texts()` or a snapshot of what is on screen). `test.frames(1)` still reads the frame
before the click.

**Multiplayer tests.** `-- players: N` (1 to 16) among the comment lines at the top of a test runs it on N instances of
the game at once, stepped frame by frame together on one in-process network: `net.host` and `net.join` work by port as over
UDP, but no socket is opened. Each player runs the same test file; branch on `test.player`. Snapshots are per player
(`tests/snapshots/<test>.p2.<name>.snap`), a failure names the player (`player 2: ...`).

```lua
-- tests/duel.luau
-- players: 2
if test.player == 1 then net.host({ port = 7777 }) end
test.sync("hosting")
if test.player == 2 then net.join("127.0.0.1:7777") end
test.wait_until(function() return net.connected end, 5, "connected")
```
Tests need no GPU, so they cannot see pixels, shaders or post effects: for looks use `spark . --headless --frames N --screenshot shot.png`
(that one needs a GPU or software Vulkan). 2D games and UI are testable through what they draw: `test.sees("Score: 3")`.

Snapshots list every **named** object (position, rotation, scale, parent, body, hidden; rounded to 0.01), the camera,
the number of unnamed objects and the `state` table flattened to `state.key = value` lines. The first run writes the
file; later runs print what changed, e.g. `~ obj "guard_2": pos (0.00, 0.00, 4.00) -> (0.00, -48.20, 4.00)` or
`- obj "bridge" = ...   (gone)`. Changes you meant: `spark test . --update`. Commit `tests/snapshots/`: under CI (`--ci`, or the
`CI` variable CI services set) a missing snapshot fails instead of being written.

Output: `PASS tests/a.luau (12.0 s game, 0.3 s real)` / `FAIL ...` with `file:line: message` and `at step: ...`;
`--json`: `{"ok":false,"passed":1,"failed":1,"tests":[{"test":"tests/b.luau","ok":false,"error":{"file","line","message"},"step":"...","diffs":[{"snapshot","changes":[...]}]}]}`.

## Editor extensions

A file whose name ends with `.editor.luau`, anywhere in the project, extends the editor of this project: it adds commands, panels,
sections of the inspector, and marks with handles in the scene view. It runs in the editor only: a build leaves it out and the game
cannot require it. **Extensions > New extension** makes one with an example of each.

```lua
-- tools/scatter.editor.luau
local scene = editor.scene

editor.command("Drop to the ground", function()
    for _, node in scene.selection() do
        local low = node:bounds()
        local from = node.world_position
        node.visible = false -- the ray must not hit the object itself
        local hit = scene.raycast(from, vec3(0, -1, 0))
        node.visible = true
        if low and hit then node.world_position = vec3(from.x, hit.point.y + from.y - low.y, from.z) end
    end
end, { key = "Ctrl+Alt+D", icon = "magnet" })

editor.panel("Trees", function(ui)
    local s = editor.settings
    s.count = ui:slider("Count", s.count or 20, 1, 200, { step = 1 })
    s.prefab = ui:file("Tree", s.prefab, ".prefab")
    if ui:button("Plant", { primary = true, enabled = s.prefab ~= nil }) then
        for i = 1, s.count do
            scene.prefab(s.prefab, { position = vec3(math.random(-50, 50), 0, math.random(-50, 50)) })
        end
    end
end, { icon = "plant" })
```

All names are in [`docs/editor.d.luau`](../editor.d.luau). Of the game API an extension has only `vec3`, `Quat`, `Color` and the
vector functions; there is no `spawn` and no `update`.

- **Undo.** What one call changes (a click on a command, a button of a panel, an event) is one undo step. If the function fails, its
  changes are taken back. `scene.edit("Plant trees", function() ... end)` names the step.
- **Panels.** The function runs every frame while the panel is seen. A widget takes the present value and returns the new one:
  `count, changed = ui:slider("Count", count, 1, 100)`. `ui:row`, `ui:group`, `ui:scroll` and `ui:grid` take a function that draws
  what is inside with the same `ui`. `ui:canvas(height, function(canvas) ... end)` is a rectangle for a chart or a map.
- **Objects.** `node.position`, `node.name`, `node.parent`..., and every field of the [scene file](../SCENE_FORMAT.md) by its path:
  `node:get("light.intensity")`, `node:set("material.color", "orange")`, `node:add("body", { mass = 5 })`. An unknown path is an error
  that names the closest one.
- **Inspector.** `editor.inspector("Patrol", "nav_agent", function(ui, node, nodes) ... end)` adds a section for objects with that
  component; `nil` in place of the name means every object.
- **Scene view.** `editor.gizmo(function(draw) ... end)` draws over the scene: lines, boxes, texts, and handles to drag:

```lua
editor.gizmo(function(draw)
    for _, node in editor.scene.nodes({ tag = "spawner" }) do
        draw:circle(node.world_position, 3, { color = "lime" })
        local top, held = draw:handle(node.id, node.world_position, { plane = vec3(0, 1, 0) })
        if held then node.world_position = top end -- the whole drag is one undo step
    end
end)
```

- **Events.** `editor.on("selected", fn)`, also `opened`, `changed`, `saved`, `files` (changed on disk), `play` and `stop`;
  `editor.every(seconds, fn)` for a timer.
- **Files.** `editor.files(".png")`, `editor.read`, `editor.write` work inside the project folder only. `require("lib/util")` loads a
  module of the project by its path from the project folder.
- **Settings.** `editor.settings.name = value` is remembered on this computer, for this project.

`print` and errors go to the console of the editor. A panel or a mark that failed is off until its file is saved again; saving reloads
the extensions at once. A call that takes longer than five seconds is stopped.

The editor asks once before it runs the extensions of a project, because they can change its scenes and files. They reach nothing
else: there is no access to other folders, to programs or to the network.

## Editing a project together

Several people can edit one project at the same time. **View > Collaborate** (or the people icon) opens the panel; it is a part
of the editor, a game knows nothing about it.

1. One person opens the project and presses **Start a session**. Their editor is the host: it listens on a UDP port (7788
   unless changed). **Copy the invite** puts one line on the clipboard: address, key and password. Whoever has it can read and
   change the project, so it goes only to the people who should join.
2. The others paste it under **Join a session**, with their copy of the project open. Whoever has no copy takes **Join a
   session** on the start screen and chooses an empty folder: the project is received first, then opened.
3. When copies differ, a list asks file by file whose version stays. A replaced file goes to `.spark/collab-backup/`. Files
   only the host has are received; files only you have stay with you until you save them again.

In a local network the invite works at once. Over the internet the editor finds a way by itself: it asks the router to open the
port, and with a **Meeting server** it also gets through routers that let nobody in. The panel says who can use the invite.
The server is `spark relay` on a machine with a public address (see "Behind a router" under [Networking](networking.md)); only
the host names it, the invite tells the others. A VPN that puts everyone into one network works too, without
any change: the invite has the addresses of the host in all its networks.

The connection is encrypted and the key in the invite proves the host, also through a server. All need the same version of
Spark; another one is refused with a message that names both.

- **The open scene** is one document for everyone who has it open. Moving, creating, deleting, reparenting, components and prefabs
  appear at the others at once. Two changes of the same property: the later one stays. An object that was deleted stays deleted.
- **Undo** (Ctrl+Z) takes back your own steps only, and leaves a value alone that someone else changed after you.
- **Saving** saves for everyone. When the last person closes a scene, the host saves what was not saved.
- **Who is where**: selections are outlined in the colour of the person, cameras are drawn as frames with a name, and the hierarchy
  has a dot for each. The eye in the panel looks along with someone, also into another scene, until you move the view.
  **Lock the selection** keeps the selected objects from being changed by anyone else until you unlock them or leave.
- **Other files** (scripts, materials, textures, terrain) are sent when they are saved, whichever program wrote them. If two people
  changed one text file, both changes are merged; where they collide, the person whose save came second is asked.
- **Without a connection** you can go on. Your edits are sent when it is back; if others changed the same things, you are asked.
- **When the host leaves**, the session is over. Everyone keeps the files, and a scene that is open stays open with what was not
  saved yet. A scene only others had open is saved in the project of the host.
- Parts of a prefab stay in their instance while a session runs: the scene file has no place for a part that was moved out.

Not shared: hidden files and folders such as `.git` and `.spark`, build output, links, files above 256 MB. Paths that lead out of
the project are refused. Received scripts are files like any other: the game runs them when you press Play. Editor extensions run
without Play, so when one arrives, extensions stop and the editor asks again whether you trust them.

## Merging scenes (spark merge)

```sh
spark merge --install                     # once per repository: Git merges .scene and .prefab files with Spark
spark merge BASE OURS THEIRS [--out FILE] [--side ours|theirs] [--json]
spark diff before.scene after.scene [--json]
```

A scene is merged node by node and field by field, so two people who work on different objects of one level never get a
conflict. New games are set up for it. Exit code 0 means a clean merge and 1 means that both sides gave the same field
different values: the file is still a valid scene with the values of `--side` (yours by default), and the Git panel of
the editor shows every such place with both values to choose from. With `--json` the report lists them:

```json
{"command":"merge","ok":false,"file":"level.scene","conflicts":[{"node":"d1","name":"D","what":"material.color","base":"#00ff00","ours":"#0000ff","theirs":"#ffffff","chosen":"ours"}]}
```

## Lint (spark lint)

```
spark lint path/to/game [--json]
```

`spark lint` reads the game without running it and reports the traps an agent falls into: code that compiles and starts
but does nothing, or does less than it looks like. Every finding has a stable `SPK-11xx` code, the file and line, what is
wrong, and a one-line `fix`:

```json
{"command":"lint","ok":true,"warnings":1,"files":3,"findings":[{"code":"SPK-1105","file":"src/controls.luau","line":12,"message":"input.pressed(\"jump\"): 'jump' is a bound action, not a key, so this is always false","fix":"use `input.action_pressed(\"jump\")` (actions: input.action, action_pressed, action_released, strength)"}]}
```

Findings are warnings: the exit code is `0` and `ok` stays `true` even when the list is not empty. `spark check` runs
the same scan and prints each finding as a note (`lint: file:line: CODE message (fix: ...)`), so the usual loop needs no
extra command.

| code | what it finds | the fix |
|---|---|---|
| `SPK-1105` | an action name bound with `input.bind` is passed to `input.pressed`, `input.down`, `input.released` or `input.repeated`, which take a raw key | use `input.action_pressed`, `input.action`, `input.action_released` or `input.strength` |
| `SPK-1106` | a handle is used after `destroy()` without an `exists()` guard | guard with `obj:exists()`, or clear the handle |
| `SPK-1107` | `game.toml` has no `spark = "..."` line | add the engine version the game was written for |
| `SPK-1108` | `graphics.ssgi`, `graphics.rt_gi` or `graphics.volumetric_light` is on while `graphics.taa` is off | set `graphics.taa = true` |
| `SPK-1109` | a `decals.add` box has depth 0, so it contains no surface | give `size` a depth above 0 |
| `SPK-1110` | an orbit rig (`mode = "orbit"`) sets `damping`, `look_damping` or `look_ahead` | smooth the target yourself, or use `mode = "follow"` |
| `SPK-1111` | a joint or vehicle is attached to an object spawned without a `body` | pass `body = "static"` or a dynamic BodySpec to `spawn`, or call `obj:add_body` first |
| `SPK-1112` | an asset path differs from the file on disk only in letter case | write the path exactly as the file is named |
| `SPK-1113` | a script, scene, prefab or `game.toml` is not UTF-8 or cannot be opened, so nothing in it was checked | save it as UTF-8, or make it readable |

The scan is deliberately conservative. An action name built at run time, a handle passed to another function, a path
from save data and a `spawn` whose props come from a variable are left alone: a finding names real code, so a clean
report is not proof that every rule holds. Asset case is checked in `.luau`, `.scene`, `.prefab` and `game.toml` strings
that look like a relative path with an asset extension. The MCP server offers the same scan as `spark_lint`.

## Application widgets, text editing and jobs

`ui.tabs`, `ui.dropdown`, `ui.modal`, `ui.confirm`, `ui.list` (virtual: only the visible rows are drawn), `ui.table` and `ui.tree` are
written in Luau on top of `ui.button` / `ui.scroll` / `ui.split` (source: `crates/spark-script/src/ui_widgets.luau`). Call them every
frame and keep the value they return. Draw a modal or dropdown after the controls it covers. While open, it receives UI
pointer and keyboard input ahead of the background controls.
`ui.grid(x, y, w, h, columns, rows, column_gap?, row_gap?)` returns cells indexed by row and column. Use numbers for
fixed sizes and `"*"` or `"2*"` for shares of available space. `ui.theme(options)` sets widget colors and button text size.
Pass no options to restore the default theme. Dropdown placeholders, modal close labels and confirmation labels can use `tr`.

`ui.text_field` selects with Shift+arrows / Home / End or the mouse. Ctrl+Left / Right move by word, and Ctrl+Backspace /
Delete remove a word. Command also works on macOS.
Ctrl+A selects all. Windowed games use the system text clipboard on copy, cut and paste when available. `clipboard.get()`
returns the engine's last copied or pasted text. `clipboard.set(text)` sets it and publishes it to the system clipboard in the
windowed runner. Headless runs keep the clipboard in memory. An active IME composition is underlined at the caret and becomes
field text when committed. `jobs.read_text(path)` reads a UTF-8 game file (up to 16 MiB) on a worker thread.

`ui.text_area` edits multiple lines with the same selection, paste and IME behavior. Enter inserts a line break and Ctrl+Enter
submits. Unicode text shapes with font fallback and bidirectional layout; ship fonts that cover the languages used in the app.
`ui.rich_text` draws a line of colored spans. Button captions, text controls and sliders appear in the system accessibility
tree. Use `ui.describe(id, label)` to give controls a localized screen reader label. A primary touch can operate pointer-based
widgets. `ui.navigation(true)` enables arrows, Tab, and gamepad navigation.

**Retained views.** Mount a tree once with `ui.mount(id, root)` and draw it from `render()` with `ui.view(id, x, y, w, h)`.
The view owns its control values and returns a list of click, change and submit events. `ui.view_value` reads or changes a
specific node value. Nodes can use rows, columns, grids, anchored overlays and scrolling containers. Call `ui.unmount(id)`
when the tree is no longer needed. Retained trees and immediate widgets can share a frame.

```lua
ui.mount("settings", {
    kind = "row", style = { gap = 8 }, children = {
        { kind = "label", text = "Volume", size = 96 },
        { kind = "slider", id = "volume", value = 0.7, min = 0, max = 1 },
    },
})
-- In render:
for _, event in ui.view("settings", 16, 16, 360, 42) do
    print(event.id, event.value)
end
```

**Application services.** These calls return a `Loading` handle. Check `ready` and `failed` before calling `:get()`.

- `jobs.compute(source, input?, options?)` runs a Luau chunk in a fresh VM on another core. The chunk receives plain data as
  `...` and returns plain data (up to 16 MiB each way). It shares no game globals. It may run for 0.25 s and use 16 MiB of
  memory; `{ time_limit = 5, memory_limit = 128 }` raises that, up to 60 s and 512 MiB. Start several jobs to use several
  cores: there is one worker per core, less the one that draws the game.
- `http.get(url)`, `http.post(url, body)` and `http.request({ url, method, headers, body, timeout })` talk to the hosts in `http_hosts`
  of `game.toml`; the answer is `{ status, ok, headers, text, json }`. A table as the body goes out as JSON. The rules of
  `jobs.fetch` hold, with up to 16 MiB each way and 120 seconds. While a game is made, `"localhost:8080"` in the list allows a
  server on this computer without TLS.
- `http.socket("wss://...")` opens a WebSocket: `socket:send(text_or_table_or_buffer)`, `for message in socket:messages() do ... end`,
  `socket.state`, `socket.error`, `socket:close()`.
- `jobs.fetch(url)` gets UTF-8 from an HTTPS host declared in `http_hosts` in `game.toml`, returning `{ status, text }`.
  It uses port 443, public DNS addresses, TLS verification, a 1 MiB body limit and a ten-second request budget.
- `storage.read_text(name)`, `storage.write_text(name, text)`, `storage.list()` and `storage.remove(name)` use the game's
  private save directory. Names are case-insensitive ASCII letters, numbers, underscores and hyphens. The quota is
  1 MiB per file, 32 MiB total and 256 files.
- `dialogs.open_text(title?)` opens a native picker after an input action and returns `{ name, text }` or nil on dismissal.
  `dialogs.save_text(text, title?)` lets the user choose a destination. Both limit text to 1 MiB.

## Assets and their ids

**Use your own model.** Put a skinned GLB in `assets/character.glb` inside your game. Run:

```text
spark assets . --update
spark import . --json
```

The first command registers the files. The second prepares import caches and lists each model's
`import.animations` with clip names and durations in seconds. `import.clips` is the count.
Replace `idle` below with a clip name from your file. For a static model, omit the `play` call.

```lua
function start()
    local character = spawn("assets/character.glb")
    character:play("idle")
    camera.position = vec3(2, 1.8, 4)
    camera:look_at(vec3(0, 0.9, 0))
end
```

`spark assets` lists the files of a game (textures, models, shaders, sounds, videos, fonts, tile maps, scenes, prefabs) with a SHA-256 and a stable id
(`a0001`) in `spark.assets.toml`; `spark assets --update` writes it, `spark assets --rename OLD NEW` moves a file and rewrites every
 reference, `spark check` reports a string that names a missing asset (`SPK-1103`). In a script `asset("a0001")` returns the current path of
 that id, so `Texture.load(asset("a0001"))` keeps working after the file is renamed or moved. An unknown id is an error with the closest
 id. The registry file is packed into builds like any other game file.

When you move a file outside Spark, the updater reuses its identity only for a unique match. If multiple
new or missing copies have the same bytes, the preview shows removals and additions. `SPK-1609` stops
the update rather than assigning a referenced ID to an arbitrary copy. Restore the original paths,
move each intended file with `spark assets . --rename OLD NEW`, then add any additional copies.

**Validation.** `spark assets --validate [--json]` reads the files, `spark.assets.toml` and `spark.import_cache` and reports every
defect with a stable code, the file (and line), the cause and a repair, in one call with a summary count:
`SPK-1601` (an import cache row whose file is gone), `SPK-1602` (a row whose SHA-256 is not the file's, a cache in another
format, or a missing cache while a scene names a `guid:`), `SPK-1603` (a `guid:<32 hex>` reference with no cache row),
`SPK-1604` (two rows claiming one GUID), `SPK-1605` (a registry row whose kind is not the kind of its extension) and
`SPK-1103` (a path reference to a file that does not exist). `spark assets . --update` is the repair for the
cache classes; a wrong kind or a duplicate GUID is a manual row edit. For missing or excluded dependencies, `target` is the referenced path;
`file` and `line` identify its source. For other findings `target` is null. A `--json` report is bounded: `items` stops at 100 findings,
`shown` and `truncated` say so, and `findings`, `errors` and `checked` always count everything. `spark build` refuses to pack a game
with an error-severity finding (it names the code and the file and exits non-zero); `--allow-broken` packs it anyway and says so.

Asset calls use the **game root**, even in a module. In `src/hud.luau`, `sound.play("./assets/bell.wav")` loads
`assets/bell.wav`. By contrast `require("./helper")` looks next to `src/hud.luau`. Rename can update a literal
asset path but cannot safely rewrite a computed expression. Inspect `--dry-run` before moving a file.

**Export.** Before running the game, use `spark assets . --export-plan` to list the inputs to a default
build. It does not evaluate Luau, create `dist/` or write a registry. It checks the asset corpus, selected
files and locked packages, then checks required import caches if those inputs are valid. Add `--json` for
`export_plan.files` and `export_plan.skipped_links`, each with `count`, `paths` (at most 100) and `truncated`.
The plain listing is complete. A custom build destination can change the selection, and this preview does
not check player launch, execution or output permissions. Run `spark build` and exercise the actual player.

`SPK-1606` means a file exists locally but a shipped source will not find it. For example, a sound in
`tools/` may play locally but that folder is left out of the player. Move it into `assets/` and update the call,
or fix the corresponding `exclude` entry in `game.toml`. Updating the registry alone cannot change what ships.
Native and web builds check direct literal loads, `require` and `:attach_script` calls, model buffers, images, Tiled sheets,
and recognized scene fields against the selected files. Dynamic paths and indirect calls need a scenario:
copy the exported game away from the project and exercise the action that loads the file.

`Texture.load` and `Model.load` (and the async ones) take such an id wherever they take a path: `Texture.load("a0001")`.

**Asset identity.** The engine keeps one 16-byte id (a GUID) per asset file in `spark.import_cache`, beside the registry;
`spark assets --update` writes it with each asset's path and SHA-256. A `.scene` or `.prefab` may name an asset by its id —
`guid:<32 hex>` — anywhere it may name a path, and a path is the alias that keeps working forever. Renaming or moving the
file keeps the id: the engine finds the file again by its content hash, so a scene written against the old path or the id
still loads. A path-based file migrates on load rather than being rewritten in a hurry: the id is recorded, and a re-save
writes `guid:` where the cache knows the asset. Two references to one asset share one copy, and unloading an asset drops it
(a later reference loads it again).

**Loading in the background.** `Texture.load_async(path)` and `Model.load_async(path)` return a `Loading` handle with
`ready`, `progress` (0..1), `failed`, `error`, `:cancel()` and `:get()`. The engine reads and decodes on up to four workers.
It publishes at most one prepared model per frame. GPU uploads can still add time to that frame. The queue holds up to
256 pending jobs. Cancelling discards the result and an active decode keeps its worker slot until it exits. Check failure as
well as readiness when polling: `wait_until(function() return handle.ready or handle.failed end)`.

`spark inspect` and `spark bench --json` report CPU vertex/index bytes, CPU texture pixels and per-path totals for
registered textures and models. Model totals include decoded embedded textures. `spark bench` also reports timings with
the initial frames included, counts frames over the 60 Hz budget and reports GPU mesh and texture payload bytes.
Set `asset_memory_limit_kib` in `game.toml` to enforce a per-asset decoded CPU budget for textures, cubemaps and models.

Run `spark import . --bc3 --lod` to bake PNG, JPEG, BMP and WebP mip chains and glTF/GLB geometry, tangent frames and animation data into
`spark-import/`. `--bc3` adds compressed color mips for compatible images and GPUs; normal maps (a file whose name ends in one of the words
`normal`, `nrm`, `norm` or `n` after `_`, `-` or `.`, like `rock_normal.png` or `rock.normal.png`) are then stored as BC5.
BC5 stores x and y and the shader rebuilds z. BC3, BC5 and BC7 each use 16 bytes per 4×4 block. `--bc7` stores color as BC7 instead of BC3 (slower to bake, far closer
to the source). `--no-bc5` leaves normal maps uncompressed, `--bc5` compresses them on their own. The cache records the
codec it holds: `spark import` prints the choice per file (`imported (bc5)`), a second run reports `current`, and a re-run
with other flags rebuilds the entry. A GPU without BC texture support, and an image whose size is not a multiple of 4,
load the uncompressed chain (the second one is printed as `(none: size not a multiple of 4)`). `--lod` simplifies eligible
static meshes.
`--check` checks the same options and source/dependency hashes without writing. `--force` rebuilds the artifacts.
Select one cache with `spark import . --asset "art/green stone.png" --bc7` or
`spark import . --asset models/bridge.glb --lod --check --json`. Give a path relative to the game, matching
the case from `spark assets`. The importer validates the entire import profile before writing and only reads
the selected asset and its dependencies. A missing, unsupported or wrongly cased selector fails; it never
falls back to reimporting everything. Repeat the same codec and LOD options when checking a cache.
The loader uses matching artifacts in both directory projects and packed builds. It falls back to original sources when a
cache entry is missing or stale. A packed source never borrows a cache from the host directory.
`spark build` emits stable archive order, timestamps and permissions.

Put `spark.import.toml` next to `game.toml` to override 2D texture roles, formats or glTF level-of-detail settings.
This optional file is UTF-8 TOML (at most 1 MiB), not executable plugin code. Tools can read `import_profile` in
`spark schema --json` or MCP `spark_schema` for the version, accepted keys, extensions and `textures.codecs_by_role`.
Use the exact case and slash-separated paths from `spark assets .`:

```toml
format_version = 1
require_on_export = true

[textures]
"art/hull.png" = { role = "normal", codec = "bc5" }
"ui/banner_n.png" = { role = "color", codec = "none" }
"art/rock.png" = { role = "normal" }

[models]
"models/bridge.glb" = { lod = true }
"models/sign.gltf" = { lod = false }
```

A role without a codec follows the import flags. Pin `none` for uncompressed pixels, `bc3` or `bc7` for color,
or `bc5` for normals. A BC5 pin conflicts with `--no-bc5`. The importer checks spelling, roles and all paths before
writing. `spark import . --json` reports `role`, `role_source`, `requested_format` and `codec_source` for texture overrides.

Preview changes with `spark import . --check --json` and the same flags you plan to use for import. The top-level
`import_profile` reports the effective version and export policy. On a rule's asset, `required_on_export` distinguishes
a required cache from a role-only override. A rejected profile yields `SPK-1608`, `file` and `fix` before any cache
writes, even with `--asset`. A valid rule with an out-of-date cache instead reports an error on the asset: reimport it.

For a `.gltf` or `.glb`, `lod = true` requests simplified levels even without `--lod`; `false` keeps the base mesh
even with `--lod`. Models with no rule still follow the flag. This only affects eligible static meshes, not
skinned or morph-target geometry. `--json` reports `requested_lod` and `lod_source` on each pinned model. Check `import.lod_levels`
for the actual result: a small mesh may need no extra levels.
`virtual = true` (or `--virtual` for all models) builds [virtual geometry](render-settings.md) for the static meshes with
1024 triangles and more; `import.virtual_meshes` counts them. The clusters go to a `.spvgm` file next to the `.spmdl` in
the import cache and into the build. Keys may be combined: `{ lod = true, virtual = true }`; a key left out means false. After changing a rule, refresh just that model
with `spark import . --asset models/bridge.glb` and verify with the same command plus `--check`.

Run `spark import .` after saving the profile. `require_on_export` defaults to false. When true, a build checks the
source and current cache of every **pinned codec and model** in the staged player, even with `--skip-check`.
This includes the uncompressed fallback for images not divisible by four. External glTF buffers and images
must match what was packed, not just the author's local files. Missing, stale or excluded pins stop export;
the profile itself stays in the project. This controls import settings, not the material slots that use the texture.
Model material images (including external URIs) and cubemap strips do not use the 2D import cache. Streamed
cells use the same validated `.spmdl` as a direct model load. A missing or stale cache falls back to the source;
if a saved scene requires a specific simplified mesh, reimport before loading that scene.

## Data files

The weapons, items and enemies of a game go in `*.data.toml` files: a table with typed columns. Spark Editor shows one as a table
to fill in; a mistake in it is an error with the row and the column.

```toml
# weapons.data.toml
[[columns]]
name = "damage"
kind = "number"
min = 0
default = 10

[[columns]]
name = "tint"
kind = "color"

[[columns]]
name = "upgrade"
kind = "row"          # a row of this file; `of = "armor.data.toml"` for another one

[[rows]]
id = "sword"
damage = 12
tint = "#c0c8d0"
upgrade = "long_sword"

[[rows]]
id = "long_sword"
damage = 21
```

```text
local weapons = data.load("weapons.data.toml")
weapons.sword.damage            -- 12
weapons.sword.upgrade.damage    -- 21: a row that is named is the row itself
for _, w in data.list("weapons.data.toml") do print(w.id, w.damage) end
```

Kinds: `text`, `number`, `integer`, `switch`, `choice` (with `options`), `color`, `vector`, `curve`, `gradient`, `file`, `row`; `list = true`
holds several in a cell. An empty cell has the `default` of its column. Rows are read-only. A file saved while the game runs changes
the rows a script already holds, and the event `data_changed` names it.

## Saving

Small persistent key/value storage in `%APPDATA%/SparkGames/<title>/save.json` (Windows),
`~/Library/Application Support/SparkGames/<title>/` (macOS), `~/.local/share/SparkGames/<title>/` (Linux).
In headless runs the default slot lives in memory: `restart()` keeps it, but a new process starts empty.
Launch a loose or packed Luau game with `--save-file PATH` to test
persistence across process restarts. Use a disposable path outside the game folder, e.g. `--save-file ../slot.dat`.
This also isolates `storage` in `../slot.dat.storage`. The player reports an output error if the requested save fails.
Changes are written once at the end of the frame, by a background thread
(atomically, so a crash never leaves a half-written file; a slow disk does not stall the game), and on exit;
`save.flush()` writes immediately and waits for the disk. A damaged file is backed up as `<path>.bak`,
then `<path>.bak2`, etc., without overwriting earlier backups.

A running game compares its slot with the revision it loaded or last saved. If another Spark process saves
first, the stale writer stops replacing that slot. `save.flush()` raises a conflict; this game's edits remain
in memory only. Reopen the game to load the winning file. Use a different `--save-file` per local player
when testing multiplayer. This is a conflict check between Spark writers, not a way to merge two saves.

- `save.set(key, value)` - numbers, strings, booleans, vectors and (nested) tables of them; `nil` deletes. Keys may be texts and
  numbers (also with gaps) and come back as what they were; NaN and infinity are errors. A string may hold any bytes
- `save.get(key, default)` -> value or `default`; `save.has(key)`, `save.delete(key)`, `save.clear()`, `save.keys()`, `save.path()`.
  `save.delete(key)` returns whether the key existed. `save.clear()` removes the game's keys but keeps
  `save.version()`: the data is still in the current format, so
  `save.migrate` does not run its steps again.

```lua
local best = save.get("best_time", 0)
save.set("settings", { volume = 0.8, fov = 75 })
```

Save format changes between game versions: `save.migrate(version, steps)` at the start of `start()` upgrades an old save
step by step (`steps[v]` turns version v-1 into v; change `data` in place or return a new table). It runs only the missing
steps, all or nothing (a failing step leaves the save untouched), and stores the version; `save.version()` reads it. A save
written by a newer game is an error and is never overwritten. Only edit the step's `data` table: calling
`save.set`, `delete`, `clear`, `flush` or `migrate` inside a migration is an error.

```lua
save.migrate(2, {
    [1] = function(data) data.coins = data.gold; data.gold = nil end,              -- v1 renamed gold
    [2] = function(data) data.settings = data.settings or { volume = 1 } end,     -- v2 added settings
})
```

`scene.snapshot()` returns the scene as text: objects, materials, body settings, script properties and environment.
`scene.restore(text)` replaces the scene. Both work in a packed game. This is not a running-game checkpoint:
save live velocity, Luau variables and other gameplay state separately.

```lua
save.set("slot1", { scene = scene.snapshot(), gold = gold })
local slot = save.get("slot1")
if slot then scene.restore(slot.scene) gold = slot.gold end
```

The same limits as `scene.save` apply (meshes and textures made by code are errors). Look up objects again and
reconnect event handlers after a restore or a replacing load.

## Localization

- `locale.load("locales/texts.csv")`: first line `key,en,ru`, one text per row; plural forms are rows `coins#one`, `coins#few`, `coins#other`
- `locale.load("locales/ru.json")`: one language (the file name); groups nest (`{ "menu": { "play": "..." } }` = `menu.play`), an object
  with `other` holds plural forms
- `locale.language = "ru"`; a missing text comes from the base language (`pt` for `pt-BR`), then `locale.fallback` (`"en"`), then the key itself
  (logged once and reported as a `spark check` note if the key is reached during the check)
- `tr("coins", { count = 3 })`: `{count}` in the text is replaced, `count` picks the plural form; `{{` is a brace
- `locale.languages()`, `locale.has(key)`
- Files per language: `locale.asset("voice/hi.ogg")` finds `voice/ru/hi.ogg` or `voice/hi.ru.ogg`; `sound.play("voice/hi.ogg", { voice = true })`
  does it by itself and shows the `hi.srt` next to the recording

### Subtitles

```lua
function start()
    subtitles.show("Who goes there?", { speaker = "Guard", seconds = 2 })
    subtitles.show("[footsteps]", { caption = true, from = vec3(-8, 0, 0) })   -- an arrow shows the side
    subtitles.size, subtitles.background = 32, 0.8                             -- the settings of the player
end
```

`subtitles.play("cutscenes/intro.srt")` shows the lines of an `.srt` or `.vtt` file, with `{ sound = handle }` along with that sound. A sound
with a `caption` (in `sound.define`, `sounds.toml` or the options of `sound.play`) shows it whenever it is heard. `subtitles.enabled` and
`subtitles.captions` turn speech and sounds off.

## Networking (net)

Multiplayer: one game **hosts**, others **join** it, and they send each other **named messages** with Luau data.
Objects can also follow the host by themselves: `net.replicate(obj)` spawns them on every client and streams their
transform with interpolation, client prediction for an owned body and `net.rpc` calls (see Replication below).

```lua
-- the host
net.host({ port = 7777, max_players = 8 })       -- 127.0.0.1 only; public = true lets other machines join
net.on("join", function(peer) net.send(peer, "welcome", { map = "arena" }) end)
net.on("move", function(peer, data)
    players[peer].position = data.position
    net.send("all", "moved", { peer = peer, position = data.position })   -- pass it on to everybody
end)
net.on("leave", function(peer, reason) players[peer]:destroy() end)

-- a client
net.join("192.168.1.5:7777")                      -- returns at once; "join" when the host welcomed us
net.on("join", function(host) print("connected") end)
net.on("leave", function(host, reason) print("not connected:", reason) end)   -- wrong game, full, timeout, ...
net.on("welcome", function(host, data) load_level(data.map) end)
function update(dt)
    if net.connected then net.send("all", "move", { position = me.position }, { channel = "sequenced" }) end
end
```

- **Peers** are numbers: the host is `1`, clients `2, 3, ...` in join order. `net.id`, `net.is_host`, `net.connected`,
  `net.joining` (a client waiting for the answer), `net.reconnecting`, `net.tick` (the host's count of fixed steps;
  on a client the host's tick now, estimated: the shared time of a match), `net.peers()`, `net.kick(peer)`, `net.close()`,
  `net.stats(peer)` (`rtt` in seconds, `loss` 0..1, `bytes_sent`, `bytes_received`).
  `net.peers()` lists the other side only: on the host its clients, on a client just `{ 1 }` (the host); it is empty while
  joining or closed and never includes `net.id`.
  `net.id` is nil until the welcome and after close. During a transient reconnect it stays the same: the host
  keeps the player's slot for up to 10 seconds. New reliable corrections and messages wait in order during recovery;
  a replaceable state update is dropped. A deliberate leave and rejoin gets a new number. Remove the old character
  in `net.on("leave", ...)`. For local host/client processes with the same game title use a different `--save-file`
  path for each process if both write saves: two players should not overwrite each other's progress.
- `max_players` counts **clients**, not the host: `net.host({ max_players = 8 })` seats 8 clients plus the host, and the
  host is always `1`.
- **Channels** (`net.send(to, name, data, { channel = ... })`): `"reliable"` (default: arrives once, in order, resent
  when lost; menus, chat, events), `"unreliable"` (may be lost; effects), `"sequenced"` (may be lost, an older one is
  never handed out after a newer one; positions and other state that is sent again and again).
- **Handlers** (`net.on(name, fn)`, one per name; `nil` removes it) run at the start of the frame, before
  `fixed_update`, in the order the messages arrived. `"join"` gets the peer, `"leave"` the peer and a reason:
  `"closed"`, `"kicked"`, `"flood"`, `"timeout"` or, while joining, why the host refused.
- **Lost links come back:** a client whose link dies (Wi-Fi drop) dials the host again for 10 s and keeps its number;
  reliable messages sent meanwhile, both ways, wait and arrive. Only after that it is a `"timeout"` leave on both sides.
- **Data:** nil, booleans, numbers, strings, vectors and tables of them (as in `save`), at most 64 KiB per message.
  Anything else (a function, an object, a cycle) is an error at `net.send`. Names: letters, digits, `_ - . :`.
- **Same game only:** a client of another game (`title` in game.toml, else the folder name), another Spark network
  version or a wrong `password` is refused, with the reason on both sides.
- **Limits:** a peer that sends more than 2048 messages (or 1 MiB) between two frames is disconnected (`"flood"`).
- **Players who cannot keep up:** a player for whom more than 4096 reliable messages or 4 MB wait is disconnected
  (`"too slow"`), and nobody else notices. A message to someone who left a moment ago is dropped; one to a number that is no
  player any more is an error.
- **Failing handlers:** on a host, an error in `net.on` for a player's message is logged and the match goes on, so one
  player's data cannot stop it for everybody. On a client and in `spark test` it is an error as usual.
- **Encryption:** everything after the greeting is encrypted and signed, with new keys for every connection: others on the
  way can neither read, change nor repeat it. A host also checks that a player really is at the address it writes from.
- **Behind a router:** other networks cannot reach a host at home by themselves. Two options of `net.host` change that, and
  `net.invite` is the line a player sends to friends:

  ```lua
  net.host({ public = true, open_port = true, server = "meet.example.com:7790" })
  function update()
      if net.reach and net.reach.code then code_label.text = "Code: " .. net.reach.code end
  end
  -- the friend, with the invite from a chat or the code read out aloud
  net.join(invite)
  net.join("K7QPXM", { server = "meet.example.com:7790" })
  ```

  `open_port` asks the router to let the port through (UPnP) and closes it at the end. It needs nothing else, but some
  routers refuse, and some providers give no public address. `server` names a meeting server, which works nearly always: it
  tells both sides where the other one is, so that they connect directly, and carries the encrypted traffic itself when
  that fails too (`net.relayed(peer)`). It cannot read or change anything. The players notice nothing of all this:
  `net.join` tries every way and takes the first that works.

  Spark runs no such server for you. Start one on any machine with a public address and an open UDP port, a small rented
  one is enough:

  ```
  spark relay --port 7790
  ```

  `--password` (or `SPARK_RELAY_PASSWORD`) lets only hosts in that have `server = "password@meet.example.com:7790"`; guests
  need none. Whoever has the game files can read a password in them. `--rate` limits each relayed player (1024 KB per
  second), `--rooms` the hosts (1000), `--no-relay` turns the relay off. Traffic it carries counts twice, in and out.
  When it is started again, the matches it carries go on after a second or two.
- **Whose host is it?** By default a client trusts whoever answers at the address. To be sure, give the host a lasting
  identity and the clients its public key:

  ```lua
  -- once, on the server: keep the secret private, publish net.host_key
  local secret = save.get("host_secret") or net.new_secret()
  save.set("host_secret", secret)
  net.host({ port = 7777, public = true, secret = secret })
  print(net.host_key)
  -- the clients
  net.join("play.example.com:7777", { key = "the printed key" })   -- another host there is refused
  ```

  In `spark test` players talk inside one process: `net.host_key` is nil and `key` is ignored.
- **Many players:** `max_players` goes up to 1000. The cost grows with players times objects in sight: give each player an
  object it owns, set `net.relevance`, and lower `net.send_rate` or `net.bandwidth` before raising the number. A game of
  that size belongs on a dedicated server (`spark serve`).
- **Voice chat:** `voice.talk = input.down("v")` sends what the microphone hears while the key is held; silence is not sent.
  Every player hears the others at once. The host decides who hears whom, and the packets of others never reach a player
  who may not hear them. It takes at most 75 voice packets a second from each player (speech is 50):

  ```lua
  voice.set("all", { range = 25, bend = true })
  net.on("join", function(player) voice.set(player, { at = avatars[player] }) end)
  if net.is_host then voice.route = function(from, to) return team[from] == team[to] end end
  function render()
      for _, player in voice.speakers() do draw.text(names[player], 20, 40 * player) end
  end
  ```

  `voice.set(player, { muted = true })` silences one player here, `{ volume = 0.5 }` makes them quieter, and `at = false`
  brings a voice back from the world. About 3 KB a second go up for each speaker, and down for each voice that is heard. The
  sound is some 80 ms late on a steady line and waits longer when packets come unevenly.
- **The host leaves, the match goes on:** with `net.host({ migrate = true })` a client takes over when the host closes its
  game or is silent for longer than a link takes to come back. Its number becomes 1, everybody else keeps theirs, and
  `net.on("migrate", ...)` runs on all sides with the number the new host had until then:

  ```lua
  net.on("migrate", function(player)
      scores[1], scores[player] = scores[player], nil     -- what the game keeps by player number moves with it
      if net.is_host then
          say("You are the host now")
          net.replicate(ball, { sync = { "color" }, validate = inside_field })   -- validate has to be set again
      end
  end)
  ```

  Replicated objects stay where they are, bodies are simulated by the new host with the speed they had, and `sync`,
  `always` and the owners stay as they were. What only the old host knew (variables of its scripts, objects that are not
  replicated) is gone, so keep what matters in `sync` fields or send it around. The next host is the longest-standing
  player others can reach at the address the host sees: in a local network that always works, over the internet that player
  needs a public address or a forwarded port. The new host learns the password and can decide anything, as any host does:
  for a ranked game use a dedicated server instead. `net.close({ migrate = false })` on the host ends the match for all.
- **Transport:** UDP (datagrams of at most 1200 bytes, bigger messages are split and put together again). Players in a browser come over WebSocket.
- `restart()` and saving `main.luau` close the connections (a new game starts). The editor's preview (Edit mode) has
  no network: `net.host` / `net.join` are an error there until you press Play.

### Replication

The host's objects can appear on every client and follow it, without messages:

```lua
-- host
local crate = spawn(Mesh.cube(), "orange", { name = "crate", body = { type = "dynamic" } })
net.replicate(crate, { sync = { "color" } })   -- sent to every client (also to those who join later)
crate:destroy()                                 -- gone on every client too
```

- The object and its children are sent as a scene document (meshes from files or primitives, prefabs, materials, bodies,
  scripts, tags). Meshes and textures made by code cannot be sent, nor can an object that takes more than 64 KiB with its
  children (some 300 plain ones): `net.replicate` says so. Replicate the parts of something large one by one.
- Thousands of objects go to a new player as fast as the connection takes them, in the order they were replicated. Until
  an object has arrived, `net.rpc` on it does nothing for that player.
- The transform (position to 1 mm, rotation, scale) always follows; `sync` lists other fields (`color`, script props
  ...). A field that does not exist is an error at `net.replicate`. Sync fields together must fit in 16,328 JSON bytes; send larger payloads separately.
- `net.send_rate` (20 per second), `net.bandwidth` (64 KiB per second per client; what does not fit waits),
  `net.interpolation` (0.1 s: clients show objects that much in the past, smoothly, also when states are lost) and
  `net.correction_speed` / `net.snap_distance` (how an owner's own body closes a gap with the host, below).
  The state budget carries over between sends (bounded burst); the dirty queue rotates between objects.
  Earlier baseline: 100 objects moving every frame took about 38 KiB/s per client; remeasure after scheduling changes.
- The host decides: on clients replicated bodies are kinematic and what a client writes to a replicated transform is
  overwritten. Scripts on replicated objects run everywhere: check `net.is_host`. `net.replicated(obj)` tells whether an
  object is replicated (on the host or a client).
- When motion stops, up to two position-only follow-ups tell observers to stop extrapolating. They share the
  normal state budget and carry the latest position, never a saved old pose. A periodic key frame still covers longer losses.
- Closing or losing a client session destroys its replicated copies. A subsequent session recreates its own copies.
- Message names that start with `spark:` belong to the engine.

**Objects a player moves** (its character): `net.replicate(obj, { owner = peer })`. That client moves the object itself on
the same frame as the key press, without waiting for the host (no lag), and sends the move 20 times a second together with
a move number; the host applies it and passes it to the others. `validate = function(peer, position, rotation) return ok end`
lets the host refuse a move (too fast, through a wall).

The host stays authoritative and the owner is corrected without a visible snap:

- Once per send the host acknowledges the newest move it applied, with the pose it has there, so the owner can measure how
  far its own prediction was off.
- A gap under `net.snap_distance` (4 m) is not a jump: the owner removes it over the next frames at `net.correction_speed`
  metres per second (20 by default; 0 = at once), position only. A lagging or lossy link therefore makes the body drift
  back, not jitter.
- A refused move, or a gap bigger than `net.snap_distance`, puts the body at the host's pose at once and forgets the moves
  the host never applied, so a refused move is never replayed. `net.correct(obj)` on the host does exactly that (a
  teleport, a respawn). With a current host and owner, a correction starts a new move stream:
  moves and acknowledgements already in flight cannot undo the respawn. A legacy protocol-5 peer
  still connects, but does not support this extra ordering guarantee.
- `net.prediction(obj)` reports `sequence` (the last acknowledged move number), `pending` (moves not confirmed yet),
  `error` (metres of the last measured disagreement) and `position` (the host's pose at that acknowledgement); nil for an
  object this client does not own.
`net.owner(obj)` is the owner (1 = the host). When the owner leaves, the host owns its objects.

**Shots (lag compensation):** a player aims at what it sees, and that is the past: others are drawn `net.interpolation`
late, and the message needs time to arrive. `net.rewind(peer, fn)` on the host puts the replicated objects where that
player saw them, runs `fn` and puts them back, so a ray inside hits what was under the crosshair:

```lua
-- client
net.send(1, "shot", { from = camera.position, dir = camera.forward, seen = net.view_tick })
-- host
net.on("shot", function(peer, shot)
    local hit = net.rewind(peer, function()
        return raycast(shot.from, shot.dir, 200, { ignore = players[peer] })
    end, { tick = shot.seen })
    if hit then hit.object:damage(10) end
end)
```

`tick` is optional: without it the host estimates it from the round trip. A client cannot reach back further than
`net.max_rewind` (0.5 s). The player's own objects stay where they are. Only what queries see moves: bodies keep their
speed and contacts. Check `from` against where the host has the player, as with every value from a client.

**RPCs:** `net.rpc(obj, "rpc_open", args...)` calls `rpc_open(self, peer, args...)` of the object's script on the other
side: from a client on the host, from the host on every client. Only methods whose names start with `rpc_` can be
called over the network, so a client cannot call anything else; `peer` says who called (check it, e.g.
`if peer ~= net.owner(self.object) then return end`).

**Relevance:** `net.relevance = 50` (metres): a client gets no *state updates* of objects farther than that from its
first owned object (they wait and are sent when they come near). The object itself still appears: the initial scene and
every `net.replicate` spawn are sent to a joining client whatever the distance, and `always = true` keeps its states
coming too.

**Dedicated server:** `spark serve path/to/game --port 7777` or `game.exe --serve --port 7777` runs the game in
real time without a window, GPU or sound. It does not start a match on its own. The read-only `net.dedicated`
is true from `start()`, even before `net.host`. It is false in a normal `--headless` run, editor Play and
`spark test`. Use `net.is_host` to ask whether a session is actually hosting.

For a repeatable local input sequence, add `--input controls.txt --frames 180` to either command.
For example, put `1 key down right` and `61 key up right` on separate lines. Events run once before
the numbered logic frame, starting at 1. Each process reads its own file. This scripts local controls,
not packet timing or remote input. Leave `--public` off for loopback testing.

```lua
function start()
    if net.dedicated then net.host({ port = 7777 }) end
end
```

`--port` overrides the port requested by `net.host`. The default bind is local to this PC. `--public` or
`public = true` listens on every IPv4 interface. The traffic is encrypted, but anyone who reaches the port can join: set a `password` for a private game.
Call `quit()` to stop. A script error exits with code 1.

## Discord Rich Presence

Shows what the player is doing on their Discord profile. Talks to the local Discord client over IPC on a
background thread, so it never stalls a frame, survives hot reload, and needs no Discord SDK or login. If Discord
is not running nothing happens; it connects by itself when Discord starts (checked every 15 s) and puts the
presence back if Discord restarts. Updates go out at most once per 4 s (Discord's rate limit), always the latest,
so calling `discord.set` every frame is fine.

Create an application at discord.com/developers/applications: its name is the "Playing ..." title, its
Application ID goes to `discord.connect`, images uploaded under Rich Presence -> Art Assets are referenced by key.

- `discord.connect(app_id)` - the Application ID (a string of digits); again with the same id does nothing
- `discord.set({ details, state, large_image, large_text, small_image, small_text, start, finish, buttons })` - all optional:
  `details` / `state` are the two text lines, `*_image` are art asset keys, `*_text` their tooltips,
  `start = true` shows time elapsed since the game started (or unix seconds, `os.time()`), `finish` a countdown to unix seconds,
  `buttons = { { label = "Steam", url = "https://..." } }` at most 2 (other players see them, not you)
- `discord.clear()` - remove the presence (still "Playing <app>"), `discord.shutdown()` - disconnect
- `discord.status()` -> `"off"`, `"connecting"` (Discord not found yet) or `"connected"`

Texts are cut to 128 characters. A presence Discord refuses (unknown image key, bad URL) is logged as a warning.
Engines built without the `discord` feature keep the global with no-op functions.

```lua
discord.connect("123456789012345678")
discord.set({ details = "Main menu", large_image = "logo", start = true })
```

## Platforms and versions

- **Same API everywhere.** Windows 10/11 x64 is the most played platform; Linux (X11 / Wayland) and macOS (Apple Silicon)
  run the same scripts. Paths and saves follow the OS. `spark build` makes
  a build for the OS it runs on, or for another one with `--for`; browsers have their own section below.
- **Mouse lock** (`input.lock_mouse`) uses the OS "locked" mode and falls back to "confined" where the platform has no
  locked mode; `input.mouse_delta` works either way. Test it on the OS you ship to.
- **No GPU needed** for `spark check` and `spark test`. `--headless --screenshot` needs an adapter (DirectX 12 / Vulkan /
  Metal); on Linux CI install software Vulkan (`mesa-vulkan-drivers`) or force one with `WGPU_BACKEND=vulkan|dx12|metal|gl`; `WGPU_ADAPTER_NAME` (a part of the name) picks one of several.
- **API versions.** The 1.x Luau compatibility guarantee starts with the first published stable 1.x release,
  not the 1.0 previews. After that, a breaking change requires a new major version. `spark check` reports a version
  mismatch or missing `spark` key under `notes`. Even if versions match, back up the game and compare its old
  definitions with `spark api compat docs/spark.d.luau` **before** `spark docs .`. See "Type checking".

## Web

`spark build --web path/to/game` (in the editor: **Build for the browser**, which also opens it) writes `dist/<Name>-web/`: a folder to put on a
site or upload to a store of browser games. It holds the page, the engine and `game/` with the game's files. The game is
the same: the same scripts, rendering, physics, sound and saves. It needs a browser with WebGPU; in another one the page
says so.

- **Try it:** `spark web path/to/game` makes the export and opens it in your browser. Opening `index.html` from the disk
  does not work, and on a site the page needs https: browsers give WebGPU to nobody else.
- **Files are downloaded before the game starts,** all of them. Keep the game small: compressed textures, `.ogg`, no
  unused files (`[build] exclude` in `game.toml`).
- **Saves** (`save`, `storage`, settings, achievements) are kept by the browser for this site. Clearing the site's data
  deletes them. Two games of one site need different `save_name`s.
- **Sound starts after the first click or key press.** Browsers allow it no earlier, so a menu with a "Play" button is a
  good first screen. The same goes for `window.fullscreen` and `mouse.locked`: change them after a click.
- **Esc releases the mouse** and leaves fullscreen, whatever the game does; read `mouse.locked` to show a pause menu.
- **`http`** follows the browser's rules: the other site has to allow yours (CORS).
- **`net.join`** works with a host that was started with `net.host({ web = true })`, on a computer or a server; a game in
  a browser cannot be the host. A page from https may connect only to a `wss://` address: put a server with a certificate
  (Caddy, nginx) in front of the host's port and join `"wss://play.example.com"`.
- **The microphone** (`mic`, `voice`) opens after the player allows it in the browser's question, on a page from https.
- **Files of the player:** `dialogs` opens the browser's window to pick a file; saving is a download.
- **What there is not:** threads (loading in the background still works, on the main thread), `.blend` files
  that were not exported, hot reload, and the tools of the console that need the disk. After the graphics driver
  restarts, the page has to be reloaded.
- **Building the engine yourself:** a release of Spark brings the engine for browsers in its `web` folder. A Spark built
  from sources compiles it on the first export: that needs Emscripten (`SPARK_EMSDK`) and wasm-bindgen 0.2.129
  (`SPARK_WASM_BINDGEN` or `PATH`). `spark build --web --engine-only --out DIR` makes such a folder. What is missing is
  reported before anything is written: `SPK-1406` (engine and sources), `SPK-1407` (Emscripten), `SPK-1408`
  (wasm-bindgen).

How it is built: `docs/dev/adr/0016-experimental-web-target.md`.

## Window

- `window.fullscreen` (read/write, borderless), `window.title` (read/write; nil = game title), `window.width`, `window.height` (pixels, read-only)
- `window:resize(width, height)` requests a content size in logical pixels. `window:min_size(width, height)` sets the minimum
  and `window:min_size()` clears it. The window manager applies these requests.
- `window.borderless = true` takes away the title bar and frame. Draw your own bar and call `window:drag()` when the mouse
  is pressed on it: the window then follows the mouse.
- For a settings menu: `window.vsync`, `window.max_fps` (nil = no limit), `graphics.quality = "low" | "medium" | "high" | "ultra"`
- `window.cursor = "crosshair"` (`"none"` hides it), `window:cursor_image("ui/hand.png", 32, 0.2, 0)`

More windows, for a map on the second monitor, a control panel or a tool:

```lua
local map = window:open({ title = "Map", width = 480, height = 480, monitor = 2 })
cameras.add({ target = map, position = vector.create(0, 200, 0), rotation = vector.create(-math.pi / 2, 0, 0), ortho = 150 })

local panel = window:open({ title = "Panel", width = 320, height = 200, on_top = true })
function render()
    ui.surface(panel, { background = "#202028" }, function()
        if ui.button("gate", 16, 16, 140, 32, "Open the gate") then open_gate() end
    end)
end
```

- A window shows its texture, which always has the size of its content. Draw into it with a camera (`target = map`) or with
  `ui.surface(panel, ...)`, not both. `ui.surface` counts in logical pixels, takes the mouse of that window and does nothing
  once the window is closed.
- `map.open` turns false when the player closes it. With `ask_close = true` the button only sets `map.close_asked` for a
  frame: save the work first, then `map:close()`.
- `map:mouse()`, `map:mouse_pressed("left")`, `map.wheel` are the mouse over that window; `input.mouse()` stays with the main
  one. Keys come through `input` whichever window has the focus.
- `window:monitors()` lists the monitors: `{ name, x, y, width, height, scale, primary }`.
- Closing the main window ends the game. While it is minimized the others keep their last picture. A game that starts again
  (a changed script, `restart()`) and opens windows with the same titles gets the ones on the screen, in their places.
- Screenshots and recordings show the main window. In a test: `test.window_mouse(map, 20, 30)`, `test.window_button`,
  `test.window_wheel`, `test.window_resize`, `test.window_close`.

## Achievements and leaderboards

```lua
achievements.define({
    first_blood = { title = "First blood", description = "Win a fight", data = { icon = "icons/sword.png" } },
    hunter = { title = "Hunter", description = "Hunt down 100 wolves", goal = 100 },
})
achievements.on_unlock(function(a) toast(a.title) end)      -- draw it your way

achievements.unlock("first_blood")
achievements.add("hunter")                                  -- one more; unlocked at 100
```

`achievements.list()` gives all of them with `progress`, `unlocked` and `time` for a page of the menu. The progress is in
`progress.json` next to the save file: a new game or `save.clear()` does not take it away.

```lua
local board = leaderboard.open("race", { order = "low", size = 20 })     -- the lowest time is the best
local place = board:submit("Ann", 61.4, { car = "red" })                  -- 1, or nil when the time is not in the best 20
for _, line in board:top(10) do print(line.place, line.player, line.score) end
```

One table for all players needs a server of yours. `spark scores` is a small one:

```
spark scores scores.json --board race:low --board points --port 8090
```

```lua
local board = leaderboard.online("https://scores.example.com", "race")   -- the host is in http_hosts of game.toml
local answer = board:submit("Ann", 61.4)                                  -- a Loading
local top = board:top(10)
function update()
    if top.ready then lines = top:get() end
end
```

- It keeps the best result of every player. The first result under a name binds the name to that copy of the game: nobody
  else can change it. Only the boards named with `--board` exist
- It listens on this computer only (`--listen 0.0.0.0` opens it) and speaks plain HTTP: put it behind a web server with a
  certificate (Caddy, nginx), the game accepts only `https://` outside of localhost
- One address has at most 8 requests open at a time, and each may take 10 seconds. A web server on the same computer or in
  the same local network has no such limit
- The score is what the game says, and a changed game can say anything. Where that matters, let your game server count and
  submit the results
- Any server can take its place: `GET /boards/<name>?limit=10[&around=<player>]` answers a list of
  `{ place, player, score, time, data }`, `POST /boards/<name>` with `{ player, score, data, key }` answers `{ place, score, best }`,
  an error is another status with `{ error }`

## Mods

With `mods = true` in `game.toml` a finished game takes files that were not there when it was built: mods of players, or
add-ons of your own. A mod is a folder with a `mod.toml`, or that folder packed into one file with
`spark pack my-mod` (`my-mod.sparkmod`). It lies in `mods/` next to the game or in the player's own folder
(`mods.folder()`), which survives an update of the game.

```toml
# mod.toml
id = "night-city"        # small letters, digits, - and _
name = "Night City"
version = "1.2"
author = "Ann"
description = "Lights and rain"
requires = ["lamp-pack"] # not loaded without them
load_after = ["base-fix"] # only the order
```

- Its files are seen as `mods/<id>/...`: `Texture.load("mods/night-city/sign.png")`, `scene.load("mods/night-city/map.scene")`.
- What lies under `replace/` stands in for the game's file of the same name: `replace/assets/hero.png` is loaded wherever
  the game asks for `assets/hero.png`. A later mod wins. `game.toml` cannot be replaced, so a mod reaches no host the
  game does not name.
- Nothing of a mod runs by itself. The game decides when, and what it gives the mods to work with:

```lua
for _, mod in mods.list() do
    if mod.main then
        local ok, result = pcall(require, mod.main) -- init.luau of the mod
        if not ok then print(`mod {mod.name}: {result}`) end
    end
end
mods.enable("night-city", false) -- from the next start on; for a list of mods in the menu
```

A script of a mod may do what a script of the game may, saves included: tell players to take mods only from people they
trust. A broken mod is written to the log and left out. Files in a mod folder reload while the game runs, as the game's
own do; `spark build` leaves the `mods/` folder out. In a network game compare `id` and `version` of the lists when a
player joins. Checks and tests run without mods. Not in the browser.

## Native code

For the few places where Luau is too slow, or for a library that exists only in C, a game can have modules in C, C++ or Rust:

```sh
spark native new crowd          # native/crowd/ with a Rust project (--cpp or --c for the others)
spark native build              # makes native/bin/windows-x86_64/crowd.dll (or .so, .dylib)
```

```rust
fn add(call: &mut Call) -> Result<(), String> {
    let sum = call.number(0) + call.number(1);
    call.give(sum);
    Ok(())
}
spark_native::module!(|m: &mut Module| {
    m.add("add", "nn", add);        // takes two numbers
});
```

```lua
local crowd = native.load("crowd")
print(crowd.add(2, 3))
```

- **What passes:** nil, booleans, numbers, vectors, strings, buffers, Objects and functions; not tables. A buffer is the way
  to give many values at once: what the module writes into it is there for the script afterwards. The same call can read
  and move objects, cast rays and call the functions it was given. `spark_native.h` and `spark_native.rs` in the folder of
  the module describe all of it.
- **Mistakes:** wrong arguments never reach the module, an `Err`, a panic or `spark->fail` is an error in the script. A bad
  pointer ends the whole game, as in any program; the crash report names the modules that were loaded.
- Functions run on the thread of the game: a long one stops the picture. Start a thread of your own and ask for the result
  with a second function.
- A module that was built again starts the game again. Its memory stays for as long as the same file is used.
- C and C++ files of the folder are compiled together (Visual Studio Build Tools on Windows, `c++` elsewhere; `CC` and `CXX`
  change it). A larger project keeps its own build and puts its library into `native/bin/<platform>/`, with the libraries
  it needs next to it.
- **Safety:** native code can do anything a program can. A project from somebody else does not run its libraries until you
  allow them with `spark native trust`, and again when they change. Mods can neither bring native code nor replace yours.
- `spark build` packs the libraries of the system it builds for, without the sources. For another system (`--for`) put its
  libraries into `native/bin/` first, like `native/bin/linux-x86_64/`. A signed macOS app refuses libraries that are not signed by you: sign them before
  the build. Not in the browser.

## FMOD and Wwise

A game can play the banks of FMOD Studio 2.02 / 2.03 or Wwise beside Spark's own sound. Both are licensed products: Spark
has nothing of them, you bring the libraries from your own copy and answer for its licence.

```toml
[middleware]
engine = "fmod"          # or "wwise"
banks = "banks"          # folder of the banks in the game
version = "2.02.20"      # FMOD: the exact version of the libraries; left out, Spark finds it out
channels = 256           # voices at most
live_update = false      # FMOD Studio may connect to the running game; never in a built one
```

**FMOD.** Put the two libraries of the FMOD Engine into `native/bin/<system>/`: `fmod.dll` and `fmodstudio.dll` for
`windows-x86_64`, `libfmod.so` and `libfmodstudio.so` for `linux-x86_64`, the two `.dylib` for `macos-aarch64`. Export the banks
into the folder of banks, `Master.strings.bank` with them: it holds the names.

**Wwise.** It has only a C++ interface, so a small bridge is compiled against your SDK. `spark native new --wwise` puts its source into
`native/spark_wwise/`. Set the variable `WWISESDK` to the SDK folder, look through `flags-<system>.txt` (paths, plug-ins of your
project) and run `spark native build`. Load `Init` before the other banks.

Then allow the libraries once with `spark native trust`, as any native code.

```lua
middleware.load("Master"); middleware.load("Master.strings"); middleware.load("Cars")
local engine = middleware.start("event:/Cars/Engine", { at = car, parameters = { rpm = 800 } })
function update(dt) engine:set("rpm", 800 + car_speed * 90) end

middleware.set("surface", "gravel", car)          -- everything on the car, now and later
middleware.set("weather", 0.7)                    -- the whole game
middleware.bus("vca:/Music"):set_volume(0.5)
middleware.listeners({ player1, player2 })        -- split screen
on("middleware_ended", function(event) if event == engine then print("silence") end end)
on("middleware_marker", function(event, name, seconds) print(name) end)
```

- An event `at` an object follows it with its place, direction and speed. If the object is destroyed the sound goes on where it
  was; stop it yourself. The camera hears, unless `middleware.listeners` names others.
- `event:stop()` lets it fade as it was made, `event:stop(true)` cuts it. All others end when the game restarts.
- Events stand still while the game is paused (`time.scale = 0`), except those with `always = true`. The editor's pause and the debugger stop all sound.
- Strings are labels in FMOD. In Wwise `middleware.set(group, name)` is a state, with an object it is a switch, numbers are game
  parameters. An event of Wwise has no `volume` and `pitch`, and a bus is changed by a game parameter, as Wwise wants it.
- `middleware.ready()` says whether it can start, so a game can go on without: `local ok, why = middleware.ready()`.
- `spark build` ships the libraries of the system it builds for, and the banks. Banks are read into memory. What Wwise streams
  from separate `.wem` files needs files on the disk: build with `--loose`, or keep it in the banks.
- With `--headless` and `--mute` FMOD runs without a device, Wwise with its volume at zero.
- Spark's own `sound` works as before; the two do not share buses, effects or occlusion.
- Not in the browser: `middleware.ready()` is false there, and `spark build --web` stops with a message.

## Console

Press the key left of 1 for the console: it shows what the game prints and takes commands. `help` lists them, Tab completes, up and
down walk the history. While the game is made, a line that starts with `=` runs as Luau: `=player.position`.

```lua
console.command("give", function(item, count)
    print("gave", item, tonumber(count) or 1)
end, { help = "Puts an item in the bag", usage = "<item> [count]", cheat = true, complete = function() return { "sword", "apple" } end })

console.setting("bots", 4, { min = 0, max = 16, help = "Computer players", changed = function(n) print("bots", n) end })

function update()
    if console.get("bots") > 0 then --[[ ... ]] end
end
```

`console.run("bots 8; give sword")` runs a line from a script. A finished build has the console off: `console.enabled = true` lets
players open it, `console.cheats = true` allows cheats.

## Debug overlay

F1 shows an overlay with FPS, frame time (min / max / average over 120 frames), GPU name, object count,
draw calls and triangles of the last frame. The same `debug` table still holds the standard Luau
library (`debug.traceback()`, `debug.info(...)`).

- `debug.enabled` (read/write), `debug.toggle()` -> new state
- `debug.hotkey = false`: F1 no longer toggles the overlay (games that use F1 themselves)
- `debug.show_fps`, `debug.show_gpu`, `debug.show_scene`, `debug.show_physics` (read/write sections)
- `debug.fps`, `debug.frame_time` (ms, read-only), `debug.avg_frame_ms()`
- `debug.add_line(text, color="white")`: extra line for this frame only (call it every frame); `debug.clear_lines()`

Unknown fields and writes to read-only ones are errors.

## Misc

- `print(...)` -> engine log `[script] ...`
- `dump_scene()` -> text with every object, position, rotation, bounds (same as `--dump-scene`)
- `quit()`
- `restart()` - clears the scene and runs `start()` again at the next frame (like a hot reload; works in shipped builds). Bus and
  master volumes, effects, pauses and `Font.fallbacks` are as at the first start: apply saved settings in `start()`.
  The 11th consecutive restart request stops the script with an error.

## Example

```lua
local player

function start()
    background("sky")
    fog("sky", 20, 60)
    local ground = spawn(Mesh.plane(50), Material.checker("#6fae4f", "#5d9a42", 25))
    player = spawn(Mesh.cube(), "orange", { name = "player" })
    player:place_on(ground)
end

function update(dt)
    local move = vec3(0, 0, 0)
    if input.down("w") then move += vec3(0, 0, -1) end
    if input.down("s") then move += vec3(0, 0, 1) end
    if input.down("a") then move += vec3(-1, 0, 0) end
    if input.down("d") then move += vec3(1, 0, 0) end
    player.position += normalize(move) * 5 * dt
    camera.position = player.position + vec3(0, 4, 7)
    camera:look_at(player)
end
```

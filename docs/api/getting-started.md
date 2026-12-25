# Getting started

> Create, run, check and build a game; conventions; script callbacks; a complete example.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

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

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


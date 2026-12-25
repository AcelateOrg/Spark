# Saving, window and platform

> Save slots, concurrent writes, `--save-file`, platforms, the window, the debug overlay and remaining globals.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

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

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `middleware` (table)

FMOD Studio or Wwise with your own libraries (see "FMOD and Wwise" in the guide). The first call starts the engine that
`[middleware]` of game.toml names, and is an error when it cannot. Events: `on("middleware_ended", fn(event))`,
`on("middleware_marker", fn(event, name, seconds))`, `on("middleware_beat", fn(event, bar, beat, tempo))`.

```luau
middleware.ready() -> (boolean, string?)
middleware.engine() -> (string?, string?)
middleware.load(bank: string) -> boolean
middleware.unload(bank: string) -> boolean
middleware.banks() -> { string }
middleware.start(event: string, options: SoundEventOptions?) -> SoundEvent
middleware.set(name: string, value: number | string | boolean, object: Object?)
middleware.bus(path: string) -> SoundEventBus
middleware.listeners(objects: { Object }?)
middleware.volume(volume: number?) -> number
middleware.suspend(on: boolean?)
```

- `ready`: Starts the engine. False and the reason when that fails, instead of an error.
- `engine`: "fmod" or "wwise" and its version; nil before it was started.
- `load`: Loads a bank of the folder of banks: "Master", "Init", "cars/Engines". False if it was loaded already.
- `unload`: Ends the events that need it. False if it was not loaded.
- `banks`: Files of the loaded banks.
- `set`: A parameter of the whole game (a string is a label; Wwise: a state), or of everything on an object, also of events that start there later (a string is a label; Wwise: a switch).
- `listeners`: Who hears, at most 8: one for each player of a split screen. Without a list, the camera.
- `volume`: Reads or sets the volume of all it plays.
- `suspend`: Lets the sound device go, and time stands still; `false` goes on.

### `SoundEvent` (class)

An event of FMOD or Wwise that was started. When it has ended, writing to it does nothing.

```luau
soundEvent.read event: string?
soundEvent.read playing: boolean
soundEvent.paused: boolean
soundEvent.volume: number
soundEvent.pitch: number
soundEvent.time: number
soundEvent:set(name: string, value: number | string | boolean)
soundEvent:stop(now: boolean?) -> boolean
```

- `read event`: Its name; nil when it has ended.
- `volume`: FMOD only.
- `pitch`: FMOD only.
- `time`: Seconds from its start; writing jumps there.
- `set`: A parameter of this event alone; a string is a label (Wwise: a switch of its object).
- `stop`: Ends it with the fade it was made with, or at once. False if it had ended already.

### `SoundEventBus` (class)

A bus ("bus:/Music") or a VCA ("vca:/Voices") of FMOD. In Wwise a bus follows a parameter: use `middleware.set`.

```luau
soundEventBus:set_volume(volume: number)
soundEventBus:pause(on: boolean?)
soundEventBus:mute(on: boolean?)
soundEventBus:stop(now: boolean?)
```

- `stop`: Ends every event in it.

### `SoundEventOptions` (type)

```luau
type SoundEventOptions = { at: (Object | vector)?, parameters: { [string]: number | string | boolean }?, volume: number?, pitch: number?, paused: boolean?, always: boolean?, }
```

- `at`: `(Object | vector)?` - An object it follows, or a point of the world. Without it the event is heard the same everywhere.
- `parameters`: `{ [string]: number | string | boolean }?` - Values it starts with: numbers, or labels (Wwise: switches).
- `volume`: `number?` - FMOD only. Default 1.
- `pitch`: `number?` - FMOD only. Default 1.
- `paused`: `boolean?`
- `always`: `boolean?` - Goes on while the game is paused. Default false.

### `save` (table)

```luau
save.set(key: string, value: any)
save.get<T>(key: string, default: T?) -> T
save.has(key: string) -> boolean
save.delete(key: string) -> boolean
save.clear()
save.keys() -> { string }
save.flush()
save.path() -> string?
save.version() -> number
save.migrate(version: number, steps: { [number]: (data: { [string]: any }) -> { [string]: any }? }) -> number
```

- `set`: Store a value in this game's slot. Changes are batched at frame end; nil removes the key.
- `get`: Read a stored value or the supplied default if the key is absent.
- `has`: Whether this slot contains the key.
- `delete`: Remove a key and return whether it was present.
- `clear`: Remove game keys but keep the migration version.
- `flush`: Wait for writes. Raises on I/O failure or if another player changed this slot on disk.
- `path`: The file backing this slot, or nil for an in-memory headless run.
- `version`: the data version stored with the save (0 for a save that never ran save.migrate)
- `migrate`: upgrades old saves: the function steps[v] gets the data and turns version v-1 into v (change data in place or return a new table); runs the missing steps in order, all or nothing, and stores `version`. A save from a newer game is an error and is never overwritten

### `data` (table)

Tables of weapons, items and levels: `*.data.toml` files, which Spark Editor shows as a table. The rows are read-only.

```luau
data.load(path: string) -> { [string]: any }
data.list(path: string) -> { any }
```

- `load`: the rows by id: data.load("weapons.data.toml").sword.damage. An unknown id is an error; rawget(rows, id) gives nil.
- `list`: the rows in the order of the file

### `console` (table)

The console over the running game: ` opens it. `help` lists what it knows, Tab completes, `=` before a line runs it as Luau while the
game is made. While it is open the game gets no input.

```luau
console.command(name: string, action: (...string) -> any, opts: ConsoleCommandOptions?)
console.setting(name: string, value: boolean | number | string, opts: ConsoleSettingOptions?)
console.get(name: string) -> any
console.set(name: string, value: boolean | number | string)
console.run(line: string) -> boolean
console.print(...any)
console.clear()
console.names() -> { string }
console.enabled: boolean
console.open: boolean
console.key: Key
console.cheats: boolean
```

- `command`: the words after the name arrive as strings; what the function returns is printed
- `setting`: a value to read and change by name; the first value decides whether it is a switch, a number or a text
- `run`: as if it was typed; `;` separates commands. False when one failed.
- `enabled`: whether the key opens it: true while the game is made, false in a build until the game says otherwise

### `ConsoleCommandOptions` (type)

```luau
type ConsoleCommandOptions = { help: string?, usage: string?, cheat: boolean?, complete: ((word: string) -> { string })?, }
```

- `help`: `string?`
- `usage`: `string?` - the words after the name, like "<item> [count]"
- `cheat`: `boolean?` - works only while console.cheats is true
- `complete`: `((word: string) -> { string })?` - what Tab offers for the word being typed

### `ConsoleSettingOptions` (type)

```luau
type ConsoleSettingOptions = { help: string?, min: number?, max: number?, options: { string }?, cheat: boolean?, changed: ((value: any) -> ())?, }
```

- `help`: `string?`
- `min`: `number?`
- `max`: `number?`
- `options`: `{ string }?` - the only texts it may be
- `cheat`: `boolean?`
- `changed`: `((value: any) -> ())?` - called after the value changed

### `window` (table)

```luau
window.open(self: any, options: WindowOptions?) -> GameWindow
window.monitors(self: any) -> { MonitorInfo }
window.fullscreen: boolean
window.borderless: boolean
window.drag(self: any)
window.title: string?
window.width: number
window.height: number
window.resize(self: any, width: number, height: number)
window.min_size(self: any, width: number?, height: number?)
window.vsync: boolean
window.max_fps: number?
window.cursor: string
window.cursor_image(self: any, image: Texture | string, size: number?, x: number?, y: number?)
```

- `open`: one more window, at most 16; not in the browser. In headless runs nothing is shown, the rest works
- `monitors`: empty in headless runs
- `borderless`: no title bar and frame of the system, for a program that draws its own
- `drag`: call it while the left mouse button goes down: the window follows the mouse
- `resize`: request a content size in logical pixels (the window manager may adjust it)
- `min_size`: platform minimum in logical pixels; omit both dimensions to clear
- `vsync`: wait for the monitor (the start value is `vsync` of game.toml); `--no-vsync` wins
- `max_fps`: most frames per second, nil = no limit; `--max-fps` wins
- `cursor`: the mouse cursor: "default", "none" (hidden), "pointer", "text", "move", "grab", "grabbing", "crosshair", "wait", "progress", "help", "not-allowed", "all-scroll", "ew-resize", "ns-resize", "nwse-resize", "nesw-resize", "zoom-in", "zoom-out", "copy"
- `cursor_image`: a picture as the cursor, `size` logical pixels high (default 32, at most 128); x and y are the point that clicks, 0..1

### `WindowOptions` (type)

```luau
type WindowOptions = { title: string?, width: number?, height: number?, x: number?, y: number?, resizable: boolean?, borderless: boolean?, on_top: boolean?, fullscreen: boolean?, monitor: number?, ask_close: boolean?, }
```

- `title`: `string?`
- `width`: `number?` - content size in logical pixels, default 640 x 480
- `height`: `number?`
- `x`: `number?` - top left corner in pixels of the desktop; default: the system chooses, or the middle of `monitor`
- `y`: `number?`
- `resizable`: `boolean?`
- `borderless`: `boolean?`
- `on_top`: `boolean?` - stays above other windows
- `fullscreen`: `boolean?` - covers `monitor`, a number in window:monitors(), or the one it is on
- `monitor`: `number?`
- `ask_close`: `boolean?` - the close button sets `close_asked` and the game decides; without it the window closes

### `MonitorInfo` (type)

```luau
type MonitorInfo = { name: string, x: number, y: number, width: number, height: number, scale: number, primary: boolean }
```

- `name`: `string`
- `x`: `number`
- `y`: `number`
- `width`: `number`
- `height`: `number`
- `scale`: `number`
- `primary`: `boolean`

### `GameWindow` (class)

One more window of the system. It shows its texture: give the window to a camera as `target` or to `ui.surface`.
Once it is closed, changes to it do nothing. Keys come through `input`, whichever window of the game has the focus.

```luau
gameWindow.read open: boolean
gameWindow.read texture: Texture?
gameWindow.read width: number
gameWindow.read height: number
gameWindow.read scale: number
gameWindow.read focused: boolean
gameWindow.read close_asked: boolean
gameWindow.read wheel: number
gameWindow.title: string
gameWindow.ask_close: boolean
gameWindow.borderless: boolean
gameWindow.on_top: boolean
gameWindow.fullscreen: boolean
gameWindow.monitor: number?
gameWindow:close() -> boolean
gameWindow:resize(width: number, height: number)
gameWindow:move(x: number, y: number)
gameWindow:focus()
gameWindow:mouse() -> (number?, number?)
gameWindow:mouse_down(button: MouseButton?) -> boolean
gameWindow:mouse_pressed(button: MouseButton?) -> boolean
gameWindow:mouse_released(button: MouseButton?) -> boolean
```

- `read texture`: always as large as the content
- `read width`: pixels; `scale` of them make a logical pixel
- `read close_asked`: true for one frame after a click on the close button
- `close`: false when it was already closed
- `resize`: content size in logical pixels
- `move`: pixels of the desktop
- `mouse`: pixels of the content; nothing while the mouse is not over this window

### `storage` (table)

```luau
storage.read_text(name: string) -> Loading
storage.write_text(name: string, text: string) -> Loading
storage.list() -> Loading
storage.remove(name: string) -> Loading
```

### `crashes` (table)

Reports of crashes of the engine on this computer. Nothing is sent by itself: ask the player, then use http.post.

```luau
crashes.last() -> { time: number, text: string }?
crashes.clear()
crashes.note(key: string, value: string?)
```

- `last`: the newest report (time = unix time, seconds), nil when there is none
- `clear`: deletes the reports, after they were sent or refused
- `note`: a line for the next report: the level, the quest, the number of players; nil removes it

### `recording` (table)

A video (.avi) of what the game shows and plays, in the folder of its files on this computer. Not in the browser.

```luau
recording.start(opts: { name: string?, fps: number?, quality: number?, sound: boolean? }?) -> string
recording.stop()
recording.active: boolean
recording.path: string?
recording.time: number
recording.error: string?
```

- `start`: begins a video and gives its path; `name` without a folder (default clip-<time>), 60 pictures per second, quality 1 to 100 (default 90), sound true. A recording that runs is finished first.
- `path`: the file being written
- `time`: seconds in it
- `error`: why the last one ended early or could not begin

### `achievements` (table)

What the player reached. Kept in a file of its own: `save.clear` and other save slots do not touch it.

```luau
achievements.define(list: { [string]: AchievementOptions })
achievements.unlock(id: string) -> boolean
achievements.add(id: string, by: number?) -> boolean
achievements.set(id: string, progress: number) -> boolean
achievements.get(id: string) -> Achievement
achievements.list() -> { Achievement }
achievements.on_unlock(f: (achievement: Achievement) -> ())
achievements.reset(id: string?)
```

- `define`: adds achievements by id; again with the same id changes its texts and goal, not the progress
- `unlock`: each of the three returns true when the achievement was unlocked by this very call; progress never goes back
- `reset`: forgets the progress of one or of all

### `AchievementOptions` (type)

```luau
type AchievementOptions = { title: string?, description: string?, goal: number?, hidden: boolean?, order: number?, data: any?, }
```

- `title`: `string?` - default: the id
- `description`: `string?`
- `goal`: `number?` - how much progress unlocks it (default 1)
- `hidden`: `boolean?` - for your list: do not say what it is before it is unlocked
- `order`: `number?` - place in achievements.list(); without it after the others, by id
- `data`: `any?` - anything the game keeps with it: a picture, points

### `Achievement` (type)

```luau
type Achievement = { id: string, title: string, description: string, goal: number, progress: number, hidden: boolean, unlocked: boolean, time: number?, data: any?, }
```

- `id`: `string`
- `title`: `string`
- `description`: `string`
- `goal`: `number`
- `progress`: `number`
- `hidden`: `boolean`
- `unlocked`: `boolean`
- `time`: `number?` - when it was unlocked, as os.time()
- `data`: `any?`

### `leaderboard` (table)

```luau
leaderboard.open(name: string, opts: { order: ("high" | "low")?, size: number?, best: boolean? }?) -> Leaderboard
leaderboard.online(url: string, name: string) -> OnlineLeaderboard
```

- `open`: a table of results on this computer. order: "high" (default) or "low" puts the best first; size: lines kept (default 100); best = true keeps one line for a player
- `online`: a table on your server (`spark scores`), one line for a player. Its host must be in http_hosts of game.toml

### `Score` (type)

```luau
type Score = { place: number, player: string, score: number, time: number, data: any? }
```

- `place`: `number`
- `player`: `string`
- `score`: `number`
- `time`: `number`
- `data`: `any?`

### `Leaderboard` (class)

A table of results on this computer (`leaderboard.open`).

```luau
leaderboard.name: string
leaderboard:submit(player: string, score: number, data: any?) -> number?
leaderboard:top(count: number?) -> { Score }
leaderboard:around(player: string, count: number?) -> { Score }
leaderboard:place(player: string) -> number?
leaderboard:clear()
```

- `submit`: adds a result; returns its place, or nil when it is below the last line kept. Of equal results the first one stands higher
- `top`: the best lines (default 10)
- `around`: lines around a player (default 5); empty when the player is not there

### `OnlineLeaderboard` (class)

A table of results on a server (`leaderboard.online`). Every method returns a Loading: `:get()` gives the answer.

```luau
onlineLeaderboard:submit(player: string, score: number, data: any?) -> Loading
onlineLeaderboard:top(count: number?) -> Loading
onlineLeaderboard:around(player: string, count: number?) -> Loading
```

- `submit`: answers { place: number, score: number, best: boolean }: the player's place and best score, and whether it is this one
- `top`: both answer { Score }

### `mods` (table)

Mods the player added (mods = true in game.toml).

```luau
mods.list() -> { ModInfo }
mods.enable(id: string, on: boolean?) -> boolean
mods.folder() -> string?
```

- `list`: in the order they were loaded
- `enable`: turns a mod on or off from the next start; false when there is no such mod
- `folder`: where the player puts mods on this computer

### `native` (table)

Functions of the game written in C, C++ or Rust (see "Native code" in the guide).

```luau
native.load(name: string) -> { [string]: (...any) -> ...any }
native.platform: string
```

- `load`: the functions of native/bin/<platform>/<name>.dll (.so, .dylib); an error when it is missing, was not built on this computer and not allowed with `spark native trust`, or in the browser
- `platform`: "windows-x86_64", "linux-x86_64", "macos-aarch64", "web", ...

### `ModInfo` (type)

```luau
type ModInfo = { id: string, name: string, version: string, author: string, description: string, folder: string, main: string?, enabled: boolean, loaded: boolean, problem: string?, }
```

- `id`: `string`
- `name`: `string`
- `version`: `string`
- `author`: `string`
- `description`: `string`
- `folder`: `string` - its files inside the game: "mods/<id>"
- `main`: `string?` - for require: its init.luau; nil when it has none or is not loaded
- `enabled`: `boolean` - the player's choice, from the next start on
- `loaded`: `boolean` - part of this run
- `problem`: `string?` - why an enabled mod is not loaded

### `debug` (table)

Spark's debug overlay merged with the standard Luau debug library.

```luau
debug.enabled: boolean
debug.hotkey: boolean
debug.show_fps: boolean
debug.show_gpu: boolean
debug.show_scene: boolean
debug.show_physics: boolean
debug.fps: number
debug.frame_time: number
debug.toggle() -> boolean
debug.avg_frame_ms() -> number
debug.add_line(text: string, color: ColorLike?)
debug.clear_lines()
debug.traceback(message: string?, level: number?) -> string
debug.info(...any) -> ...any
```

- `fps`: read-only
- `frame_time`: read-only (ms)

### `quit` (function)

```luau
quit()
```

### `restart` (function)

```luau
restart()
```


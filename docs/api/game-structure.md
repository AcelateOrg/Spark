# Game structure, time and events

> The game folder and modules; timers, tasks and waits; events; vectors and math.

Spark 1.0.0. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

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
(`name`, `version`, optional `spark` and `description`) and `init.luau`. Only Luau and assets: a package runs in the
same sandbox as the game.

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
```

```toml
# game.toml (written by spark add)
registry = "https://host/index.git"            # or a local folder; the default is a placeholder, not a real host

[dependencies]
ui-kit = { git = "https://host/ui-kit.git", rev = "v1.2.0", version = "^1.2" }
dialogue = { path = "../shared/dialogue" }
```

A registry index is a folder (or git repository) with `index.toml`:

```toml
[[package]]
name = "ui-kit"
description = "Buttons and panels"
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
| `lerp(a, b, t)` | numbers or vectors |
| Luau built-ins | `math.sin`, `math.clamp`, `math.random`, `math.rad`, `math.pi`, ... |

Random numbers are reproducible with `--seed N` (restarts reseed too). Headless runs, `spark check` and `spark test` use seed 0 unless you pass `--seed`; windowed runs stay random.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `vec3` (function)

```luau
vec3(x: number?, y: number?, z: number?) -> vector
```

### `length` (function)

```luau
length(v: vector) -> number
```

### `normalize` (function)

```luau
normalize(v: vector) -> vector
```

### `dot` (function)

```luau
dot(a: vector, b: vector) -> number
```

### `cross` (function)

```luau
cross(a: vector, b: vector) -> vector
```

### `distance` (function)

```luau
distance(a: vector, b: vector) -> number
```

### `lerp` (function)

```luau
lerp<T>(a: T, b: T, t: number) -> T
```

### `after` (function)

```luau
after(seconds: number, fn: () -> (), owner: Object?) -> Timer
```

### `every` (function)

```luau
every(seconds: number, fn: (n: number) -> (), opts: (number | { times: number?, owner: Object? })?) -> Timer
```

### `next_frame` (function)

```luau
next_frame(fn: () -> (), owner: Object?) -> Timer
```

### `after_frames` (function)

```luau
after_frames(n: number, fn: () -> (), owner: Object?) -> Timer
```

### `task` (function)

```luau
task(fn: (...any) -> (), ...: any) -> Task
```

### `wait` (function)

```luau
wait(seconds: number?) -> number
```

### `wait_frames` (function)

```luau
wait_frames(n: number?)
```

### `wait_until` (function)

```luau
wait_until(condition: () -> boolean, timeout: number?) -> boolean?
```

### `wait_event` (function)

```luau
wait_event(name: string, timeout: number?) -> ...any
```

### `on` (function)

```luau
on(name: string, fn: (...any) -> ...any, opts: ListenerOptions?) -> Listener
```

### `once` (function)

```luau
once(name: string, fn: (...any) -> ...any, opts: ListenerOptions?) -> Listener
```

### `emit` (function)

```luau
emit(name: string, ...: any) -> boolean
```

### `emit_later` (function)

```luau
emit_later(name: string, ...: any)
```

### `off` (function)

```luau
off(listener: Listener | string)
```

### `Timer` (class)

```luau
timer.active: boolean
timer.paused: boolean
timer.remaining: number
timer:cancel()
timer:pause()
timer:resume()
```

### `Task` (class)

```luau
task.status: "running" | "waiting" | "done" | "cancelled" | "failed"
task.alive: boolean
task:cancel()
```

### `Listener` (class)

```luau
listener.active: boolean
listener:off()
```

### `ListenerOptions` (type)

```luau
type ListenerOptions = { priority: number?, owner: Object?, once: boolean? }
```

- `priority`: `number?`
- `owner`: `Object?`
- `once`: `boolean?`


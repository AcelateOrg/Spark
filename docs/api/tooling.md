# Diagnosis and scenario tests

> Diagnosis codes, the scene map and headless scenario tests.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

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

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `test` (table)

Exists only in files under tests/ run by `spark test`.

```luau
test.press(key: Key)
test.release(key: Key)
test.tap(key: Key)
test.hold(key: Key, seconds: number?)
test.mouse(x: number, y: number)
test.button(name: string, down: boolean)
test.pad_button(button: PadButton, down: boolean)
test.pad_axis(axis: PadAxis, value: number)
test.tap_pad(button: PadButton)
test.pad_motion(gyro: vector, acceleration: vector?)
test.click(x: number?, y: number?, button: string?)
test.text(s: string)
test.type(s: string)
test.window_mouse(window: GameWindow, x: number?, y: number?)
test.window_button(window: GameWindow, button: MouseButton, down: boolean)
test.window_wheel(window: GameWindow, amount: number)
test.window_resize(window: GameWindow, width: number, height: number)
test.window_close(window: GameWindow)
test.speak(samples: buffer | { number })
test.widgets() -> { TestWidget }
test.widget(id: WidgetId) -> TestWidget
test.click_widget(id: WidgetId)
test.wait(seconds: number?) -> number
test.frames(n: number?)
test.wait_until(condition: () -> boolean, timeout: number?, what: string?)
test.wait_event(name: string, timeout: number?) -> ...any
test.find(name: string, timeout: number?) -> Object
test.expect<T>(cond: T, msg: string?) -> T
test.eq(actual: any, expected: any, msg: string?)
test.near(actual: any, expected: any, eps: number?, msg: string?)
test.fail(msg: string?)
test.step(name: string)
test.snapshot(name: string, state: any?)
test.texts() -> { string }
test.played_sounds() -> { string }
test.sees(s: string) -> boolean
test.sees_exact(s: string) -> boolean
test.expect_script_error(text: string)
test.expect_text(s: string, msg: string?)
test.wait_text(s: string, timeout: number?)
test.player: number
test.players: number
test.sync(name: string, timeout: number?)
```

- `pad_motion`: what input.motion gives from the next frame on; acceleration defaults to a pad held flat
- `window_mouse`: what the player does to a window of window:open: the mouse in its pixels (nil = leaves it), the wheel, its size, the close button
- `speak`: The microphone hears this from now on, and then silence: samples as `sound.from_samples` takes them, at 48000.
- `widgets`: the interactive widgets drawn last frame, by the id the game gave them (ui.button"save", ...)
- `click_widget`: clicks the middle of the widget
- `texts`: every text drawn in the last completed frame (draw.text and ui), in draw order; shadow copies are listed once
- `played_sounds`: File paths queued for playback in the last completed frame, including muted and headless runs. Not speaker output. For a sound triggered on press, read immediately after test.tap("e") or test.press("e") followed by test.frames(2). test.frames(1) after press is too early: the game has updated but the frame has not finished.
- `sees`: true when s is part of any drawn text (reads the last finished frame: call test.frames(1) after a state change)
- `sees_exact`: true when one drawn string is exactly s
- `player`: multiplayer tests (`-- players: N`): this instance's number 1..N, N, and a meeting point of all players

### `TestWidget` (type)

```luau
type TestWidget = { id: string, kind: string, x: number, y: number, w: number, h: number, text: string }
```

- `id`: `string`
- `kind`: `string`
- `x`: `number`
- `y`: `number`
- `w`: `number`
- `h`: `number`
- `text`: `string`


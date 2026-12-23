# Object scripts and type checking

> Per-object scripts with props and callbacks; static type checking with luau-lsp.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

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

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


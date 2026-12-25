# Build a game with Spark

## Start here

Work from the game folder, where `main.luau` lives. For a new game, run
`spark new mygame --template 3d`. Choose `2d` for a 2D game or run `spark new --list-templates` for this build's template list. [Scene format](SCENE_FORMAT.md) covers authored levels.
Keep gameplay in Luau modules under `src/`. Put art, sound and models under `assets/`.

## Pick your task

| Goal | Start with | Run |
|---|---|---|
| Make a new game | `spark new NAME --template 3d` (or `2d`, `app`, `empty`) | `spark check NAME --json` |
| Find why an object is invisible, still or lost | [Diagnosis](api/tooling.md#diagnosis-spark-diagnose) | `spark diagnose . --why --object NAME --json` |
| Add physics, joints or a character | [3D physics](api/physics-3d.md), [2D physics](api/physics-2d.md) | `spark check . --json`, then a `tests/` scenario |
| Add a vehicle, cloth or ragdoll | [Vehicles](api/vehicles.md), [Cloth](api/cloth.md), [3D physics](api/physics-3d.md) | `spark check . --json` and a screenshot |
| Make it look better | [Render settings](api/render-settings.md), [Rendering](api/rendering.md) | `spark screenshot . --frames 120 --out shot.png` |
| Measure performance | [Benchmarks and render counters](api/bench-report.md) | `spark report . --json` |
| Ship the game | [Getting started](api/getting-started.md) | `spark build .` |

## Change one mechanic and check it

```sh
spark check . --json
spark test . --json
spark screenshot . --frames 120 --out shot.png
```

- `check` compiles scripts and runs the game headless for 60 frames by default. It runs without
  player input. Put collisions, controls and delayed outcomes in a scenario that reaches them.
- `--frames 0` stops after `start()` and reports `profile: "startup"`, not a completed run. Use it to
  separate startup errors from gameplay ones, then run enough frames for the mechanic.
- `--types` adds luau-lsp and the JSON `types` object names the tool and version that ran. A missing
  analyzer is an error. Install luau-lsp on `PATH`, verify `luau-lsp --version` and retry. A generated game has no engine `tools/` directory.
- `spark lint . --json` lists static traps before a run: an action name passed to a key function, a handle used
  after `destroy()`, SSGI without TAA, a decal without depth, a joint on a bodyless object, a wrong-case asset
  path. Warnings never fail; `spark check` prints the same findings as notes.
- Put one scenario per mechanic in `tests/*.luau`. Drive the input and assert the game outcome.
  To run one scenario, append a name filter, as in `spark test . jump`.
- The starter scenarios test the original game, not what you just built. Replace their assertions with the
  requested behavior. The `empty` skeleton has no scenario; add your first one before claiming the game works.
- For a menu, call `test.click_widget("start")` with the **id**, not the displayed caption. Wait for the changed
  frame with `test.wait_text("Playing")` or `test.frames(2)`; use `test.sees_exact("Playing")` for a whole label.
  `test.tap_pad("a")` and `test.pad_axis("left_x", 1)` exercise the gamepad path without a physical controller.
- To check a one-shot chime on key press, read `test.played_sounds()` immediately after `test.tap("e")`.
  Like `test.texts()`, this lists the last completed frame. With `test.press("e")`, wait two frames, not one.
- Open the image after rendering. Use `spark inspect . --json` to investigate object positions and
  UI state. An object's `in_view` flag describes camera bounds. Check the image for occlusion.
  To look at exactly the state that was inspected, add `--screenshot shot.png` to `inspect`; it saves the picture of
  the same seed, input and frame. `--seed N` makes a run with randomness repeatable.
- When the frame times, the render counters and the scene have to describe the same run, ask for one:
  `spark report . --json` returns the per-system CPU profile, the bench numbers and the inspected scene of those
  frames together (MCP: `spark_report`), instead of three commands that each run the game again. In `spark bench`,
  `frame_ms` leaves out the warm-up frames while `all_frame_ms` includes them, so their `max` values can differ.
- To reproduce one run exactly, record it: `spark replay record . --out replay.json --frames 40 --seed 7 --input
  inputs/jump.txt` writes the seed, viewport, frame count, fixed step, game path and every input event in frame order,
  plus the state and image hash the run produced. `spark replay verify replay.json` replays it and compares both hashes
  (exit 0 reproduced, 1 different, 2 not a replay file); `inspect` and `screenshot` take `--replay replay.json` to run
  the recorded run instead of the flags, and `check --replay replay.json` reruns its frames and seed.
- When an object is invisible, still or lost, run `spark diagnose . --json`. It explains the cause in stable
  `SPK-` codes (hidden, outside the camera, zero scale, orphaned parent, nothing to draw) and gives the fix.
  Add `--object name` to focus one object.
- To ask why one object did not move, animate, appear or run, add `--why --object NAME`:
  `spark diagnose . --why --object Hero --json` answers per system (physics, animation, render and script), each
  one either `ok` or a coded verdict with the field it read, and `cause` names the first system that cannot work.
  The render system answers for something that can draw: an empty node or a particle-only emitter is deliberately
  `ok` there, while plain `spark diagnose` still warns with `SPK-DRAW-NOTHING`.
- Start with `spark map . --summary --json` for counts and loaded scenes. It reads a fresh run from disk, not
  unsaved editor tabs or the live player. Zero widgets (`summary.ui`) does not rule out a HUD. Check
  `summary.texts` for drawn strings, including widget labels, and `spark inspect . --json` → `scene.texts`
  for their contents at the same frame. Get the full `spark map . --json` only when you need the hierarchy:
  every object with its node id, parent,
  world position, visibility, components, attached script and prefab, grouped by role (`camera`, `light`, `body3d`,
  `body2d`, `script`, `prefab_root`, `prefab_member`, `mesh`, `group`), plus the script errors. `--frames N` picks the
  frame (default 60). A folder without `main.luau` is `SPK-1403`: pass the game folder or create one with `spark new NAME`.
- Use a saved scene's node id for edits. Runtime handles belong to one live world; reacquire them after reload or
  replacement. Names need not be unique. Check the owning scene before applying a change.
  For one prefab instance, match `prefab.instance` and `prefab.node` in the full map. Use the member's `id`
  with `scene_apply`; paths are relative to that object (`name`, not the saved override key `node.name`).
- Use `spark .` to play and `spark build .` to export. Launch the **exported player** outside the project.
  To check persistence, earn something, exit and restart the player with the same disposable `--save-file PATH`.
  A headless run without that flag uses memory; two runs of `spark check` cannot prove persistence.
- Use primitives to block out a scene. To import a model, put your own GLB under `assets/`.
  Read `import.animations` in `spark import . --json` for its clip names and durations. With MCP,
  `spark_import` checks caches unless `write: true` is explicit.
- After adding art run `spark assets . --update`. Move it with `spark assets . --rename OLD NEW` to keep its id
  and rewrite references. A hand rename can be followed by content only when the match is unique. Plain paths
  can break. Run `spark assets . --export-plan` before export to find missing files without running the
  game. `SPK-1606` names a local dependency excluded from the build. [Import profiles](api/assets.md) pin texture codecs
  or model LOD choices. Save `spark.import.toml`, then run `spark import .` and `spark import . --check`.
- Asset paths start at the game root even from a nested module. Only `require("./helper")` is relative to that
  module. A build error `SPK-1606` means the file exists but is not shipped. Move it out of a development
  folder (such as `tools/`), or update `game.toml` exclusions. Rebuild and trigger that action in the player.

## Look up the next thing you need

| Need | Use |
|---|---|
| Find an API name or its signature | `spark api search jump`, then `spark api show NAME` (signature, field defaults and units) or the [signature index](API_REFERENCE.md) |
| Learn how physics, scenes, input or tests work | The [API router](SPARK_API.md) names one page per system; open `docs/api/physics-3d.md`, `docs/api/objects.md` and so on |
| Rely on units, axes, `kind`/`type` field names, lifetime or errors | [Contracts](CONTRACTS.md): the units and field-name tables, then the rules of scenes, transforms, physics, input and UI |
| Copy a working pattern | [Recipes](GAME_RECIPES.md) for 3D and 2D movement, navigation, menus, pickups and scenario tests |
| Add static type checking | [Type definitions](spark.d.luau) with luau-lsp installed, then `spark check . --types` |
| Write a shader | The [shader guide](SPARK_SHADERS.md) |
| Pause a script and look at its values | [Debugging](DEBUGGING.md): breakpoints in Spark Editor, or `spark debug` for a DAP client |
| Drive the whole loop from an MCP client | The [MCP server](MCP.md) page: every tool, its arguments and its result shape |
| Avoid the mistakes that waste a session | [Pitfalls](PITFALLS.md): symptom, cause and fix, with the page that owns each rule |

The [units and axes table](CONTRACTS.md#units-axes-and-angles) is the one place for this: 3D is meters, Y-up and
radians in Luau; 2D drawing and UI are virtual pixels with Y down; `.scene` files write angles in degrees;
`camera.fov` and a spot light's `angle` are degrees. Colors are 0–1.
Use game-relative paths and finite numbers. Look up names and option keys before coding.

## Use MCP

Use `spark_check`, `spark_lint`, `spark_test`, `spark_inspect`, `spark_diagnose` and `spark_screenshot` for the same workflow.
A tool result with `ok:false` or `status:"failed"` is a real answer: read its errors and fix the game. `isError`
is reserved for bad arguments, a broken environment or a timeout, where the call itself did not run.
Every `--json` error carries a `code` field (`SPK-1400` when a command could not run at all), and every `isError`
MCP answer carries one too (`SPK-1700` bad arguments, `SPK-1701` a missing game or scene, `SPK-1702` a runtime
failure); look a code up with `spark schema` or `spark_guide`.
With `spark_guide`, request `{"topic":"pages"}` to list every topic page under `docs/api/`, then
`{"topic":"page","page":"physics-3d"}` to read one. `{"topic":"contents"}` plus `{"topic":"guide","section":"Physics"}`
reads a section of the guide router, and `{"topic":"recipes"}` gives runnable examples. `docs/MCP.md` catalogues all
31 tools with their arguments.
Use scenario tests to drive input and reach the state you want to test.

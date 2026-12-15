# The spark MCP server

`spark mcp` is the Spark engine's Model Context Protocol server: newline-delimited JSON-RPC 2.0 on stdin/stdout, one
message per line, added to an agent with `claude mcp add spark -- spark mcp`. Project tools run the game in a
child process and return the CLI's JSON. The visual tools supervise the headless child directly. Scene and
live-game tools run in the server against a `.scene` file or an attached game.

Start with [the agent guide](AI_GUIDE.md). Both handshakes carry the short form of it as `instructions`.

### Choose one handshake

- **Per-request discovery (`2026-07-28`):** send `server/discover` with the version in `params._meta` as shown
  below. Include that same metadata on each subsequent `tools/list` or `tools/call` request. Discovery returns
  `supportedVersions`, `capabilities` and `instructions`. Each result includes `resultType: "complete"` and
  `_meta["io.modelcontextprotocol/serverInfo"]`. A different explicit metadata version returns JSON-RPC
  `-32022` with `error.data.supported` and `error.data.requested`.
- **Session handshake:** omit the metadata version, send `initialize` with `params.protocolVersion`, then
  `notifications/initialized`. The server echoes `2025-11-25`, `2025-06-18`, `2025-03-26` or `2024-11-05`.
  Otherwise it proposes `2025-11-25`; check support before continuing. This mode also accepts `ping`.

```json
{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}
```

### How results and errors work

- The first `content` item of every call is `{"type":"text","text": ...}`: the JSON the CLI printed, or Markdown
  prose for `spark_guide`.
- When that text is a JSON object it is also returned as `structuredContent`, so a client reads fields without
  parsing the text. Prose (a guide page, a contents list) has none.
- A tool that makes a picture adds a second item, `{"type":"image","data": <base64 PNG>, "mimeType":"image/png"}`:
  `spark_screenshot`, `spark_inspect` with `screenshot: true`, and `game_screenshot`.
- `isError` is reserved for calls the model cannot fix by reading the result: bad arguments (a missing required
  argument, an empty `path` or one starting with `-`, an unusable `expected_revision`), a path where the game or
  scene it needs does not exist, a broken environment (the child exits 2 or more) or a timeout. A check, test,
  diagnose, diff or golden run that finds a real problem exits 1 and is a **result**: its JSON carries the errors,
  and the agent must read them instead of retrying the call.
- Every `isError` answer also carries a `code` field with a registered `SPK-` code (`SPK-1700` bad arguments,
  `SPK-1701` a missing game folder or scene file, `SPK-1702` a runtime failure such as a timeout, a child that
  could not start or a command the attached game rejected). It is in the text JSON and in `structuredContent`.
- A child that printed nothing, or that timed out, answers
  `{"ok":false,"code":"SPK-1702","status":"failed"|"timeout","exit_code":N,"timed_out":bool,"stderr":...}`.
- Scene and live-game tools answer JSON with an `ok` field instead: an `ok:false` answer (a rejected command, no
  attached game) is returned with `isError: true`; it carries the `SPK-17xx` class at the top level next to
  `error:{code, message, path, suggestions}`, where `error.code` stays the specific devtools reason such as
  `not_attached` or `unknown_field`.
- `spark_check`, `spark_map`, `spark_profile` and `spark_report` reject `frames` above 3600. `spark_inspect`,
  `spark_diagnose`, `spark_bench` and `spark_screenshot` clamp larger requests to 3600. A clamped JSON result
  includes `frame_limit: {requested, applied}`. For instance, a request for 5000 is forwarded as 3600, not a
  picture of frame 5000. Check the game result separately: the game can quit or fail at an earlier frame.

### Parallel calls, cancellation and timeouts

- Use a unique request ID until each reply arrives. Match by ID, not order. Four workers run project tools.
  Scene and live-game tools use one separate serial worker to keep a single session and its undo tokens.
  A slow `attach` does not block the reader. Protocol messages, `spark_guide`, `spark_schema`,
  `spark_api_search` and `spark_api_show` bypass the work queue.
- The two kinds of worker share eight waiting slots. An excess call gets `isError: true`, `code: "SPK-1702"`
  and `status: "busy"`; retry after an outstanding call completes. Calls that share a game folder may wait
  on its write lock. The 300 s budget (1800 s for `spark_build`) includes queueing and lock waits.
  The server returns `status: "timeout"` and stops the running child if the budget elapses.
- To cancel, send a notification like the one below, without an `id`. Cancellation removes a waiting call
  immediately or interrupts a running child. A cancelled request has no reply; a reply already sent can
  still arrive. Cancellation cannot undo a write or a command already sent to a game.
- If a client uses JSON-RPC batches, each member follows the same limits and cancellation rules. The
  server returns one array after the batch finishes, omitting notifications and cancelled calls. It sends
  nothing if all replies are omitted. Closing stdin lets accepted calls finish before the server exits.

```json
{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":42}}
```

### Tools at a glance

31 tools: 25 in `base_tools()` of `crates/spark-cli/src/mcp.rs` and 6 scene and live-game tools from `tools()` of
`crates/spark-cli/src/mcp_scene.rs`.

**Create and run**

- [spark_new](#spark_new) - a new game folder from a template.

**Check and test**

- [spark_check](#spark_check) - compile and run headless, report errors.
- [spark_lint](#spark_lint) - static warnings for AI traps, without running the game.
- [spark_test](#spark_test) - scenario tests in `tests/*.luau`.

**See the game**

- [spark_screenshot](#spark_screenshot) - a PNG of a headless frame.
- [spark_inspect](#spark_inspect) - the state of one frame, optionally with its picture.
- [spark_diagnose](#spark_diagnose) - why an object is invisible, collapsed, detached or idle, or why one object did not move, animate or run.
- [spark_map](#spark_map) - the whole scene grouped by role.
- [spark_profile](#spark_profile) - per-system CPU time.
- [spark_bench](#spark_bench) - frame times.
- [spark_report](#spark_report) - frame times, CPU profile and the scene of one run.
- [spark_golden](#spark_golden) - compare a render with `tests/golden.png`.
- [spark_diff](#spark_diff) - compare two screenshots.
- [spark_state_diff](#spark_state_diff) - compare two `spark_inspect` reports.
- [spark_logs](#spark_logs) - what the last run wrote.

**Contract and lookup**

- [spark_schema](#spark_schema) - components, events and Luau globals as JSON.
- [spark_api_search](#spark_api_search) - find an API name.
- [spark_api_show](#spark_api_show) - one signature and its docs.
- [spark_guide](#spark_guide) - the guides and the `docs/api/` pages.
- [spark_assets](#spark_assets) - asset ids, unused files, broken references, renames, a validity verdict.
- [spark_import](#spark_import) - inspect or prepare texture and glTF caches, including clip names and durations.
- [spark_migrate](#spark_migrate) - check or migrate scene and prefab formats.
- [spark_doctor](#spark_doctor) - the environment, and a game's manifest and docs.

**Ship**

- [spark_build](#spark_build) - one player executable with the game packed inside.
- [spark_docs_refresh](#spark_docs_refresh) - refresh a game's `docs/` and `llms.txt`.

**Scene and live game**

- [scene_read](#scene_read) - a `.scene` file or the attached game's scene.
- [scene_apply](#scene_apply) - edit a scene, all or nothing, with the inverse returned.
- [attach](#attach) - start a game window with devtools and connect to it.
- [game_control](#game_control) - pause, resume, step, reload, overlay, stats.
- [game_screenshot](#game_screenshot) - a PNG of the attached window.
- [detach](#detach) - close the attached game.

## spark_new

Create a new game folder with `main.luau`, `src/`, `assets/`, `game.toml`, `AGENTS.md` and `docs/`. Returns the
`spark new --json` envelope: `{command, ok, exit_code, stdout, stderr, path}`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder to create (the one that will hold `main.luau`); rejected when empty or starting with `-`. |
| `template` | string | no | One of `3d`, `2d`, `empty`, `scene`, `platformer`, `topdown`, `puzzle`, `fps`, `multiplayer`, `app`, `racing`, `thirdperson`; omitted means the CLI default (`3d`). |

Example call:

```json
{"name":"spark_new","arguments":{"path":"mygame","template":"scene"}}
```

## spark_check

Compile every `.luau` file and run the game headless for N frames (`frames: 0` runs `start()` only). Returns the
`spark check --json` report: `{ok, profile, requested_frames, frames, seed, types, errors:[{file, line, message}],
notes}`, where `profile` names the phase (`startup` for a 0-frame run). A run that finds errors answers `ok:false`
with the errors listed; that is a normal result to read, not a tool error.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to run, minimum 0, maximum 3600, default 60; 0 runs `start()` only. |
| `seed` | integer | no | `math.random` seed, minimum 0, default 0, so a run repeats. |
| `types` | boolean | no | Also type-check with luau-lsp; this fails when the analyzer is missing. |

Example call:

```json
{"name":"spark_check","arguments":{"path":"mygame","frames":60}}
```

## spark_lint

Static warnings for traps that an agent falls into, without running the game: an action name passed to a key
function, an object used after `destroy()`, `game.toml` without `spark =`, SSGI or volumetric light without TAA, a
decal without depth, an orbit rig with damping, a joint or vehicle on an object without a body, and an asset path
with the wrong case. Returns `{ok:true, warnings, files, findings:[{code,file,line,message,fix}]}` with a stable
`SPK-11xx` code per finding. Warnings never fail: the call is `ok:true` even when it lists some. `spark_check`
prints the same findings as notes.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |

Example call:

```json
{"name":"spark_lint","arguments":{"path":"mygame"}}
```

## spark_test

Run the scenario tests (`tests/**/*.luau`) headless, each in a fresh game. Returns the `spark test --json` report:
`{ok, passed, failed, tests:[{test, ok, error:{file, line, message}, step, diffs:[{snapshot, changes}]}]}`, with
`file:line` and the failing step for every failure.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `filter` | string | no | Only tests whose path contains this text. Blank or leading `-` is rejected with `SPK-1700`; omit to run all tests. |
| `update` | boolean | no | Accept changed snapshots - only for changes you meant to make. |

Example call:

```json
{"name":"spark_test","arguments":{"path":"mygame","filter":"jump"}}
```

## spark_screenshot

Render the game headless and return the picture. Returns `{command, ok, path, width, height, frames, run:{seed, frame,
viewport, input}}` plus the PNG as an image content item. Use the image content; `path` is a temporary
file removed before the reply.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to run before the picture, minimum 1; clamped to 3600. |
| `size` | string | no | `WIDTHxHEIGHT`, default `1280x720`; only digits and `x` are passed through. |
| `seed` | integer | no | `math.random` seed, minimum 0, default 0. |
| `input` | string | no | Scripted input file, one event per line; rejected when it starts with `-`. |

Example call:

```json
{"name":"spark_screenshot","arguments":{"path":"mygame","frames":120,"size":"1280x720"}}
```

## spark_inspect

Read the game state after N frames without a window (`frames: 0` is the startup snapshot): every object with its
position, bounds, `in_view`, tags, script and body, the run's time, seed and viewport, the named UI widgets, recent
collisions, the resource counts and the render counters under `scene.render`. Returns `{command, ok,
requested_frames, frames, object_count, run:{seed, frame, viewport, input}, scene:{camera, objects, time, render,
...}}`; `screenshot: true` adds the PNG of the same run and a `screenshot:{path, width, height}` field.
The image content survives the call; the temporary file at `screenshot.path` does not.
`scene.render.draw_calls`, `instances` and `triangles` describe the 3D pass; `canvas_draw_calls` and `canvas_quads`
count the 2D canvas (shapes, sprites, text) separately, so a 2D-only game still reports what it drew.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to run, minimum 0; clamped to 3600. |
| `seed` | integer | no | `math.random` seed, minimum 0, default 0. |
| `input` | string | no | Scripted input file, one event per line; rejected when it starts with `-`. |
| `size` | string | no | `WIDTHxHEIGHT`, default `1280x720`. |
| `screenshot` | boolean | no | Also return the picture of the same seed, input and frame. |

Example call:

```json
{"name":"spark_inspect","arguments":{"path":"mygame","frames":60,"screenshot":true}}
```

## spark_diagnose

Explain why the scene is not doing what you expect: the same headless run as `spark_inspect`, analyzed into stable
`SPK-` codes for invisible, collapsed, detached, outside-frustum, hidden-by-parent and idle objects. Returns
`{command, ok, exit_code, objects, frames, run, issues:[{code, severity, object, id, node_id, problem, fix}],
summary:{error, warn, info}}`; exit 1 with findings is a normal result.

With `why` true the answer is about the object `object` names instead of a list of findings: one verdict per system,
physics, animation, render and script, each `{"system": ..., "ok": true}` or
`{system, ok: false, code, severity, field, value, problem, next}`. `cause` is the first system in that order with an
error verdict, `null` when the object is fine (then `ok` is true), and `summary` counts the verdicts. A name the run
does not contain is `SPK-DIAG-UNKNOWN-OBJECT`, not an empty answer.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to run, minimum 0; clamped to 3600. |
| `seed` | integer | no | `math.random` seed, minimum 0, default 0. |
| `input` | string | no | Scripted input file, one event per line; rejected when it starts with `-`. |
| `size` | string | no | `WIDTHxHEIGHT`, default `1280x720`. |
| `why` | boolean | no | Answer per system for one object (`--why`) instead of listing findings. |
| `object` | string | no | An object name: with `why`, the exact name to explain (or a single partial match); otherwise only names containing it (case-insensitive substring). Rejected when empty or starting with `-`. |

Example call:

```json
{"name":"spark_diagnose","arguments":{"path":"mygame","frames":60,"why":true,"object":"Hero"}}
```

Reply (the `why` shape, `cause` and `systems` trimmed to one verdict):

```json
{"command":"diagnose","ok":false,"exit_code":1,"why":{"object":{"name":"Hero","id":7,"node_id":null,"frame":60},"ok":false,"cause":"physics","systems":[{"system":"physics","ok":false,"code":"SPK-PHYS-NO-GRAVITY","severity":"error","field":"physics.gravity","value":[0.0,0.0,0.0],"problem":"physics.gravity is zero on every axis, so nothing pulls the body down","next":"spark inspect . --json"},{"system":"animation","ok":true},{"system":"render","ok":true},{"system":"script","ok":true}],"summary":{"error":1,"warn":0,"info":0,"ok":3}},"frames":60,"run":{"viewport":[1280,720]}}
```

## spark_map

Map the scene for an agent: runs the game headless and groups every object by its role (`camera`, `light`,
`body3d`, `body2d`, `script`, `prefab_root`, `prefab_member`, `mesh`, `group`) with node id, parent and
children, world position, effective visibility, the components it really has, the attached script's props and the
prefab it came from. Returns `{command, ok, exit_code, requested_frames, frames, seed, path, camera, objects, groups,
scripts, audio, ui, errors, state, summary}`; the same deterministic game and frames give the same bytes.
`state.source` is `project_files` and `state.mode` is `headless`: this is not the attached game or an unsaved
editor scene. `state.loaded_scenes` lists the scene files currently loaded. An in-memory `scene.restore` sets
`state.restored` rather than adding a fictitious file. `summary` gives the total object count, counts by
primary role and the number of named UI widgets (`summary.ui`). A drawn HUD can have zero widgets.
`summary.texts` counts strings drawn in that frame, including widget captions and repeated labels; shadow copies
do not count. Read `scene.texts` with `spark_inspect` at the same frame for the actual labels.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to run before the map, minimum 0, maximum 3600, default 60; 0 means after `start()` only. |
| `summary` | boolean | no | Like `spark map --summary`: omit `objects`, `groups`, `scripts` and `ui`, keeping counts, run metadata, camera, audio and errors. |

Example call:

```json
{"name":"spark_map","arguments":{"path":"mygame","frames":60,"summary":true}}
```

## spark_profile

Run the game headless with profiling on. Returns `{frames, mean_ms, systems:[{name, calls, mean_ms, last_ms,
share}]}` ordered by descending mean, and names every phase: `input`, `scripts`, `fixed_update`, `update`,
`physics`, `animation`, `audio`, `render_submit`, `scene`, `other`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to measure, minimum 1, maximum 3600, default 60. |

Example call:

```json
{"name":"spark_profile","arguments":{"path":"mygame","frames":120}}
```

## spark_bench

Run the game headless, draw every frame and report frame times. Returns `{command, ok, bench:{frames, total_frames,
objects, instances, occluded, draw_calls, lights_dropped, cluster_overflow, clusters, triangles, canvas_draw_calls,
canvas_quads, gpu, update_ms,
record_ms, gpu_ms, frame_ms, all_frame_ms, frames_over_60hz_budget}}`, where each `*_ms` object holds `p50`, `p95`
and `max` and `gpu` is the adapter the run used. `instances` is what the color pass drew and `occluded` what
occlusion culling removed, so a culling fix shows up here; `lights_dropped` is the number of visible lights that were
not drawn anywhere (at most the scene's light count, 0 = every visible light reached a cluster), while
`cluster_overflow` counts the light-cluster pairs a full cluster cut (one light over several full clusters adds one
per pair, so it can exceed the light count); `clusters` is how many grid clusters listed a light. `all_frame_ms`
covers every frame the run drew and `frames_over_60hz_budget` counts the frames slower than 16.7 ms. Read
`update_ms` for scripts, physics and animation, `record_ms` for preparing a frame and `gpu_ms` for the GPU itself.
`draw_calls`, `instances` and `triangles` describe the 3D pass; `canvas_draw_calls` (batches) and `canvas_quads` (six
vertices each: a shape, a sprite or one glyph) count the 2D canvas separately, so a game that draws only shapes,
sprites and text still reports its work instead of zeros.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to draw, minimum 1; clamped to 3600. |
| `size` | string | no | `WIDTHxHEIGHT`, default `1280x720`. |

Example call:

```json
{"name":"spark_bench","arguments":{"path":"mygame","frames":300,"size":"1280x720"}}
```

## spark_report

One headless run answered with one document instead of three: the per-system CPU profile, the frame times, the render
and physics counters, the resource counts and the inspected scene, all describing the same frames. Prefer it over
`spark_profile` + `spark_bench` + `spark_inspect` when the numbers have to come from one run. Returns
`{command, ok, exit_code, engine:{name, version, profile}, run:{seed, frames, requested_frames, viewport, input, runs},
profile:{frames, mean_ms, systems}, bench:{...}, scene:{...}, render:{...}, error}`; a game that fails answers
`ok:false` with a coded `error` (an `SPK-` code), which is a normal result. Per-pass GPU timings stay off by default
(`pass_count: 0`, empty `passes`); start the server with `SPARK_PASS_TIMINGS=1` in its environment to fill them in.
`bench` and `render` carry the 3D pass counters (`draw_calls`, `instances`, `triangles`) and the 2D canvas ones
(`canvas_draw_calls`, `canvas_quads`), so the same document describes a 2D and a 3D game truthfully.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `frames` | integer | no | Frames to run, minimum 0, maximum 3600, default 60; 0 is the state after `start()`. |
| `size` | string | no | `WIDTHxHEIGHT`, default `1280x720`. |
| `seed` | integer | no | `math.random` seed, minimum 0, default 0. |
| `input` | string | no | Scripted input file, one event per line; rejected when it starts with `-`. |

Example call:

```json
{"name":"spark_report","arguments":{"path":"mygame","frames":120,"size":"1280x720"}}
```

## spark_golden

Compare a headless render with the game's `tests/golden.png` (tolerant). Returns `{command, ok, exit_code,
mean_error, bad_fraction, tolerance, max_bad, current, diff_image}`; with `update: true` it writes the golden image
and returns `{command, ok, updated: true, golden}`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `update` | boolean | no | Write the golden image from this render instead of comparing. |

Example call:

```json
{"name":"spark_golden","arguments":{"path":"mygame"}}
```

## spark_diff

Compare two PNG screenshots and report the fraction of different pixels. Returns `{command, ok, exit_code,
mean_error, bad_fraction, tolerance, max_bad, diff_image}`; exit 1 means the pictures differ, which is a result.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `before` | string | yes | Path of the first PNG; must be nonempty and must not start with `-`. |
| `after` | string | yes | Path of the second PNG; same rules. |

Example call:

```json
{"name":"spark_diff","arguments":{"before":"screenshots/before.png","after":"screenshots/after.png"}}
```

## spark_state_diff

Compare two saved `spark inspect --json` reports: the objects added and removed, and the fields whose value changed,
with the object name and the field path. Returns `{added, removed, changed:[{object, field, from, to}], exit_code}`;
identical states answer with empty lists, and a difference exits 1 as a normal result.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `before` | string | yes | Path of the saved report from before the change. |
| `after` | string | yes | Path of the report of the run after the change. |

Example call:

```json
{"name":"spark_state_diff","arguments":{"before":"reports/before.json","after":"reports/after.json"}}
```

## spark_logs

Read what the last run wrote: `error.log` next to `main.luau` and any `*.log` the game wrote, plus the crash logs of
a packed game. Returns `{files, lines:[{file, line, text}], exit_code}`, newest file first, each line with its file
and the file's own line number. Read this when a run failed without a JSON report (a windowed crash, a packed build).

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `tail` | integer | no | The last N lines, minimum 1, maximum 20000, default 100. |

Example call:

```json
{"name":"spark_logs","arguments":{"path":"mygame","tail":200}}
```

## spark_schema

The machine-readable contract: every component with its fields (Luau type, unit, default), every event name, and every
Luau global with its signature - plan against this instead of guessing names. Returns `{command, ok, engine,
components, events, callbacks, object_callbacks, globals, classes, specs, aliases, codes}`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| none | - | - | This tool takes no arguments. |

Example call:

```json
{"name":"spark_schema","arguments":{}}
```

## spark_api_search

Search Luau API names, documentation and gameplay terms such as `pathfinding` or `health bar`. Returns
`{command, ok, query, hits}`; the query is split into words and a word starting with `-` is dropped.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `query` | string | yes | What to search for. |
| `limit` | integer | no | Most hits, minimum 1, maximum 50, default 8. |

Example call:

```json
{"name":"spark_api_search","arguments":{"query":"physics sweep","limit":10}}
```

## spark_api_show

Exact signature and docs of one API name, for example `spawn`, `Mesh.cube` or `Object.rotate_x`. Returns
`{command, ok, items}`; an unknown name answers `{command:"api show", ok:false, exit_code:1, error,
suggestions:[...]}` with near misses to pick from.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `name` | string | yes | The API name; rejected when it starts with `-`. |

Example call:

```json
{"name":"spark_api_show","arguments":{"name":"Mesh.cube"}}
```

## spark_guide

Read Spark documentation as Markdown prose - the one way an agent reads the shipped docs without a shell. Returns the
requested text (no JSON, no `structuredContent`) or a tool error for an unknown topic or section. The topics and the
`docs/api/` pages are described under [spark_guide topics](#spark_guide-topics).

| Argument | Type | Required | What it means |
|---|---|---|---|
| `topic` | string | yes | One of `agents`, `guide`, `contents`, `pages`, `page`, `reference`, `shaders`, `recipes`. |
| `section` | string | no | With `topic: "guide"`: the `##` section title to read (case-insensitive, trimmed); omitted reads the whole router. |
| `page` | string | no | With `topic: "page"`: the page id, for example `physics-3d` (trimmed, case-insensitive). |

Example call:

```json
{"name":"spark_guide","arguments":{"topic":"guide","section":"Physics"}}
```

## spark_assets

List the assets of a game with stable ids, SHA-256 and who uses each one, and report unused assets and broken
references (with the file that was probably meant). Returns `{command, ok, asset_count, assets, unused,
broken_references, pending_changes}`; `rename_from` with `rename_to` moves an asset, rewrites every reference and
answers `{command, ok, dry_run, id, from, to, edits}`.

`export_plan: true` includes validation and also selects files as a default build would. It neither runs
scripts nor writes files. It checks dependencies, locked packages and required import caches. The response
adds `export_plan.files` and `export_plan.skipped_links`, each with a total `count`, up to 100 relative `paths`
and `truncated`. If planning itself fails, `export_plan` is null and `error` explains why. `SPK-1606` names
a dependency present on disk but absent from the player. A successful plan doesn't replace a playable build.

`validate: true` reads the files, `spark.assets.toml` and `spark.import_cache` and answers
`{command, validate, ok, findings, errors, checked:{cache_rows, registry_rows, references}, shown, truncated,
exit_code, items:[{code, severity, file, line, cause, repair, repair_is_command}]}`. One item per defect, each with the
stable code to branch on (`SPK-1601` a cache row whose file is gone, `SPK-1602` a cache row whose SHA-256 is not
the file's, `SPK-1603` a `guid:` nothing knows, `SPK-1604` two rows for one guid, `SPK-1605` a registry row of the
wrong kind, `SPK-1103` a path to a file that does not exist) and the repair, which is a command when
`repair_is_command` is true. `items` holds at most 100 findings and `truncated` says more exist; the
counts always describe the whole corpus. The call fails (`ok:false`, exit 1) while a defect remains. It writes
nothing, so it is refused next to `update`, a rename or `dry_run`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `update` | boolean | no | Write `spark.assets.toml`. |
| `validate` | boolean | no | Check the corpus and report each defect with a code and a repair (`--validate`). |
| `export_plan` | boolean | no | Include validation and preview the default build inputs (`--export-plan`). |
| `rename_from` | string | no | Current asset path; needs `rename_to`, and neither may start with `-`. |
| `rename_to` | string | no | New asset path. |
| `dry_run` | boolean | no | Preview a rename without writing (default false). |

Example call:

```json
{"name":"spark_assets","arguments":{"path":"mygame"}}
```

## spark_import

Checks the prepared textures and glTF models for `path`. A missing or stale cache returns `ok: false`;
read `assets` for per-file status and errors. Set `write: true` to prepare stale or missing files. Each
model's `import` includes `clips` (number), `animations` (name and duration in seconds) and `lod_levels`.
Per-asset settings in `spark.import.toml` override CLI defaults. See [asset import](api/assets.md).

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | The game folder containing `main.luau`. |
| `asset` | string | no | One exact game-relative texture or glTF path; omit to select all. |
| `write` | boolean | no | Write caches instead of checking them (default false). |
| `force` | boolean | no | Rebuild current caches too. Requires `write: true`. |
| `lod` | boolean | no | Simplify eligible static meshes. |
| `color` | string | no | `bc3` or `bc7` for color textures. |
| `bc5` | boolean | no | Turn normal map compression on or off. |

Example call:

```json
{"name":"spark_import","arguments":{"path":"mygame","asset":"assets/character.glb","write":true}}
```

The editor's built-in assistant only previews asset changes and checks caches. Refresh a cache
in **Inspector**, or use the standalone CLI or MCP service.

## spark_migrate

Check scene and prefab formats against the current format version. Returns `{command, ok, exit_code, check,
current_version, files, summary:{current, migrated, needs_migration, errors}}`. `apply` is off unless it is exactly
`true`, so the default call only checks (`--check`).

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |
| `apply` | boolean | no | Migrate the files; omitted or false only checks them. |

Example call:

```json
{"name":"spark_migrate","arguments":{"path":"mygame"}}
```

## spark_doctor

Check the environment (GPU, editor, luau-lsp, temp folder) and, with a path, the game's manifest and docs. Returns
`{command, ok, exit_code, checks:[{name, status, detail}]}` with `status` one of `ok`, `warn`, `fail`; a
failed check exits 2, which the server reports as a tool error because the environment is the problem.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | no | Game folder to add the manifest and docs checks for; omitted checks the machine only. |

Example call:

```json
{"name":"spark_doctor","arguments":{"path":"mygame"}}
```

## spark_build

Build a player executable (`dist/<Name>`) with every game file packed inside. The build validates the game with
`spark check` first, so a syntax error or a broken prefab fails the build instead of shipping, and it validates the
asset corpus with `spark assets --validate` after it: an invalid asset (a `spark.import_cache` row whose file is gone
or whose SHA-256 is not the file's, an unknown `guid:`, a row of the wrong kind, a path reference to a file that does
not exist) refuses the build with its code and the repair, unless `allow_broken` is set, in which case the build
succeeds with a warning that names the findings. Build also reports `SPK-1606` if the selected files omit a
known dependency of a shipped source. Check the cited reference and `game.toml` exclusions, not just the local
registry. This diagnostic is specific to export: `spark_assets` validation alone cannot confirm the packed game.
Returns `{command, ok, exit_code, path, validated, validation, asset_validation, artifacts:[{kind, path, bytes}],
warnings, stdout, stderr}`: `validation` is the `spark check` report (`null` with `skip_check`),
`asset_validation` is `{ok, findings, errors, shown, truncated, items}` with the first 10 findings in the
`spark_assets` item shape (`null` with `skip_check`, which skips both gates), and an artifact's `kind` is
`executable`, `folder`, `app`, `licenses` or `archive`. This is the one tool with the longer 1800 s limit.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`); empty or a leading `-` is rejected. |
| `out` | string | no | Output folder (`--out DIR`), default `dist`; same rules as `path`. |
| `check_frames` | integer | no | Also run N frames while validating (`--check-frames N`), minimum 0, maximum 3600; the plain check validates `start()` only. |
| `skip_check` | boolean | no | Package without validating the scripts or the assets (`--skip-check`). |
| `allow_broken` | boolean | no | Package despite `spark check` errors or invalid assets and say so in the report (`--allow-broken`). |
| `loose` | boolean | no | The old layout: the executable plus the game files in a folder (`--loose`). |
| `no_zip` | boolean | no | Do not write the archive next to the build (`--no-zip`). |
| `app` | boolean | no | macOS only: also wrap the executable in `<Name>.app` (`--app`); ignored with a warning elsewhere. |

Example call:

```json
{"name":"spark_build","arguments":{"path":"mygame","check_frames":60}}
```

## spark_docs_refresh

Refresh the game's `docs/` and `llms.txt` to this engine version and create `AGENTS.md` if it is missing. Returns the
`spark docs --json` envelope: `{command:"docs", ok, exit_code, stdout, stderr, path}`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | yes | Game folder (the one with `main.luau`). |

Example call:

```json
{"name":"spark_docs_refresh","arguments":{"path":"mygame"}}
```

## scene_read

Read a scene. With `path` it reads that `.scene` file: `{ok, mode:"file", path, nodes, revision, text}`, where
`revision` is the SHA-256 you pass back as `expected_revision`. With no `path` it reads the attached game:
`{ok, mode:"live", scene:{frame, camera, objects:[{id, node_id, name, parent, position, ...}]}}`. Errors answer
`{ok:false, error:{code, message, path, suggestions}}` (for example `not_connected`).

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | no | `.scene` file; omit to read the attached game. |

Example call:

```json
{"name":"scene_read","arguments":{"path":"levels/arena.scene"}}
```

## scene_apply

Apply commands to a scene, all or nothing. A command is the JSON form of `spark_devtools::command_json`, for example
`{"op":"set","node":"a1b2c3d4","path":"transform.position","value":[0,1,0]}`; the ops are `set`, `spawn`,
`delete`, `reparent`, `add_component`, `remove_component` and `batch`. Offline (with `path`) the file is written
only when every command applied and the answer is `{ok, mode:"file", path, written, revision, warnings, changed,
inverse, resolved}`; live (no `path`) it is `{ok, mode:"live", changed, inverse, resolved}`. A rejected command
answers `{ok:false, error:{code, message, path, suggestions}}` with `isError`, and the file is untouched.
`inverse` is one command that undoes the whole call (send it back as the only entry of `commands`);
`changed_on_disk` means `expected_revision` was stale - review the current file before retrying.

To change one lantern in a row of instances, find the member in `spark_map` by `prefab.instance` (which lantern)
and `prefab.node` (such as `glass`). Pass that object's **`id`** to `set`, not either prefab field. Use the
property path on the object, such as `name`, `visible`, `tags` or `light.color`. For example:
`{"op":"set","node":"93517e06","path":"name","value":"Pier violet"}`.
The saved override is `glass/node.name` on this instance. Do not pass `node.name` as a command path.
Preview with `dry_run: true`, then send the same commands and `expected_revision` without `dry_run`.
Verify the edit with `spark_map`; the other instances and the prefab file should be unchanged.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `commands` | array of objects | yes | The commands, at least one; applied as one batch. |
| `path` | string | no | `.scene` file; omit to edit the attached game. |
| `root` | string | no | Game folder for prefabs and assets, default: the game the scene lies in. |
| `dry_run` | boolean | no | Offline only: check and return the inverse without writing the file; refused for a live game. |
| `expected_revision` | string | no | Offline only: the revision `scene_read` or the last `scene_apply` returned, 64 hex digits; a mismatch is `changed_on_disk`. |

Example call:

```json
{"name":"scene_apply","arguments":{"path":"levels/arena.scene","commands":[{"op":"set","node":"a1b2c3d4","path":"transform.position","value":[0,1,0]}]}}
```

## attach

Start a game window with devtools and connect to it (`path` = game folder), or with `listen: true` only open the
authenticated loopback port. One game at a time. Returns `{ok, state:"connected", connected, waiting_for_game, addr,
protocol, engine, pid, gpu, paused, script_error, stats}` after connecting, or `{ok, state:"waiting", addr, token,
hint}` in listen mode - start the game yourself with `SPARK_DEVTOOLS_TOKEN=<token> spark <game> --devtools <addr>`.
Errors answer `{ok:false, error:{code, message, path, suggestions}}`, for example `already_attached` or
`attach_failed`; the game an `attach` started is stopped when the session ends.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `path` | string | no | Game folder to launch; needed unless `listen` is true. |
| `listen` | boolean | no | Only open the port and return `addr` and `token`; the game is started by you. |
| `timeout_ms` | integer | no | How long to wait for the game to connect, minimum 100, maximum 120000, default 30000. |

Example call:

```json
{"name":"attach","arguments":{"path":"mygame","timeout_ms":30000}}
```

## game_control

Drive the attached game: `status`, `pause`, `resume`, `step` (frames, while paused), `reload` (restart the
scripts), `overlay` (on) and `stats`. Returns the session state `{ok, connected, waiting_for_game, addr, protocol,
engine, pid, gpu, paused, script_error, stats}`; errors are `not_attached`, `not_connected`, `bad_action` or
`step_timeout`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| `action` | string | yes | One of `status`, `pause`, `resume`, `step`, `reload`, `overlay`, `stats`. |
| `frames` | integer | no | With `step`: how many frames to run, minimum 1, default 1. |
| `on` | boolean | no | With `overlay`: show it (default true). |

Example call:

```json
{"name":"game_control","arguments":{"action":"step","frames":10}}
```

## game_screenshot

A picture of the attached game's window as it is now, paused or running; commands sent before it are visible. Returns
`{ok, mode:"live", frame, width, height, pid}` plus the PNG as an image content item. A game speaking devtools
protocol < 5 answers `protocol_too_old`, and a window that drew no frame within 5 s (a minimized window draws
nothing) answers `timeout`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| none | - | - | This tool takes no arguments. |

Example call:

```json
{"name":"game_screenshot","arguments":{}}
```

## detach

Close the attached game (asks it to quit, then stops a launched process) and forget the session. Returns
`{ok, was_attached, graceful}`: `graceful` is false when the process had to be killed, and with no game attached the
answer is `{ok:true, was_attached:false}`.

| Argument | Type | Required | What it means |
|---|---|---|---|
| none | - | - | This tool takes no arguments. |

Example call:

```json
{"name":"detach","arguments":{}}
```

---

### spark_guide topics

`spark_guide` reads the shipped documentation. Eight topics exist:

| Topic | What it returns |
|---|---|
| `agents` | The whole [agent guide](AI_GUIDE.md) - the loop and the commands it uses. |
| `guide` | The whole [API router](SPARK_API.md), or with `section` one `##` section of it by title. |
| `contents` | The router's section titles, one per line - ask for this first, then read one section. |
| `pages` | Every routed page under `docs/api/`, one line per page: `<id> - <title> - <summary>`. |
| `page` | One page of `docs/api/`, chosen with `page`; the Markdown is the file's own content, starting with `# <title>`. |
| `reference` | The whole [signature index](API_REFERENCE.md). |
| `shaders` | The whole [shader guide](SPARK_SHADERS.md). |
| `recipes` | The whole [recipe book](GAME_RECIPES.md) - complete working examples to copy. |

The `docs/api/` pages are generated from `docs/api/_guide.md` and `docs/spark.d.luau`; the ids below are exactly
the ones `spark_api::pages()` routes, one page per id under `docs/api/`:

```text
getting-started, game-structure, objects, object-scripts, rendering, render-settings, animation,
physics-3d, navigation, physics-2d, drawing, ui, ui-layout, input-audio, networking, assets, save-misc, tooling
```

Read them by topic instead of by shell - a game folder has the same files, so the answer is the page the game was
built with: `{"topic":"pages"}` lists the ids, and `{"topic":"page","page":"physics-3d"}` reads one page.

An unknown topic is a tool error naming the eight valid topics; an unknown `section` is a tool error that points at
`{"topic":"contents"}`, and an unknown `page` id is a tool error that points at `{"topic":"pages"}`.

The pages cover the same ground as the scene tools: [tooling](api/tooling.md) for `spark map`, `spark diagnose` and
scenario tests, [objects](api/objects.md) for the object model, [physics-3d](api/physics-3d.md) for bodies and
[ui](api/ui.md) for the widgets `spark_inspect` lists.

---

### This file is checked

The tool list above is compared with the registry by a test in `crates/spark-cli/src/mcp.rs` (`docs/MCP.md` against the tools `tools()` returns), so the catalogue and the server's tool list cannot drift.
Do not edit the tool list here without changing the registry.

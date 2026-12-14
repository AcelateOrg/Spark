# Spark status

Spark 1.0.0 is a Windows desktop preview. The Luau API follows the 1.x compatibility policy; a stable desktop release still needs clean-machine acceptance.
What comes next is in the [roadmap](ROADMAP.md); open risks and hard limits are at the end of this page.

## Available today

- **Game runtime.** Luau scripting, one frame loop for windowed and headless workflows, scene
  reload and restart, timers, object events and separate 2D and 3D physics. The frame's phases are data
  (`crates/spark-core/src/phases.rs`): `frame_schedule` declares the order, `World::phases()` reports what ran, and a
  test holds the executed list equal to the declaration for a windowed, a headless, a `check` and a `test` frame
  ([ADR 0014](adr/0014-world-phases.md)). `World::destroyed_this_frame()` records object retirements in order.
  The physics and navigation backends are accessed via `physics()`, `physics2d()`, `nav()` and their
  mutable counterparts. Audio and animation offer accessors alongside their existing public fields.
  Particle effects are read via `World::particles()`. Starting or
  pausing births goes through `World::set_particle_emitting` so a detached emitter cannot be restarted.
- **Authoring.** Text scenes and prefabs, stable document IDs, the desktop editor, undo/redo,
  recovery drafts, asset references and previews: material, animation and particles now preview in
  the editor without running the game. File-based MCP can read and apply commands to scenes with a
  revision check. When Spark writers conflict, the rejected editor edit can be recovered without
  overwriting the newer file. The `platformer` starter is a playable anchor for the 2D workflow:
  open `assets/terrain/valley.tmj`, paint a platform, move the start or coins on the marker layer, save and
  Play. Tiled `spark.markers` layers are readable without drawing duplicate icons or creating automatic
  colliders. The visual editor handles finite
  orthogonal maps with multiple embedded or linked `.tsj` tilesets and plain JSON tile arrays. Locked layers remain read-only in the visual
  editor. Unsupported maps open in the text editor.
- **Scene and map authoring.** A scene terrain node builds transient render and collision chunks from a
  heightmap on load; a hit identifies the authored owner, even at grid seams. Simulation checkpoints
  store the authored terrain and its sculpted height samples in v2 without rereading the image on
  restore. Animation overlays require v3, independent fabric colors or maps v4, and non-identity
  fabric UV transforms v5. The writer picks the lowest sufficient format, starting at v1. Runtime terrain
  handles are not rewound. Tiled object layers expose named points and
  rectangles to scripts, including group offsets. They never instantiate objects automatically.
- **Editor workflow.** One document strip selects Scene, Game, scripts and studios. The right dock follows
  the active document; a pinned scene inspector does not get replaced by script tools.
  Selection and the focused document determine which object, file or import profile receives an edit.
  Inspecting a running object is read-only. Ctrl+F7 starts a paused session on its first frame;
  F7 advances it by a fixed tick. The Project browser keeps its view when the dock shrinks.
  Desktop file drops open a review step and do not overwrite existing assets. The Inspector supports
  property-path search, multi-object component insertion and opening the assigned script.
  The Assistant accepts a draft reference from a selected object, a diagnostic or a script line.
  Drafting the question does not contact a provider. Interactive scene edits and file writes require
  review. See the [editor controls and save rules](../../crates/spark-editor/README.md).
- **Streamed worlds.** A level can be a folder of `world/cell_X_Z.scene` cells: `world.stream` loads the cells around
  the camera on a background thread (parse, prefab expansion, texture and model decode), instantiates at most `budget`
  cells per frame and unloads beyond radius + 1, with `cell_loaded` / `cell_unloaded` events. `spark world split`
  writes the folder deterministically and `spark bench/report --json` reports the stream counters; see
  `examples/open-world`. The worker loads validated glTF caches so later spawns retain offline LODs. A saved
  simplified mesh records its primitive index as `part` and its simplification index as `level`.
- **Game systems.** Rendering and shaders, glTF and FBX import, async asset loading and caches,
  navigation, animation, 2D drawing, Tiled maps, UI, audio, localization and persistent game data.
  An asset has one identity: a GUID the engine keeps in `spark.import_cache`, so renaming or moving the
  file keeps a scene loading (a path stays the alias), two references to one asset share one copy, and
  unloading is observable. `spark assets --validate [--json]` reads the files, the registry and the import cache and
  reports each defect (a missing file, a stale or foreign-format cache, an unknown or duplicated GUID, a row whose kind
  is not its extension, a reference to a deleted asset) with a code, the file, the cause and a repair, and `spark build`
  refuses to pack a game that has one unless `--allow-broken`. Native and web export also check known loads
  against the selected files (`SPK-1606`), including literal module paths. This is not a trace of dynamic loads.
  Some systems are driven by Luau. Editor authoring and
  serialization vary by component.
- **Simulation and gameplay.** Raycast-wheel vehicles (`vehicle.attach`, `[node.vehicle]` in scenes with undoable
  commands), articulated ropes and compliant cables, deterministic Verlet cloth with animated attachment
  points (`cloth.attach`, `pin_to`), ragdolls with cone/twist limits, powered drive and recovery
  to the animation, camera rigs (follow/orbit, collision, seeded shake), input actions with analog axes, radial dead
  zones and saved bindings, versioned saves with all-or-nothing migration (`save.migrate`). Genre templates include
  racing and thirdperson, each with a scenario test.
- **Particles.** An emitter is the object's `particles` component: authored in a scene file as `[node.particles]`,
  saved and reloaded with the scene, undoable through the command layer, and seeded, so the same document makes the
  same particles in every run. `obj:particles()` returns the emitter the object already has, the editor inspector and
  MCP `scene_apply` edit its `particles.*` paths, and the runtime starts a saved emitter before any script runs.
  CPU by default. `Particles:burst_gpu` can evaluate a single world-space, additive shower with one
  lifetime in the vertex shader. An overlapping burst or emitter edit continues on the CPU from the
  current positions and ages. `Particles:set_compute(true)` instead runs persistent additive or alpha
  streams (local/world, bursts and rate, drag, gravity, variable lives) in compute, writing the mesh
  directly. Births, lifetime accounting, recovery and alpha depth sorting remain on the CPU. The renderer
  falls back to CPU billboards on insufficient hardware. After one simulated second at a quarter of
  the mesh capacity or less (rounded to the next allocation size), a sparse stream repacks its live
  slots and can return to compute if the smaller mesh fits. Bench and report expose the additional allocation
  as `resources.gpu_particle_buffer_bytes`, separate from meshes and textures.
- **Cut-scenes.** A scripted `timeline` can coordinate camera shots, animation clips, sound and events.
  The `examples/cutscene` sequence pauses and resumes its own tracks without stopping an entire audio bus.
- **Animation machines.** A state machine is the object's `animator` component: authored in a scene file as
  `[node.animator]` with `initial`, `states` (a clip, or a `blend_space` with one or two axes and its samples),
  `transitions` (`when` conditions, `after`, `fade`), `triggers` and `events` (markers with a payload), saved and
  reloaded with the scene, edited by the inspector and the `animator.*` command paths, and undone exactly. A saved
  machine starts before any script runs, `obj:animate()` still starts one from Luau, and a marker reaches the
  `animation_event` callback with its payload. States in a scene can own masked or additive layers.
  Scripts can target several bones with `full_body_ik`, steer root motion with `motion_warp` and transfer
  humanoid clips between bind frames with `retarget_humanoid`. The editor has no machine preview yet:
  the animation preview scrubs a model's clips and the clip the node's saved animator starts with, but does not
  evaluate its transitions or blend spaces.
- **Sound.** A mid-session device loss is survivable: when the output device goes away (a headset unplugged, a driver
  reset, the default output switched) the engine detects it, reopens the new default device, re-sends the mixer the game
  configured (bus volumes, effects and pause state) and resumes each playing playlist on the track it was on, so a device
  change is not a track skip; the silence is a bounded gap and the event carries a stable slug. After 20 fast attempts the backend reports `gave-up` but keeps probing every 5 s, so a device that returns
  later still brings the sound back. `spark report --json`
  exposes that mixer under its `audio` member (the device, its status, the buses and the live streams), and a host with no
  output device is the coded `unavailable`/`no-device` state, not a panic. The real-device matrix on each desktop
  platform is still open (AUDIO-01).
- **UI menus.** Widgets and retained-view nodes take named styles: `ui.define_style` names `background`, `border`, `text`,
  `text_size`, `pad` and `gap`, `extends` chains styles, and a node uses one by name. A field resolves lowest first: the
  `ui.theme` palette, the `extends` chain (root first), the text colour and size a parent node hands down, then the node's own
  fields; `pad` and `gap` stay per node. An unknown name is the coded error `ui.style.unknown_style`, raised while a tree is
  mounted and naming the styles that do exist. Focus navigation is deterministic and the same on every device: the first
  focusable widget takes the initial focus, a direction picks the nearest widget that way and wraps to the farthest one behind,
  `ui.focus_skip` passes over a widget, and the arrow keys, the d-pad and a left-stick push take the same steps. Rows, columns
  and grids lay out through the flex solver. What is missing: focus history, and a stick repeat rate other than one step per push.
- **Rendering.** Instanced storage draws (5000 objects of one mesh = 1 draw call, measured p50 3.65 ms at
  1080p), up to 256 point/spot lights in a storage buffer, shaded through a clustered 16x9x24 view-space grid built
  into one storage buffer at group 0 binding 10 instead of a per-pixel 256-light loop, with an honest `lights_dropped`
  counter (distinct lights drawn nowhere) and a separate `cluster_overflow` pair counter, and a three-storage-buffer
  device gate. The surface layout also requires 19 sampled textures per shader stage. The current
  wgpu OpenGL backend exposes only 16 and is refused with `SPK-1501`; use Vulkan on Linux. GPU skinning
  uses one palette per drawn instance and a GPU limit profile chosen from the adapter. Temporal AA uses camera
  and opaque-object motion, including deformed meshes, with previous-depth rejection. On supported adapters,
  current and previous reactive masks suppress trails from blended 3D surfaces without assigning independent
  motion vectors to transparent layers. Reflection probes share one outstanding capture and a desktop
  filtering worker. A slowly moving `always` probe can publish a recent capture still inside the live box,
  retaining the capture origin for parallax. Obsolete captures do not survive a teleport outside the box,
  component replacement or a world restore. Authored probes follow
  their scene nodes. Each capture uses a separate list of up to 16 local lights, including off-camera point and
  spot lights. The capture has no shadows; the main view keeps its own clusters and shadow budget.
  Multiple passes share resident object records; `scene_residency` reports final-frame CPU uploads separately
  from buffer capacities. Opt-in `graphics.meshlet_lod` handles terrain and, on Windows and Linux, single
  opaque static glTF draws with imported LODs. A worker prepares patches of at most 128 triangles from
  one bounded mesh snapshot at a time (16 MiB); only alternatives retaining every oriented boundary edge
  enter the index table. The compute pass shares the six storage bindings with the terrain path. The last
  allocator snapshot in `spark report` is not a measurement of peak VRAM.
  The CLI reports refresh latency separately from the frame budget; the editor Profiler shows a
  bounded live sample, not the result of a release benchmark. Its optional GPU timer records completed
  render-graph timestamp pairs without a wait, including a separate TAA velocity series. The GPU sum
  excludes the editor UI and probe captures. Cascaded sun shadows,
  PBR/IBL with clear coat and independent glTF fabric sheen (sRGB color, linear alpha roughness, per-map transforms and independent rigid and skinned glTF UV sets),
  decals (`decals.add`), screen-space reflections and screen-space GI from the
  previous frame (`graphics.ssr`, `graphics.ssgi`), moving diffuse probe grids, asynchronous fixed-room
  streaming with live fallback (`graphics.gi_stream`), contact shadows, height fog, a sky that
  follows the sun with optional clouds, stars and moon, shadowed sun and local light shafts, PCSS soft shadows,
  `graphics.debug_view` (albedo, normals, roughness, metallic, lighting, SSR hits, local light complexity,
  indexed wireframe and mesh overdraw before depth rejection)
  and the full 11-effect post chain ship. The frame's passes are data: a declarative pass graph
  (`crates/spark-render/src/pass_graph.rs`) declares each pass and the images it reads and writes, so adding,
  reordering or disabling a **post** pass is a data change (`Renderer::set_pass_enabled` reaches post effects; a new 3D
  pass still needs a `PassKind` variant and an executor arm in `scene.rs`). With `SPARK_PASS_TIMINGS=1` a debug build
  asserts the executed order against the declaration and lists the per-pass GPU time as `passes` with the render numbers. Frustum
  culling, LOD selection and Hi-Z occlusion culling ship: the previous frame's depth, reduced to a tile pyramid, hides
  an opaque object whose every covered tile is behind a nearer surface. The readback never waits for the GPU: a frame
  whose depth map has not landed yet culls nothing, exactly like the first frame, instead of paying for the GPU's latency.
  `spark inspect --json` and `spark bench --json`
  report what the color pass drew (`instances`) and what occlusion removed (`occluded`). `spark import` bakes block-compressed
  mip chains: BC5 for normals (x and y, with z rebuilt in the shader) and BC3 or BC7 for colour. Each uses 16 bytes
  per 4×4 block. A device without BC support loads the uncompressed chain. The editor and importer share
  [versioned texture and glTF LOD rules](../api/assets.md). `spark import . --asset PATH` selects one cache while validating
  every rule. The optional Courier assets are installed through the editor, CLI or MCP in a new project
  subfolder. MCP `spark_import` checks by default; the embedded assistant cannot publish asset edits.
  A packed model or texture does not inherit a neighbouring project's cache on disk.
  Opting into export enforcement checks pinned codecs, prepared models and their dependencies in the staged game;
  this is a data-only extension, not a native plugin ABI.
- **Agent workflow.** Templates ship version-matched docs, now split into 38 routed pages under `docs/api/`
  with `llms.txt` pointing at the right one. The CLI and MCP expose API lookup, checks, scenarios, inspection,
  screenshots, diagnosis, game export, and the newer `spark logs`, `spark schema` (the machine-readable component,
  event and global contract), `spark state-diff` (what changed between two runs, or `--restore` of a frame snapshot,
  which prints the canonical state hash back), `spark map` (the scene grouped by
  role, one bounded JSON an agent plans against), `spark profile` (per-system CPU frame time) and `spark report` (one
  headless run as one JSON: the CPU phases, the frame times, the render and physics counters, the resources, the scene
  and the run identity, so one invocation answers what used to take profile, bench and inspect). `spark check` says why a
  run stopped, and MCP serializes writers per game folder. `spark diagnose` explains why an object is
  invisible, still or detached with stable `SPK-` codes and a fix, and `--why --object NAME` answers for one object
  across physics, animation, render and script, naming the `cause` and the next command. Static typing requires
  luau-lsp when requested, reports the analyzer that ran and ships pinned definitions. The generated spawn, body,
  collider and light spec tables are checked against the script parsers, so every documented key must reach a typed
  converter. The [agent benchmark](AGENT_BENCHMARK.md) uses separately supplied acceptance and reference fixtures. Its historical result under AGENT-01 is not a score for this revision.
- **Packages and multiplayer.** Checked-in `spark.lock` and `packages/` support offline run and
  build; a path dependency can drift and is refreshed deliberately. Package mutations use a lock and
  recovery journal, and `spark install --recover` finishes an interrupted operation without the
  source. UDP and loopback support replication and reconnect; a player's own object is predicted on
  its client (it moves on the frame of the input), acknowledged by the host and corrected without a
  snap (`net.correction_speed`, `net.snap_distance`, `net.prediction`), which a two-player
  `spark test` scenario exercises over a 100 ms link with 5 % loss. The multiplayer starter now supports leaving
  and joining another round. The virtual link uses a shared monotonic clock for delivery, retry and expiry.
  Real packet-loss, multi-machine reconnect and sustained-load acceptance remain open.
- **Web (experimental).** `spark build --web path/to/game` writes a folder served over HTTP that runs the game in
  Chrome/Edge with WebGPU: the engine and Luau are one `wasm32-unknown-unknown` module, the page fetches the game into
  the VFS, and the 3D pass uses the same storage-buffer path as the desktop. Not a release channel; no `net.*`,
  `jobs.fetch`, `storage.*`, threads, hot reload, gamepads or device recovery. See
  [ADR 0016](adr/0016-experimental-web-target.md).

## Verification

A Windows x64 authoring check on 2026-12-12 ran
`scene::hierarchy::tests::ten_thousand_nodes_flatten_quickly` in isolation with one test thread. The same
10,000-node creation and hierarchy traversal took 16.24 s on `d15611c` and 3.14 s with the creation-name and
runtime-component indexes (one run of each optimized test binary). This is not a frame-time benchmark.

The standalone desktop gate runs the tracked gameplay scenarios. The optional evaluator and extra
scenarios belong to the [extended check](RELEASING.md#private-fixture-run-not-a-self-contained-release),
which pins their bytes and reports `self_contained: false` separately. The [public preview](RELEASING.md#public-preview)
builds the tracked sources without those private inputs. Its report explicitly excludes the private checks
and cannot replace the standalone gate. Neither mode is a release pass.

On 2026-12-12, Windows x64 `desktop-external` passed on an immutable export of `04b33e3`: 196 checks
and one optional skip (symlink privilege). The run covered 1,206 tests each in debug and release, 15 GPU
tests, 46 examples, 14 gameplay scenarios, 29 goldens and 12 templates. The 14 scenarios and 86 evaluator
files were external inputs. The desktop ZIP (SHA-256
`05bd545b52a6ca3526bf76edbd405096972f8db0b7ac05f6e3ec4e7dda773aef`) passed all 32 install checks on
**the same PC**. The extracted, standalone open-world player loaded 35 cells, unloaded 5 and retained 30
without errors, adding at most one per frame. This does not cover subsequent changes.

On 2026-12-13 the development sources committed in `4fb4619` passed 877 tests across six crates,
including 15 GPU checks. In a separate graphics pass, the CLI (SHA-256
`cef4fc28f79d645a95d0c6acd9e42960aa5de195f7f594c2e371defcf5086046`) compared an export of `febe9e1`
on a GTX 1660 SUPER against the 29 tracked goldens and four hash-pinned external references.
Vulkan and D3D12 each passed 33/33 under the unchanged thresholds. This was not an installed
release or a second GPU. The two-player local Duel probe exposed continued observer motion after
the host stopped; a passing template smoke alone is not network acceptance.

The same editor build produced 25 Russian/English captures across five sizes: 1920×1080, 1536×864,
1280×720 and 1000×660 at 1×, and 1366×768 at 1.5× editor scale. No OS DPI was changed. A grouped
Tiled harbour project passed keyboard and virtual gamepad scenarios. Flat, grouped and extracted
standalone renderings of frame 40 produced identical 1152×648 images. This does not cover a physical
controller or the infinite-map and object-layer editing backlog.

Separate games exposed issues not caught by that gate: omitted sound and script dependencies, missing
or unreadable saved model LODs, and an `always` probe that never published during continuous motion.
A separate run forcing Direct3D 12 on that same GTX 1660 SUPER passed only 3 of 29 goldens. The FXC
compiler rejected the default surface when compiling the reflection shader; the default Vulkan run
above did not expose this. Results on that revision are not evidence for any subsequent fixes.

The later `0bb8fc6` working-tree quick check passed 1,218 tests (15 on the GPU) on the same host.
With a development build of those sources, all ten consecutive 480×270 frames of `showcase/reflections`
with TAA and SSR passed the image thresholds when comparing D3D12 (FXC) to Vulkan. This is not a full
D3D12 suite. A smoothly moving `always` probe published 39 captures with none stale in 240 frames;
the teleport control rejected 239. A standalone player and the loose project matched after streaming,
saving and restoring two primitives with two LODs each. The editor's Russian GPU profile, asset previews
and mixed-atlas platformer were inspected at 1366×768 and 1.5× editor scale, not a change to OS DPI.

On a Windows development build based on `ff5f835` (CLI SHA-256
`e30bdf6f0d05ed48db04d8d26b539195b9668832ba732a807744e695685ce8f3`, no embedded revision), saving
`main.luau` after validation aborted native, loose and web builds with `SPK-1607`. The two previously
built players stayed byte-identical. This tests the web refusal, not a browser build. CLI and MCP
reported the same v1 import schema. The eight texture role/codec combinations, 1 MiB boundary,
selective reimport and rejection of an incompatible profile left unrelated caches and the last
valid player intact. The `scene` template scenario observed its crate rotate; its standalone EXE
ran 90 headless frames after extraction into a separate directory without the project. Luau and
`spark screenshot --debug-view light_complexity` produced identical pixels for all six light-count bands.

Two separate Windows games also exercised the changes through `5aacafb` using development builds
(no embedded revision, CLI SHA-256 `92a2eba8b61de187b8d46c1e31d227d99854decd8e30e9662922d7925f877e6b`).
Both ran from an extracted EXE alone and showed the saved record on a second launch.

- Ridge Post imported a seven-bone glTF character and a height map, edited one of two instances of
  the same prefab, and delivered a parcel after climbing 2.29 m. A detached bag passed startup but
  failed the movement scenario. Embedded Play also paused on frame one with the game inspector.
- Tideway used two external Tiled atlases. Keyboard and virtual-stick scenarios delivered the tow.
  Blocking one cell in the channel passed startup but prevented delivery. The second launch showed
  the saved buoy setting and 5.05 s record. No physical controller was involved.

These are authoring checks, not independent benchmark scores, release binaries or a second machine.

Earlier headless release runs on `bbea311` (GTX 1660 SUPER, Vulkan, NVIDIA 617.42) measured p95/p99
after a 10% warm-up. The outdoor rig route at 1920×1080 took 8.350/8.823 ms over 1,383 frames. At 960×540
the harbour took 5.731/6.276 ms over 2,916 frames and the gallery 2.127/2.419 ms over 1,944 frames.
Gallery probe refresh took 8.355/8.662 ms across 375 warm asynchronous publications, with no failures or
blocking completions. These are local scene measurements, not GPU timestamps or windowed frame rates.
Use separate capture and measurement runs: `--screenshot-every` draws again and can finish probes outside
the timed frame. The raw `--bench` JSON flags such runs with `measurement_warning` and `capture_draws`.

During development of `04b33e3`, a Windows build (no embedded revision, CLI SHA-256
`24e4a698ebdd7b6a99be82dd0ac67486c60922beee3a3227588f701fe7340e92`, editor SHA-256
`0f50ebf656254c5f393781f5f177809b6d30090f336ae726b486049d42792149`) exercised these workflows:

- Extracting **only** the open-world player into an empty folder loaded the same 20 cells and 78 objects as
  the loose project after 60 frames. A stale folder next to the executable did not override the packaged maps.
- A mirror showed the red point light and blue spot light behind the camera. A moving parent left its final
  particle burst at the destruction point, not at the origin. A failed explicit save before restart exited 1.
- A platformer map with both an embedded atlas and a shared `.tsj` opened directly in the editor and Play.
  The packed game restarted on the new platform with high contrast and a best score of one coin intact.
- A separate packed client used the address field to join `spark serve` over loopback UDP, left, rejoined as
  peer 3 instead of 2 and moved its new cube. This did not test a route between machines.

The historical [desktop gate](RELEASING.md) passed on Windows 11 x64 at `dbee85f` (2026-12-08): 94 of 95 checks and
one documented skip (symlink creation unavailable). That report does not verify subsequent commits. This preview
still needs a clean-machine installation. [Current scope](RELEASING.md#current-preview-scope): Windows preview,
Linux development CLI, macOS postponed. Use `python tools/verify.py --quick --jobs 2` while iterating.
Only a fresh `--snapshot` run naming the candidate commit is evidence for it.

On 2026-12-12 a Windows x64 development build (working tree based on `8353714`, **not** a release artifact)
was exercised on a GTX 1660 SUPER with Vulkan. These are authoring checks, not a clean-machine pass:

- The platformer ran through `new`, `check`, `lint`, `test`, `build` and two independent launches. The HUD
  went from `Coins: 1/3` to `Coins: 0/3`; high contrast and the best score survived. A painted four-cell platform
  changed the landing height from 620 to 556 after an undo, redo, save and reload in the editor integration test.
- An independent agent used the public tools to make a small courier game. Its four scenarios and the packed
  player's loss, restart and lower-score runs passed. This is one project, not a new benchmark score.
- A separate 3D project loaded a three-clip rig, exercised a single prefab override and ran embedded and in a
  separate player. The installed game advanced 149 frames to the beacon objective. The 48-triangle rig had no
  LOD chain, so it did not test LOD transitions.
- The compact Russian layout was inspected at 1366×768 with 1.5× **editor UI** scale. This is not a system-DPI,
  physical gamepad, audio-device or IME acceptance run.

On a later Windows development build (CLI SHA-256 `d01fb278de23b4def3c3f007240d1de2fc1ab1740394ba5a632923b0b957f19f`,
no embedded revision), all 12 templates, 11 starter scenarios, 46 examples, 14 private scenarios and 29 golden
comparisons passed. A four-player race completed five legs in a network simulation (80 ms one-way, 7% loss)
and independently on localhost UDP. Two returning players kept their scores; all four finished at 5/5/4/4.
Two separate processes writing the same slot also reproduced a conflict without losing the winning save.
These checks do not substitute for a sustained multi-host run or the independent agent benchmark.

In a later 3D authoring pass, setting `lod = true` baked two levels for a 6,400-triangle static model. A second
model explicitly set to false kept zero extra levels even under `--lod`. An obsolete setting and an excluded
external buffer each stopped `build --skip-check` without changing the prior player. A 1280×720 capture
at frame 30 matched the loose project pixel-for-pixel. These were local development binaries without an
embedded revision, not the release archive.

Headless Debian 13 x86-64, Rust 1.99.1, 2026-12-12:

- The `cff9d0b` source archive passed `cargo test --locked -j 2 -p spark-core -p spark-project --lib` (256 + 52)
  and `cargo test --locked -j 2 -p spark-script --lib` (79). `cargo check --locked -j 2 -p spark-cli` failed
  in `ab_glyph 0.2.32` against `owned_ttf_parser 0.25.3`.
- On a copy differing only in the `Cargo.lock` entry for `ab_glyph 0.2.33` (lock SHA-256
  `303d0b692b16001c9a92c6d7a1a68aa1ba1f0ebe914a495bb96afe7847541c24`), both that CLI check and
  `cargo check --locked -j 2 -p spark-editor --features gui` passed. The binaries were not linked or run.
  This does not cover subsequent source edits or replace desktop acceptance.

## Open risks

| ID | Risk | Closes when |
|---|---|---|
| XPLAT-01 | Linux desktop remains unverified; macOS is postponed | Native desktop, filesystem, hardware graphics, audio and input checks pass on each platform before shipping it |
| NET-03 | Replication ordering and reconnect are only tested on Windows sockets | ADR 0010 matrix passes on Linux and macOS |
| PKG-01 | Package installs are untested against power loss | Fault-injection plan passes on each OS |
| FUZZ-01 | Coverage-guided fuzzing cannot link on Windows | Every target runs 1 h on a Linux/macOS host |
| AUDIO-01 | Device loss is simulated, never heard on real hardware | Manual device matrix on each OS |
| SYMLINK-01 | On an unprivileged Windows host the packer's symlink test asserts a link-free tree | Gate run with `SPARK_REQUIRE_SYMLINKS=1` on a privileged host |
| GOLD-01 | `physics-rigs`, `cutscene`, `desktop-task-board`, `strategy-navmesh` have only private references; the tracked matrix still covers 29 | Approve the four images and include them in the tracked matrix |
| GIT-01 | On the dev Windows host a process cargo builds intermittently gets `0xC0000022` when msys `sh` starts (git local clone), so `git_packages_are_pinned_by_the_lock` sometimes fails there (the quick gate passed at bdaab80); PowerShell and Python spawn the same git fine | The test passes on a clean Windows host or in CI |
| AGENT-01 | Historical agent benchmark: 14/20 first attempt at `292a154`, one model on one machine | Reach ≥18/20 with fresh installed builds across models and machines; see [AGENT_BENCHMARK](AGENT_BENCHMARK.md) |
| WEB-01 | The experimental web export runs one example in headless Chrome; no browser CI, no threads, no `net.*` / `storage.*`, no device recovery | A browser gate on a WebGPU-enabled host and the missing systems land |

## Hard limits

Each fails explicitly or is counted, never silently.

| Limit | Value |
|---|---:|
| Lights per frame | 256 (8 shadow casters); extra lights counted in `lights_dropped`, cluster cuts in `cluster_overflow` |
| Collision layers | 32 |
| Particles per emitter | 20,000 |
| Navigation cells | 1,000,000 |
| Image side | 16,384 px |
| Luau VM memory / callback time | 1 GiB / 5 s |
| Hierarchy depth | 256 |
| Snapshot size | 8 MiB |

For implementation details, use the [architecture](ARCHITECTURE.md) and [design decisions](adr/).

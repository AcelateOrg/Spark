# Architecture

[Workspace members](../../Cargo.toml) define the crate boundaries. See the [roadmap](ROADMAP.md)
for priorities and risks, the [release checklist](RELEASING.md) for acceptance, and the
[design decisions](adr/) for rationale. Start with the [repository guide](../../AGENTS.md)
when editing the engine or the [game guide](../AI_GUIDE.md) when building a game.

## Crates

The diagram shows the main ownership edges, not every direct Cargo dependency. Both desktop entry points
import the runner under the name `engine`. The experimental web host wires up its own frame driver.

```
spark-cli, spark-editor ──→ spark ─────────┐
spark-editor ──→ spark-collab ──→ spark-net, spark-scene
spark-web ────────────────────────────────┴─→ spark-render, spark-window, spark-audio, spark-physics
                                          └─→ spark-script → spark-scene, spark-net, spark-native, spark-discord (optional)

device backends, spark-script, spark-scene, spark-devtools, spark-project, spark-api → spark-core
spark-core → spark-types, spark-ui, spark-nav, spark-anim, spark-import, spark-video, spark-codecs, spark-reflect
spark-anim → spark-import → spark-codecs, spark-clusters → spark-types
spark-ui, spark-nav → spark-types → spark-reflect → spark-reflect-derive
```

| Crate | Responsibility |
|---|---|
| `spark-types` | Shared foundational types: handles (`ObjectId`, `MeshId`, `TextureId`, `ShaderId`, `ModelId`), `Color`, `MeshData`, `Material`, `Input`/`Actions`, `VFS` |
| `spark-codecs` | BC7 compression and SHA-256 without external dependencies |
| `spark-web` | the engine in a browser page: wasm32 and WebGPU |
| `spark-nav` | Navigation grids, polygon navmeshes, A*/funnel pathfinding, carving, area painting, and local avoidance |
| `spark-ui` | 2D canvas batching, HarfRust text shaping, fontdue glyph rasterization and immediate-mode UI layout/widgets |
| `spark-clusters` | Builds the cluster hierarchies of virtual geometry and their coarse stand-ins (meshoptimizer) |
| `spark-import` | 3D model importers (glTF/GLB/FBX, `.blend` through an installed Blender), prepared model staging/caching, and texture import/mip caching |
| `spark-anim` | Skeletal animation state machines, blend trees, 2-bone/look-at IK, motion matching, and 2D skeletons |
| `spark-core` | `World`, scene graph, assets store, time, events, scheduler, commands/history, documents, snapshots, and `World`-level orchestration over `spark-types`/`spark-nav`/`spark-ui`/`spark-import`/`spark-anim` |
| `spark` | application runner and the single windowed/headless frame path |
| `spark-script` | Luau VM, bindings, scheduler, modules, object scripts and scenario-test runtime |
| `spark-luau-debug` | the only access to the debugger hooks of the Luau VM: a small safe API over `mlua::ffi`, used by `spark-script/src/debugger.rs` |
| `spark-rayquery` | one function: the unsafe promise wgpu wants for experimental ray queries, so `spark-render` can keep forbidding unsafe code |
| `spark-native` | the only place that loads native libraries of a game: the C interface of `sdk/spark_native.h` behind a safe API, used by `spark-script/src/native.rs` |
| `spark-middleware` | the bridge to FMOD Studio and Wwise: loads their libraries, which the user brings, while the game runs ([ADR 0017](adr/0017-sound-middleware.md)) |
| `spark-render`, `spark-window`, `spark-audio`, `spark-physics` | device and platform backends |
| `spark-video` | `.spv` container, pure-Rust decoder/encoder and the playback clock used by `spark-core` |
| `spark-collab` | several editors on one project ([ADR 0018](adr/0018-collaborative-editing.md)): shared scene documents, files and the session, without GUI |
| `spark-editor` | egui scene/code/project editor and live link |
| `spark-cli` | user-facing `spark` commands and MCP server |
| `spark-scene`, `spark-project`, `spark-api`, `spark-devtools` | file formats, projects/packages, API metadata and live protocol |
| `spark-net` | networking for games and shared editing, and the ways to a host behind a router: port opening, the meeting server, relaying ([ADR 0020](adr/0020-reaching-a-host.md)) |
| `spark-reflect`, `spark-reflect-derive` | reflective components and generated metadata |
| `spark-discord` | optional rich presence, with no dependency from the core |

Source line counts are deliberately not recorded here because they become stale without changing the design.

Rules: `spark-core` knows no GPU, window or sound device; those plug in through `PhysicsBackend` and `AudioBackend` or read the world (renderer).
The core and backend crates do not depend on Luau; spark-script is the scripting integration. Everything a game reads goes through `spark_core::vfs` (path jail, packed games).
Spark runs on desktop GPUs and in browsers with WebGPU; there is no WebGL 2 path. A device that cannot grant the 3D pass its storage buffers is refused at init instead of falling back ([ADR 0011](adr/0011-desktop-only-render-target.md)). A web build (`spark build --web`, `crates/spark-web`) is wasm32 + WebGPU with async device creation, the game fetched over HTTP into the VFS; what differs in a browser sits behind small interfaces ([ADR 0016](adr/0016-experimental-web-target.md)).

## Runtime guide

These are implementation contracts, not evidence that a particular binary passed on a target device.
The [examples](../../examples/README.md) keep playable assets together; the [offline check kit](RELEASING.md#offline-check-kit)
supplies their scenarios and reference images. Small codec samples stay beside the crates that read them.

### Scenes, games and tools

- The script debugger pauses a game by not returning from a hook of the VM (`crates/spark-script/src/debugger.rs`). Its clients,
  the editor and `spark debug`, speak `spark_devtools::debug`. The host keeps the window alive meanwhile
  (`crates/spark/src/debug_host.rs`). A game inside the editor moves to a thread of its own for each frame while a debugger is
  attached (`crates/spark-editor/src/workspace/viewport/script_debug.rs`).
- The [editor](../../crates/spark-editor/README.md) keeps stable document IDs and applies edits through
  undoable commands. Saving a scene changes the document, not a Play session. Terrain chunks, camera
  previews and generated collision geometry are runtime products, not new authored nodes.
- [World streaming](../api/world-streaming.md) reads `world/cell_X_Z.scene` on a worker, expands prefabs
  and decodes assets before instantiation. The frame budget counts cells; unloading starts beyond
  the active radius plus one. Saved mesh parts retain primitive and simplification indices.
- [Animation machines](../api/animation-machine.md), [IK](../api/ik.md), [cloth](../api/cloth.md) and
  [vehicles](../api/vehicles.md) share the frame order below. An authored animator or emitter belongs
  to its node. A cutscene (`gameplay/cutscene` in the kit) coordinates camera, animation, audio
  and events without pausing an unrelated audio bus.
- [Bindings and audio](../api/input-audio.md), [retained UI](../api/ui-layout.md) and [saves](../api/save-misc.md)
  have different lifetimes: restoring a mixer configuration after a device change is not the same
  as resuming every sound. Save migrations change the persistent data only after the entire migration succeeds.
- `spark.lock` and `packages/` enable offline runs. `spark install --recover` resolves an interrupted
  package journal. [Multiplayer](../api/networking.md) separates prediction from the host's acknowledged
  state. The local virtual link shares a monotonic clock for delivery, retries and expiry; it does not
  establish real network quality.
- `spark assets --validate --json` checks asset identity, references and cache freshness. Literal loads
  can be checked against exported files; dynamic loads cannot be proven from source alone. Use
  [reports](../api/bench-report.md) for counters, [diagnostics](../api/tooling.md) for an object's
  failure cause, and [Luau migration notes](../migration/LUAU_PREVIEW_MIGRATION.md) before refreshing
  a project's generated declarations.

### Rendering and simulation

- A fabric material (`graphics/fabric-lab` in the kit) samples sheen color in sRGB and
  roughness from linear alpha. Its two maps can use different transforms and UV sets on rigid
  and skinned glTF meshes. Do not assume alternate UVs survive morph targets or generated LOD.
- [Render settings](../api/render-settings.md) control asynchronous room GI with live fallback.
  Resident records can serve several passes. Distinguish final-frame uploads, allocated capacity and
  peak VRAM: `spark report` does not infer a peak from an allocator snapshot. The editor's GPU timer
  covers completed render-graph pairs, excluding editor UI and probe captures.
- Opt-in meshlet LOD supports terrain and eligible opaque, static, single-instance glTF draws with
  imported levels outside the browser. A worker prepares patches of at most 128 triangles from
  one bounded mesh snapshot (16 MiB). A candidate must preserve its oriented boundary edges.
  This compute path needs six storage bindings, not the baseline device minimum.
- Virtual geometry (`spark-render/src/virtual_geometry`, [ADR 0019](adr/0019-virtual-geometry.md)) draws meshes that have a
  cluster hierarchy. All of it is off until the first such mesh is loaded. It runs compute passes before the shadow maps and
  once more in the middle of the 3D picture, which is then drawn in two halves. Ten storage buffers per stage are needed;
  otherwise the coarse stand-in of the mesh is drawn like any other.
- Particle streams (`graphics/particle-bursts` in the kit) default to CPU. `burst_gpu` handles
  a single world-space additive shower; overlapping bursts or edits continue on CPU. Persistent
  `set_compute(true)` streams integrate motion and generate vertices on the GPU. Births, lifetime,
  recovery and alpha ordering stay on CPU, with CPU billboards on unsupported devices.
  Sustained sparse occupancy lets a stream shrink its allocation without restarting it.

## Hard limits

Each fails explicitly or is counted, never silently.

| Limit | Value |
|---|---:|
| Lights per frame | 256, every one may cast shadows (`graphics.light_shadows`); extra lights counted in `lights_dropped`, cluster cuts in `cluster_overflow` |
| Collision layers | 32 |
| Particles per emitter | 20,000 |
| Navigation cells | 1,000,000 |
| Image side | 16,384 px |
| Luau VM memory / callback time | 1 GiB / 5 s |
| Hierarchy depth | 256 |
| Snapshot size | 8 MiB |

The lit desktop surface requires at least six storage buffers and 26 sampled textures per shader
stage. [Device initialization](../../crates/spark-render/src/init.rs) also checks binding size.
The pinned OpenGL backend exposes only 16 textures and is refused with `SPK-1501`. Use Vulkan on
Linux, or DirectX 12 or Vulkan on Windows. See [ADR 0012](adr/0012-clustered-lighting.md) for the
cluster layout and the distinction between dropped lights and overflowing cluster assignments.

## A frame

`run_frame` (`crates/spark-core/src/game.rs`) is the only frame loop; the window, headless runs, `check`, `test` and the editor use it.

The frame's phases are data ([ADR 0014](adr/0014-world-phases.md)): `phases::frame_schedule(fixed_steps)` declares the phases a frame runs, in the order it runs them, and `World::phases()` reports the order the last frame entered. `run_frame` enters exactly the declared schedule, and a test holds the two lists equal for a windowed, a headless, a `check` and a `test` frame, so a new or reordered phase is a change to the declaration.

| Phase (model order) | Runs |
|---|---|
| `input` | this frame's input edges rotated for each fixed step |
| `object_scripts` | the script stages: `fixed_update` per step, `update`, `late_update`, `draw` |
| `fixed_simulation` | `nav` walkers, 3D and 2D physics, per fixed step |
| `deferred_commands` | the script host flushes deferred callbacks after `update` |
| `animation` | model animation (state machine, root motion, blending, IK, CPU skinning) |
| `camera_rig` | the active camera rig moves the camera; an atmosphere sky that follows the sun re-bakes one face per frame |
| `particles` | emitters advance, after the render camera is re-synced |
| `audio` | queued audio commands reach the backend |
| `replication` | the host dispatches network messages once, before the frame's gameplay |
| `ui` | immediate-mode UI opens before scripts and closes after `draw` |
| `render_preparation` | the canvas is cleared and its internal size taken; the camera node is synced to the render camera |
| `cleanup` | the previous frame's physics event queues are retired; input and UI state close |

The declared order is the executed one. The frame opens with `render_preparation` and `cleanup` (a fixed step must not see the previous frame's collisions), runs `fixed_steps` groups of `input`, `object_scripts`, `fixed_simulation`, has `ui` open before the variable `update`, and closes with `cleanup` then `audio`. `time.advance` runs before the first phase; the renderer draws the world after the last one, from the state these phases leave (`render_submit` stays a separate profile system).

### Screen-space lighting history

The renderer is forward (no G-buffer). Effects that need what is around a pixel read the **previous frame**: after the
3D passes the resolved color and depth are copied into a history (`crates/spark-render/src/ssr.rs`), and the next
frame's surfaces reproject through `frame.prev_view_proj`. Screen-space reflections and contact shadows march that
history in the surface shader; screen-space GI is gathered from it at half resolution and blurred in its own passes
(`ssgi.rs`), and surfaces read the result. The history exists only while one of these is on, and a camera cut or a new
scene forgets it. Decals are a fixed uniform buffer plus a texture array (`decals.rs`), so adding one never rebuilds
the frame bind group. Image-based lighting is prefiltered on the CPU (`ibl.rs`) whenever the sky changes; a sky that
keeps changing gets a smaller cube until it is still. Engine noise uses the PCG hash in `common.wgsl`, never
`fract(sin(x) * k)`, which bands at pixel coordinates and frame numbers in the thousands.

### Ray tracing

`crates/spark-render/src/raytrace` works only on devices with wgpu's experimental ray queries; there `Renderer::tracer` is
`Some`. `limits.rs` asks for the features only when the adapter has all of them, and `spark-rayquery` holds the one unsafe call. Passes
before the color pass: `ray_surfaces` (normal and roughness of the solid scene), `ray_scene` (`scene.rs` and `store.rs`: copies of the
meshes in one storage buffer, a bottom level structure per mesh or skinned model, one top level per frame; `coats.rs` turns
posed hair into ribbons in the same buffer, `fine.rs` reads a cut of virtual geometry for it), `ray_shadows`,
`ray_reflections`, `ray_light` (full-screen passes in `raytrace.wgsl`) and `ray_smoothing` (`smooth.rs`: reprojected average, then blurs
that stop at edges). Solid surfaces are then drawn with pipelines of `VARIANT_TRACED`, whose frame group has two more bindings
(`surface_raytrace.wgsl`); where depth, normal or roughness of the traced image do not fit a pixel it falls back to the screen-space path.
Nothing of this exists while `graphics.rt_*` is off. To run it on a PC without such a card, use the software device of Windows:
`WGPU_BACKEND=dx12 WGPU_DX12_COMPILER=dxc WGPU_ADAPTER_NAME="Basic Render"` with `dxcompiler.dll` in `PATH`. In the version seen
(10.0.28000) it breaks on texture size queries in shader model 6.6 and newer, so it also needs `force_shader_model` 6.5 in the instance options.

### Cross-system contracts (current behavior and requirements)

The first script fixed_update or update in a frame calls ensure_frame_started: restart/file reload is handled,
runtime frame begins and network messages/replication are dispatched once. This means network dispatch precedes
that frame's gameplay changes; it is not a post-physics commit. Object scripts synchronize before each script stage.
Collision events are dispatched before global fixed_update/update; timers and deferred callbacks run after update.
This is the current contract, not an assertion that all combinations are already covered by integration tests.

ObjectId is a scene-local transient handle (index plus generation). Reset keeps slot generations; NodeId is persistent
document identity. Neither numeric ObjectId bits nor a handle from a different World is a portable reference.
A subsystem holding a handle across destruction must validate it. Persistent references should resolve NodeId anew.
Asset indices have different lifetime rules and need a separate stable identity/import design.

A replay file (`spark replay`) records a headless run and reproduces it byte for byte: seed, viewport, frame count, the
fixed step (always passed to the child explicitly), the game folder and every input event in frame order, plus the state
and image hash the run produced. Its `state_hash` is the SHA-256 of a canonical projection of the `spark inspect
--json` scene: floats quantized to 4 decimals with `-0` folded to `0`, objects and UI widgets sorted by their canonical
line, and the runtime handles (`id`, `parent`, `mesh`), `time.fps` and the collision event tail left out. Nothing else
feeds it, so two machines that agree on the dump agree on the hash; the recorded input script is the only input, so
neither ambient devices nor the wall clock can change the run.

Before introducing a parallel scheduler or more components, define ownership, mutation phase, serialization and
cleanup for each component. The editor, MCP, scene loader and runtime must agree about component values and units.
Regression tests should include reentrant object callbacks, undo/redo, restart, prefab reload, scene replacement,
network authority changes and physics hierarchy transforms. Avoid a wholesale ECS rewrite until measured
requirements justify it.

## Motion and reflection capture history

`spark-render` owns the history of the last **rendered** frame, not the last fixed step. Temporal AA first
reconstructs camera motion from depth. Moving opaque and alpha-tested surfaces then contribute their own
velocity from the current and previous transforms and, for deformed meshes, the old vertex positions.
History is keyed by generational object ID and mesh source, not a batch offset: culling and instancing can
reorder draws. The resolve rejects mismatched previous depth and clamps accepted history to the current
neighbourhood. Translucent and additive draws do not write object motion. Disabling TAA clears the pose cache.

A reflection capture uses its own six views and must not advance the main camera's temporal history. The
desktop renderer polls one in-flight capture, then hands the mapped pixels to a bounded filter worker.
The result is published only if its scene, owner, slot and requested revision are still current. Script
handles and probes authored on scene nodes share the same slot budget. Interactive frames do not wait
for readback; still captures can explicitly settle the probes. `bench.probe_refresh` measures submission
to publication on the host, not hardware timestamps.

## Scripts

`ScriptGame` owns the Luau VM. Around every call the real `World` is swapped (`std::mem::swap`) with the one in an `Rc<RefCell<World>>` that
bindings borrow (`convert::with`). A binding must not call Luau while it holds the borrow. The VM is sandboxed, globals are strict (reading an
unassigned name is an error), memory is limited to 1 GiB, a callback to 5 s; file loading (`untimed`) does not count.
An error in `main.luau` stops the game with the error screen; an error in an object script stops only that object.

## Data

- An object is a node with a closed set of components (including transforms, materials, bodies, cameras, navigation and probes), registered with `derive(Reflect)`
  ([ADR 0004](adr/0004-type-registry-reflection.md), [0005](adr/0005-component-model-and-commands.md)).
- Handles carry a generation (`ObjectId`), so a stale one is noticed. Assets are plain indices.
- Scene commands use `History` with inverse operations. Text files and tile maps keep separate document histories.
  The editor binds assistant changes to the reviewed scene or file revision. Rejecting a proposal blocks later
  writes in that response; it does not roll back previously approved files.
- Scenes are text with a canonical writer ([ADR 0003](adr/0003-scene-and-prefab-format.md), [SCENE_FORMAT.md](../SCENE_FORMAT.md)).

### Project import and export contracts

`spark-project::import_profile` reads the optional `spark.import.toml`. Its v1 keys are exact project-relative
paths, roles and optional codecs, not executable hooks. The editor changes the open TOML buffer through
`toml_edit`. A save compares its disk revision even if the file did not exist when the editor opened it.
The CLI checks every rule against the asset scan before baking. `spark-import` remains responsible for source
hashes, effective codecs, mip chains and fallback. `spark-render` keeps color and normal views distinct even
when a single source is used for both.

Native and experimental web exporters filter orphaned caches using the same source list. With explicit
`require_on_export`, they validate pinned texture artifacts inside the staged player before publication.
The profile is project metadata; it never becomes a runtime script. This respects [ADR 0007](adr/0007-packages.md):
there is no loader for arbitrary editor code, native importers or custom exporters.

## Where the API is described

| Piece | Source |
|---|---|
| Bindings | hand-written Rust in `crates/spark-script/src/*.rs`; component fields through `reflect_bind.rs` accessors |
| Types, signatures | hand-written `docs/spark.d.luau`, except three generated regions (components) |
| `API_REFERENCE.md`, `api.json`, `llms.txt` | generated by `spark-api` from the registry, declarations and page metadata |
| `SPARK_API.md`, `api/*.md` | generated index and topic pages; edit guide prose in `docs/api/_guide.md` |
| `AI_GUIDE.md` | hand-written workflow instructions |

In the [exported QA workspace](RELEASING.md#offline-check-kit), the registry check in `crates/spark-api/src/generated_tests.rs` compares the checked-in pages, declaration regions,
JSON and index with regenerated bytes. `spark-script` also exercises bindings and checks selected option keys;
matching names alone is not evidence that every argument or return type is correct. After changing a binding,
update its declarations and guide, [regenerate the reference](RELEASING.md#regenerate-luau-reference),
review the diff, then run without the blessing flag.

## Weak places of the structure

1. **Authoring parity varies by feature.** Transform, material, body, light, camera, script and tags have persistent, undoable
   inspector components. Particles and animator data also serialize. Availability and visibility still differ across scene files, Luau and inspection.
2. **Hand-written `spark.d.luau`** instead of types derived from the bindings.
3. **API tables are plain Luau tables**: a wrong function name is `attempt to call a nil value`, unlike objects and globals.
4. **World encapsulation is incremental.** Both physics solvers, navigation and particle state use accessors. [ADR 0014](adr/0014-world-phases.md) describes the shared retirement journal, immediate side-table cleanup and sparse interpolation. Audio and animation still expose their fields to legacy clients; new Rust callers should use the accessor pairs.
5. **Asset representation is split between stable registry IDs and runtime handles.** Import caching and asynchronous preparation exist, but unloading, compressed target formats and GUID-addressed runtime loading are not complete.
6. **Import reports have limited detail.** The glTF and FBX importers in `spark-import` need consistent diagnostics for partial conversion and asset dependencies.
7. **Render passes still require coordinated edits.** The scene and post graphs declare pass order. Their implementations live in
   `scene.rs` and `post.rs`. Clustered lighting, Hi-Z culling and GPU skinning need representative large-scene measurements.
8. **Errors inside the engine are strings**; codes (`SPK-`) are found by matching the text.
9. **Several editor and core modules own too many responsibilities.** Split them only along measured ownership seams; do not perform a wholesale rewrite.

See [open risks](ROADMAP.md#open-risks) and [planned work](ROADMAP.md).

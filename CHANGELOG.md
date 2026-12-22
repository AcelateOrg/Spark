# Changelog

Spark's stable 1.x policy requires a major version bump for a breaking Luau API change.
Early 1.0 previews corrected some declarations. A game can still run but fail strict type checking.

Back up the game. Before replacing its definitions, run the **new** CLI in the game folder:
`spark api compat docs/spark.d.luau`. Exit 1 flags breaking changes or signatures to review.
Read the relevant entries below, the [strict migration notes](docs/api/object-scripts.md#type-checking)
and the [preview comparison](docs/migration/LUAU_PREVIEW_MIGRATION.md) for all eleven historical changes to review.
Then run `spark docs .`, fix issues reported by `spark check . --types` (requires luau-lsp), and play the game
before raising `spark = "..."` in `game.toml`.
`spark check` reports a version mismatch under `notes`.

## Unreleased

## 1.0.1 - 2026-12-22

### Fixes

- Vehicles no longer shake while parked, braking or rolling to a stop. Friction and brakes now stop the car within the
  step instead of pushing it back, and the tyre slip of a standing car reads zero. Top speed, acceleration, grip limits
  and the brake force stay as tuned; `brake` now also holds a car still below 0.05 m/s and on slopes.
- Fixed `graphics.ssgi` drawing faint bands fixed to the screen, mostly in its lower part and along the borders, and
  leaving a strip without bounce light at the edge of a moving camera's view. Bounce light is also no longer darkened
  by rays that hit nothing, so it can look slightly brighter.
- `tween` with a `delay` no longer starts after it was cancelled or its object was destroyed, and with
  `unscaled = true` the delay ignores `time.scale` too.
- `wait_until` with a timeout no longer leaves its timer behind on every check, which slowed long waits down.
- `save` keeps strings that are not valid UTF-8 (such as `buffer.tostring` results) unchanged instead of damaging them.
- AI state belongs to the object it was made for: an object that reuses the slot of a destroyed one starts fresh.
- A playlist without an audio device (headless runs, `spark test`, servers) moves on to its next track.
- `set_volume` with a fade works on 3D sounds, and a `set_pitch` fade on them is no longer cut short.
- Networking: an oversized packet no longer stalls every connection, a flood cannot hold the frame, a restarted client
  gets its place back on a full server, and one burst of loss slows sending down once instead of many times. The
  warning about a message without a `net.on` handler appears once per name.
- Path search on graphs and navigation meshes follows its distance estimate and visits fewer nodes.
- Destruction: the break point of an object with a parent is reported in world space, and objects of a few
  centimetres break into pieces with the right mass.
- Editing terrain exactly on a chunk border updates the lighting on both sides of it.
- `spark` commands with a time limit no longer hang when a stopped program leaves child processes behind.
- "Did you mean" hints for object scripts always suggest the same name.

### Highlights

- The [examples](examples/README.md) now start with two small projects: Tiny Kite (2D) and Alpine Post (3D).
  Three playable games show how to build a full loop: solve rooftop puzzles in Owl Shift, fly between
  streamed islands in Moonwake or time five taps in Orbit Lanterns. The Rust package is still named `hello`.
- Engine regression tests, reference scenes, images and developer checks now live in a separate
  [offline check kit](docs/dev/RELEASING.md#offline-check-kit). The extra scenes named below are
  part of that kit, not folders in a fresh checkout. You can still run `spark test` on your own game
  and use the scenarios that `spark new` creates.

- `spark bake-gi . --out assets/rooms.sparkgi` precomputes fixed diffuse probe grids on the CPU.
  Point `graphics.gi_bake` at the cache to start matching rooms at full coverage. Missing or changed
  rooms trace live; corrupt caches are reported instead of silently loaded.
- Stream individual fixed rooms in the background with `spark bake-gi . --room N` and
  `graphics.gi_stream`. Use `graphics.gi_stream_status` to see which rooms are ready or still tracing.
- `Particles:burst_gpu(n)` moves a single additive, equal-lifetime shower to the vertex shader.
  The same call falls back to the CPU for unsupported or overlapping bursts. In the kit’s
  `particle-bursts` scene, press **Space** to compare two seeded fountains.
- `Particles:set_compute(true)` simulates continuous emitters and overlapping bursts on the GPU.
  Press **C** in the same scene for a stream, then **Space** to switch to the CPU without restarting it.
- A saturated particle emitter no longer fires a stray spark after its rate drops to zero.
  Both 2D and 3D keep fractional timing and skip births that would exceed the live limit.
- After a large burst, a sustained drop in live particles now shrinks the mesh and compute buffers.
  A short lull or pause keeps the buffers. The remaining particles keep their ages and blend order.
- Particle buffers grow on demand and rewinds release their meshes. Alpha particles in one emitter
  now blend by view depth, so moving smoke across the screen cannot swap the front and back layers.
- Rust source compatibility: `Material` adds `sheen_color_uv` and `sheen_roughness_uv`. Exhaustive
  literals need both fields (use `Default::default()` for each identity transform), or a final
  `..Material::default()`. Use `..original` when editing an imported material to preserve its UV
  mappings. Add `..` to exhaustive patterns. Existing constructors and Luau calls need no change.
- Direct sunlight and local lights now contribute to fabric sheen even without clear coat.
- Author up to four local diffuse GI boxes with `graphics.gi_volumes`. They share one atlas and update
  budget. Try **M** and **P** in the kit’s `gi-probes` scene to see light stay inside each room.
- Import glTF lacquer and frosted glass with their own roughness and PBR settings.
  The kit’s `material-import` scene compares them with native materials.
- Import glTF `KHR_materials_sheen` with independent RGB and roughness maps. Use
  `Material:with_sheen_color` and `:with_sheen_maps`, or press **F** then **Space** in the same
  scene to compare the imported fabric with native colors. Each map can now apply a separate glTF
  `KHR_texture_transform`, even when they share an image. Rigid and skinned glTF/GLB meshes support separate
  dense or sparse UV sets at full detail, from embedded data or verified companion files.
  Only non-identity transforms need
  checkpoint v5. Older checkpoints and model caches remain readable. Existing Rust `MeshData` and
  `PreparedModel` literals remain valid. For worker-thread import use `model_import::load_with_streams`
  and `Assets::insert_prepared_model_with_streams` together. The original staging APIs keep their
  UV0 contract: an unavailable required channel is rejected, an optional one warns and falls back.
- 2D collision speeds now include motion of a kinematic body's centre of mass when it rotates
  about an offset pivot, for example when a swinging gate reaches a parcel.
- Editing mass or friction no longer restarts a sensor contact. Resizing a sensor can end it without
  replacing the collider handle. Body type changes retire affected joints in one ordered pass.
- 3D collision events report the current relative speed, including impulses and moving platforms,
  before the contact solver changes the bodies' velocities.
- `spark profile`, `spark report` and the editor now divide the time spent in all calls to a CPU
  phase by total measured frame time to get its `share`. Row `mean_ms` and `last_ms` still describe
  individual calls, so a frequent phase can take a larger share than a slower, less frequent one.
- After a rewind, script lines rebuild from their points instead of reusing deleted ribbon objects.
- Rewinding retires paths tied to discarded object generations. Evicting a rewind entry releases
  its cloth mesh references unless another live snapshot, scene object, script or export needs them.
- Humanoid retargeting accounts for mirrored parent transforms. Reflection probes share capture time
  across eligible slots; still captures refresh live probes without waiting for obsolete results.
- `spark check main.luau --types` accepts a bare entry file and preserves analyzer locations inside
  folders with `.luau` in their name.
- A delayed audio output can connect while the game window is minimized. Full Linux and macOS
  snapshots require native Vulkan and Metal adapters respectively.
- Run [source and installation checks](docs/dev/RELEASING.md) locally or on a separate
  machine. The repository no longer runs GitHub workflows.
- `Cutscene.camera`, `Cutscene.animation`, `Cutscene.audio` and `Cutscene.event` coordinate cues on one
  timeline. `Sound:pause()` and `Sound:resume()` affect a single voice. See the kit’s `cutscene` sequence.
- `graphics.debug_view` and `spark screenshot --debug-view` accept `wireframe` for triangle edges and
  `overdraw` for mesh coverage before depth rejection. Coverage is not a GPU time measurement.
  The optional moon now illuminates silhouettes after sunset. Try **N** in the kit’s `day-cycle` scene.
- Opt in to GPU culling and level selection on terrain and supported static glTF imports with
  `graphics.meshlet_lod = true`. On Windows and Linux, `spark import . --lod` enables per-patch detail
  within a baked mesh level. Check `bench.meshlet_lod` for preparation, fallback and triangle counts.
- Instanced transparent surfaces keep back-to-front order across GPU culling workgroups,
  even when other instances in the draw are outside the camera.
- A resident 3D record can now serve several passes, including shadows. Reordering draws can change
  their index list without re-uploading object uniforms. `spark bench` and `spark report` separate the
  final frame's buffer uploads from the wgpu allocator's end-of-run snapshot, when supported.
- The editor separates Project selection from opening. Review unsaved files before launching,
  inspect a Game view without moving the authored camera, and ask about a selected script fragment
  without sending it automatically.
- Wheels and aerodynamic loads use the chassis's physical centre of mass. Detached cloth retains
  its final pose, and the engine reuses retired mesh slots only after the last reference is gone.
- Physics tracks occupied body slots in order. Removing a subtree compacts prefab membership in
  batches and preserves overrides when the deletion is undone.
- `spark api show` and search resolve options such as `SkySpec.clouds` and methods such as
  `Model:retarget_humanoid`. `spark check --types` and `spark doctor` flag differences between
  local and bundled declarations without replacing the game's files.
- Strict Luau accepts `on` and `once` callbacks with no return. An explicit first result of `true`
  still stops event propagation.
- The offline kit can check an installed preview, compare five reference scenes on the selected
  graphics APIs, record frame times and run standalone players for saves and streaming.
  This quick check does not qualify a stable release.
- Animation states can carry ordered, masked layers. Checkpoints with authored layers require at least v3.
  Fading a masked layer no longer resets unrelated bones,
  and skinning preserves simulated and recovering ragdoll poses.
- `obj:full_body_ik` solves multiple reach targets on a shared skeleton. `obj:motion_warp` corrects
  root motion toward a target over a time window. `model:retarget_humanoid` transfers clips across
  different bind axes and body proportions. `cloth:pin_to` can attach cloth particles to the final
  animated, IK or ragdoll pose in the same frame.
- Moving irradiance grids keep overlapping probes. Volumetric light respects occluders and the
  camera ray's visible distance. The atmosphere can include clouds, stars and a moon: try **C** and **N**
  in the kit’s `day-cycle` scene.
- Temporal AA uses both the current and previous transparency masks to suppress trails where
  blended 3D surfaces move or disappear on devices supporting the additional render target.
- A rope with `stiffness < 1` stretches and contracts along the cable under load. Winching updates
  link shapes and mass. Rigid chains keep using the articulated solver where supported.
- Vehicle braking respects the brake setting on each wheel. Traction control now works in reverse.
- Rust callers: use `World::nav()` / `nav_mut()` and `physics2d()` / `physics2d_mut()` instead of fields.
  Use `gpu_skinning()` to query the renderer capability and `animation::configure_gpu_skinning` to set it.
  `destroy_objects` retires overlapping subtrees together; `destroyed_this_frame()` reports the retired IDs.
- Desktop verification requires all 24 named gameplay scenarios from the pinned kit. Private evaluator inputs are optional.
- Contact shadows now also trace up to two local lights per pixel, stopping at the lamp.
- Positional sounds keep the final transform of a removed subtree before the next audio mix.
- The kit’s rope demo ties its winch directly to the boom to avoid an unstable contact at the pivot.
- Strict Luau: `obj.mass` is nil without a body **or when mass is automatic**; `obj.layer` and
  `obj.gravity_scale` are nil without a body. Use a nil check or `assert(obj.mass)` for a known
  explicit mass. Point lights have no `angle` or `softness`. Object.data reads
  expose named x, y, z and w fields. Use true to create a default body and obj.body = nil to remove it.

### CLI

- Luau type errors now keep the nested cause as well as the expected and actual types.
- `spark api compat approved/spark.d.luau --json` compares an explicitly selected declaration
  baseline with the installed API. Removed declarations and changes requiring manual review
  return a nonzero exit code. This is a signature comparison, not a game compatibility guarantee.
  Public fields changing from a primitive to its nullable form now count as breaking for strict
  readers. Compare changed declarations against the target branch before merging.

- New games keep agent notes, the starter scenario and any generated level guide on disk but
  out of the player. Remove an entry from `exclude` in `game.toml` to ship it. Existing manifests,
  other Luau modules (including helpers under `tests/`) and package selection are unchanged.

- `spark serve` and packaged games running with `--serve` now play `--input FILE` on numbered logic
  frames. Local UDP clients bind to loopback when connecting to a loopback host.

- `spark schema --json` describes the supported `spark.import.toml` v1 settings. Import results list
  the policy and required caches. Invalid rules report `SPK-1608`. When an external move has multiple
  byte-identical candidates, `SPK-1609` leaves the asset identities untouched until you disambiguate.
- Native, loose and web exports refuse to publish if checked Luau files changed while the build was running.
  `SPK-1607` identifies the file. The previous player stays intact.

- The optional built-in character pack, its editor action and its CLI and MCP installation options
  have been removed. Files already in a project are untouched. Use your own models: `spark import . --json`
  lists clip names and durations. MCP `spark_import` checks caches unless `write: true`.
- Native and web exports report `SPK-1606` when known dependencies exist locally but the player would omit them.
  Module lookup follows the runtime's extension and `init.luau` rules. Nested asset calls and rename now use
  the game root, even when the path begins with `./`. The web exporter also checks locked-package contents.
- `spark assets --export-plan` and MCP `spark_assets` with `export_plan: true` check and list the default
  shipping inputs without running game code. Method-call errors now suggest the missing Luau colon.
- Streaming uses validated glTF caches. Saving and reopening generated LOD recipes preserves the model, node,
  primitive and level. The importer no longer generates unusable static LODs for morph-target meshes.
- `spark map` and MCP `spark_map` now count drawn strings in `summary.texts` separately from widgets in
  `summary.ui`. You can spot a hand-drawn HUD without fetching all its labels or mistaking it for an empty UI.
- Rejected scene command paths keep the full spelling and suggest the property for a prefab-style prefix:
  use `name` for the targeted member instead of `node.name`.
- Renaming an asset now preserves scripts and import rules when the new path contains an apostrophe.
- `spark import . --asset path/to/file` refreshes or checks a single texture or glTF model. The selector uses
  the project's spelling and validates every import rule without reading unrelated asset contents.
- Pin `lod = true` or `false` in `[models]` for one glTF/GLB in `spark.import.toml`. Import and Inspector use the same
  setting. Enforcing the profile on export checks the actual staged model, its cache and external dependencies.
- `spark editor path/to/file` selects that project file and opens it directly in the appropriate editor tab.
- Search **Project** by filename or relative path. Results show the folder, so two `icon.png` files can be
  told apart. **Copy path** now matches Inspector; **Copy absolute path** retains the full desktop path.
- External Play resolves a relative Spark executable before changing to the project's working directory.
- `spark editor --version --json` reports the installed editor's own version and build revision without opening a
  window. The same fields are available from `spark-editor --version --json`, matching `spark --version --json`.
- Linux builds now use a matching `ab_glyph` and `owned_ttf_parser` pair for Wayland window decorations.
- The lockfile uses `rustix` 1.1.6 and `tokio` 1.53.4 to address two upstream advisories.
- Use `spark.import.toml` to set a color or normal role and optionally pin a codec for a texture. With
  `require_on_export = true`, packed, loose and web players check the pinned caches before replacing a build.
- `spark assets --validate` distinguishes a hand rename from several unclaimed copies with the same hash.
- Streamed worlds now run from the packed executable without a loose world folder next to it.
  Missing cells stay empty even when another game's files are nearby.
- A stale process can no longer overwrite progress another Spark process has saved in the same slot.
  `save.flush()` reports a conflict and leaves the losing edits in memory.
- Rust callers: read `world.particles()` instead of accessing the field and call
  `world.set_particle_emitting(owner, on)` to start or pause births. The Luau property is unchanged.
- The multiplayer starter now accepts a host address, supports opt-in LAN hosting and starts a dedicated
  match on `spark serve` without editing the project. `net.dedicated` distinguishes this launch mode from
  windowed and headless players. `spark test Duel duel` works even next to a directory named `duel`.
- In the multiplayer starter, press L to leave and H/J to start again. `net.id` is nil until the welcome and
  stays stable through a transient reconnect. Reliable corrections now queue alongside other reliable events.
- `spark new --list-templates` lists the installed starter templates. `spark --version --json` reports the engine
  version and the source revision embedded in release builds. `spark schema` reports its schema version and the
  same source revision.
- Luau games and packed players accept `--save-file PATH` for isolated persistence, including when run headless.
  The slot has its own `.storage` directory and reports write failures on exit even across `restart()`.
  Save migrations reject direct writes inside a step to keep rollback atomic. `save.delete` now documents its
  existing boolean result.
- An in-memory save survives `restart()` within the same game, not a new process. Restoring a scene during a
  collision stops delivery of obsolete contacts without using up one-shot handlers for the next scene.
- Scenario tests can drive a virtual gamepad with `test.pad_button`, `test.pad_axis` and `test.tap_pad`.
  `test.sees_exact` checks a whole drawn string. `test.played_sounds()` reports file play requests even in a muted run.
- `spark inspect --json` includes canvas HUD strings, UI range values and camera visibility at the requested aspect.
  `spark api` links to the installed guides and prioritizes a namespace's own functions when looking up that namespace.
- `spark map --summary` and the MCP map tool report counts and loaded scenes from a fresh headless run.
- Clamped visual MCP requests now report `frame_limit.requested` and `frame_limit.applied`.
- The editor's Claude provider accepts a custom model ID for the current session, independent of bundled presets.
- MCP supports per-request protocol negotiation with `2026-07-28` clients and retains the legacy handshake.
  Background requests use a four-worker pool with eight queue slots and support cancellation.
- `spark build` refuses to replace unrelated output, including folders that resemble a Web export or macOS app.
  Keep the hidden build markers in the output directory. If an archive was edited, moved or produced by an older
  build without a receipt, choose a fresh `--out` folder. `--no-zip` leaves the existing archive alone.

### Runtime and rendering

- Load authored scene terrain into the rendered world and physics. Vertical ground probes
  no longer miss a floor one float short of a heightfield boundary. Simulation checkpoints
  with authored terrain store its live height samples in v2; old and terrain-free v1 files still work.
- Preserve glTF vertex colors (COLOR_0), including on skinned meshes and through the model cache.
  Cutout materials use texture and vertex alpha for both sun and point/spot shadows.
- Reposition existing decals by setting `mark.position` instead of recreating a decal every frame.
- Block an export when an inline options table loads an excluded texture, such as
  `decals.add({texture = "mark.png", ...})`. Package recovery refuses incomplete rollback
  journals before moving any backups and keeps temporary lockfiles inside the transaction.

- Observers receive short, budgeted follow-ups when a replicated body stops, rather than
  extrapolating its last movement until the next key frame. A host correction also fences off
  delayed owner moves and acknowledgements when both peers support the extension.
- When an audio output returns, restore the mixer before starting a track and resume the same
  playlist item after a pause. A windowed game started without an output can attach one later.
- A teleport supersedes pending stream requests. Stale results cannot replace a newer visit;
  empty-cell caching is limited to the nearby area. Failed authored cells still count as errors.
- Removing either joint endpoint retires its handle immediately, in 2D and 3D. A collision handler
  that destroys a body no longer triggers a pending water-entry callback for that deleted body.

- Selecting a rigged part of a model spawns the joints required by that part, not its neighbours'
  geometry. Animation on omitted branches no longer moves the outer object.
- `light_complexity` visualizes how many clustered local lights reach each surface (including spot cones).
  Select the view with `--debug-view light_complexity` or `graphics.debug_view`.
- Removing a parent no longer retires a child rescued by its destruction callback. Stopping a streamed
  cell prevents another update of its removed scripts. A replicated replacement with the same node ID
  survives the next frame, and duplicate movement acknowledgements preserve in-progress correction.

- Direct3D 12: the built-in 3D shader now intersects a screen ray with the saved depth plane instead of
  inverting a matrix per pixel, which crashed the Windows FXC compiler. History reprojection accounts for
  perspective jitter. A rejected desktop default surface now reports the compiler error instead of a blank PNG.
- A moving `always` reflection probe can now finish asynchronous updates during continuous motion. Its
  capture position and live box stay separate. Teleports, replacement and world restores discard stale work.
- The editor Profiler can collect GPU pass and TAA velocity timings during Play without waiting for readback.
  Unsupported devices keep CPU and probe timings. Skipped GPU samples are counted separately.
- Starting a new level clears diffuse bounce and automatic exposure, even with identical camera and grid settings.
- `--bench` warns when periodic screenshots make the timing and reflection-refresh counts incomplete.
- Destroying an emitter or one of its parents lets the existing local particles fade at their last world pose
  instead of teleporting to the origin. A stale handle can no longer emit another burst.
- The animation and trail examples now accept the named color `cyan` (`Color.CYAN`, `#00ffff`).
- A packaged texture or model uses only the import cache shipped with it. Missing or stale derivatives fall back
  to the packed source instead of picking up unrelated data from the launch directory. Loose assets still reload.

- Sharing a BC5 texture between a normal map and a color slot no longer drops the source blue or alpha channel
  or reuses normal-map mips for color.
- Reflection probes refresh across frames in interactive runs. The renderer keeps one capture in flight and
  prefilters it on a worker on desktop. Removed, edited or replaced probes cannot publish a stale result.
  Screenshots wait for their probes to settle. Captured face rows now match the reflections' world directions.
- A mirror can reflect a wall lit by a lamp behind the camera. Each probe captures up to 16 local point and
  spot lights without shadow maps. Choose `update = "always"` to follow a moving or changing lamp.
- BMP and WebP textures work in embedded Play, import, inspection and packed players alongside PNG and JPEG.
- Imported color mipmaps are no longer used as linear roughness, metallic, occlusion or normal-map data.
  Terrain atlases keep their per-tile levels to avoid seams.
- TAA tracks moving opaque models and CPU/GPU-deformed meshes as well as camera motion. Replaced models,
  camera cuts and newly uncovered surfaces reject the previous frame rather than dragging it over the new image.

### Editor and playable starters

- Save, recall and manage named panel layouts across projects without putting project paths
  in layout profiles. In embedded Play, watch world-space movement over 180 frames and pause
  when a coordinate crosses a chosen value. A replacement object never inherits an old watch.

- Use one document strip, context-aware side panels and compact Play controls. Preview a fixed
  phone or desktop resolution; Shift+Esc returns keyboard control to the editor.
- Inspect saved asset thumbnails in Project, edit transforms as a unit and sculpt heightmaps into
  a new file. Preview materials in a studio, time clip events and test texture-atlas bursts.
- Find a definition or its uses within a script, complete known names from the API and jump
  from a unique scene reference to its object. No game code is executed to resolve the link.

- Preview and apply material changes, place named events on imported character clips, and compare
  overrides on nested prefab members. Use the scene's undo history for each change.
- Search a shared project index from the command palette. Dialogs restore focus and distinguish
  nested popups. The 2D editor can paint finite tile layers inside aligned Tiled groups.

- Drag a prefab from Project with Shift held to place its pivot on a visible surface. Set this
  as the default in the Snap menu. Each placement is a separate undo step.
- Save and undo follow the focused scene or file, including in a split layout. Selecting objects through
  the assistant focuses the same primary object in the hierarchy and viewport. During Play, the inspector
  and hierarchy count game objects; the debug panel's engine total includes internal helpers.
- Ctrl+F7 starts the game paused on frame one, using the same save rules as Play. Inspect the live
  hierarchy before an object moves away. Press F7 for a 1/60 s step or F6 to continue.
- Move between Scene, Game and Code with Alt+1/2/3. Ctrl+J folds the bottom dock; Ctrl+Shift+E
  focuses Project search. Shortening Project no longer switches its view. Drop a desktop resource
  for review before copying it into the game, without replacing existing files.
- Locate moved projects from the launcher. Apply editor preferences separately from the game's
  window settings. In code, search, jump to a function or line and use Ctrl+Enter to check the
  saved script without saving unrelated tabs. Ctrl+S in a clean script leaves a dirty scene alone.
- Navigate the hierarchy by keyboard. Find a property by path, add components only to objects
  missing them, and open the attached script. Start an Assistant draft from a selection, problem
  or line of code. Tool details fold away; inspect and accept or reject proposed scene edits.
- Paint a runner start and pickups directly in the platformer map. The editor switches sheets when crossing
  between marker and terrain layers. Tiled `spark.markers` layers are readable, but omitted from default
  drawing and collision. Hover a cell for its Tiled GID and one-based Luau call.
- Creating or duplicating many objects reuses the next free name instead of rescanning every earlier suffix.
  Runtime emitters, trails and animators also stop walking unrelated empty objects after each edit.
- Open an asset to see its project location and metadata, locate it in the browser, and copy a path or Luau
  expression for supported textures, sounds and models. Saving from the asset inspector never writes a hidden script.

- Assistant changes stay on the original scene and script revision. Review the old and new lines before applying;
  rejecting a proposal or failing a write blocks dependent edits until your next message.
- Open a finite orthogonal Tiled `.tmj` in the project browser to paint, pick, fill or erase cells and undo whole strokes.
  Mix embedded and shared `.tsj` tilesets. Middle-click a tile to pick its atlas and orientation.
  Changing an image, margin or spacing preserves the map's editing history and reuses unchanged textures.
  Save before Play to see the new collision geometry. Unsupported maps remain editable as JSON.
- The platformer includes an editable character animation strip, gamepad controls, pause and contrast settings,
  and a saved best score. Its scenario covers both keyboard and controller play.

- At compact window sizes the inspector exposes transform fields without hiding the Z controls.
  A locked inspector edits the collider it displays, not the current selection. While a game is starting,
  Stop and Restart apply to that pending game. Large project listings are indexed in the background.
- The embedded Profiler separates CPU render submission from reflection refresh latency, reports sample
  counts and exports render metrics independently of the original frame-phase JSON.
- Deleting a prefab and reusing its ID no longer turns an unrelated replacement into a prefab on disk.
  Undo restores the original instance and its overrides, not just its individual nodes.
- A new look and a simpler layout, in the spirit of Godot and Roblox Studio: Phosphor icons instead of emoji, rounded
  panels, a top bar with **Scene · Script · Game** and the play controls in the middle, an **Insert** ribbon (cube,
  sphere, cylinder, floor, light, camera, empty in one click) and one bottom dock for console, problems, debugger,
  profiler and live scene. **Ctrl+K** opens a command palette over every command, project file and scene object;
  **Ctrl+Shift+A** inserts shapes, lights, cameras and the project's prefabs. The scene view's tools float over the
  view; the inspector shows one card per component with X / Y / Z in the gizmo colors, a filter, and a searchable
  **Add component**. Projects, scene files and shortcuts are unchanged.
- **Assistant** (Ctrl+L): a Claude chat inside the editor, built on the engine's MCP tools (`spark mcp`). It edits the
  open scene with undo, proposes code changes that you approve, and runs check / test / screenshot itself. Sign in
  with `ant auth login` or set `ANTHROPIC_API_KEY`. It also runs on any OpenAI-compatible endpoint (DeepSeek,
  TokenRouter): URL and model in the panel, the key in `SPARK_AI_API_KEY`.
- The editor's GPU device now asks for the adapter's limits, like the game: the scene view and the in-editor game no
  longer fail with "pipeline ensured" on the current surface shader.

### Navigation

- Local avoidance: walkers steer around each other with a deterministic ORCA-lite heading fan, and
  `nav.go` takes `avoidance_priority` (0 gives way, 1 keeps its line) and `max_speed` (an alias of `speed`).
- `nav.obstacle(obj, { carve, radius })` registers dynamic obstacles; `carve` cuts the grid or mesh around the
  object's current bounds without a rebake, and `nav.unobstacle` restores it.
- Runtime links: `nav.link(from, to, { bidirectional, cost, on_traverse })` joins two places (and islands) on either
  surface, `nav.unlink` removes one, and `on_traverse(object, link)` reports each crossing.
- Painted areas: `nav.mark(name, min, max)` and `nav.area(name, cost)` set distance multipliers that change grid and
  mesh routes; the kit’s `crowd-demo` scene shows 30 agents with avoidance, a carving crate and a link.
- A runtime link on the grid must have both endpoints within 2 m of the baked surface (the mesh surface already
  refused an anchor in the air); an unreachable link is an error instead of a link that silently never walks.

### 2D

- Read Tiled object layers with `map.object_layers`, `map:objects` and `map:object`. Named points
  and unrotated rectangles retain IDs, properties and group offsets, with optional draw origin
  and scale. The editor can move them without flattening the rest of the map.

- `draw.light2d` and `screen.ambient`: 2D lights with falloff, an ambient color, hard or soft shadows cast by visible
  `body2d` colliders and by solid tile cells in `draw.tilemap`, up to 64 lights and 4096 occluder segments per frame.
  Lighting is per pixel on the GPU (a big shape is no longer split into cells), and each shadow light gets a polar
  shadow map built on the GPU from the merged tile rectangles used by `collide2d`.
- `particles2d.emit`: deterministic 2D particle emitters in canvas pixels (rate, life, cone, gravity, drag, size, fade,
  burst, stop), drawn after `render()` on the scene layer or `ui`.
- `Skeleton2d.load`, `obj:attach_skeleton2d`, `obj:play_skeleton2d` and `obj.bones`: keyframed 2D skeletons whose bone
  poses follow the object each frame, plus `draw.bones` to draw them.

### Tooling

- A desktop candidate now has an install-check companion for testing the shipped installer, editor, GPU,
  standalone player and save/restart behavior on another machine without a Rust toolchain.
- `spark diagnose` reports a named gameplay object that is outside this frame's frustum as `info`, with no "move it"
  advice: a pickup, patrol point or door ahead of the player is normally off camera. The `--why` verdict and the
  `SPK-CAM-OUTSIDE` registry text agree.
- `spark bench`, `spark inspect` and `spark report` print `culled`: the instances frustum culling removed before drawing,
  next to `instances` and `occluded`, so an off-screen object is visible to an agent.

- Experimental web export: `spark build --web path/to/game [--out DIR] [--json]` compiles the engine and Luau to one
  `wasm32-unknown-unknown` module (Emscripten's clang builds Luau; wgpu uses the WebGPU backend, not WebGL 2), writes
  `index.html`, the wasm-bindgen glue, `files.json` and `game/` into `dist/<Name>-web`, and the page fetches every game
  file into the VFS before starting. Needs a source checkout, an Emscripten SDK (`SPARK_EMSDK`/`EMSDK`) and
  wasm-bindgen 0.2.129 (`SPARK_WASM_BINDGEN`); missing pieces fail with `SPK-1406`/`SPK-1407`/`SPK-1408`. WebGPU is
  required; `net.*`, `jobs.fetch`, `storage.*`, threads, hot reload, gamepads and GPU device recovery are unavailable.
  A test target, not a release channel; the desktop gate stays desktop-only ([ADR 0016](docs/dev/adr/0016-experimental-web-target.md)).
- `spark lint path/to/game [--json]`: a warning-only static scan for traps that compile and start but do nothing - an
  action name passed to a key function (`SPK-1105`), a handle used after `destroy()` (`SPK-1106`), `game.toml` without
  `spark =` (`SPK-1107`), SSGI or volumetric light without TAA (`SPK-1108`), a decal without depth (`SPK-1109`), an
  orbit rig with damping (`SPK-1110`), a joint or vehicle on a bodyless object (`SPK-1111`) and an asset path with the
  wrong letter case (`SPK-1112`). Findings never fail the command; `spark check` prints them as notes, and the MCP
  server exposes the same scan as `spark_lint`.
- Package registry: `spark search WORD`, `spark add NAME[@version]`, `spark update [NAME]` and
  `spark publish-index-entry DIR`. A registry is a git URL or local folder (`registry = "..."` in `game.toml`, or the
  default placeholder) with `index.toml` entries (`name`, `description`, `versions` with `version`, `git`, `rev`,
  `sha256`, `spark`). `spark add` resolves the newest version in its semver range whose engine range accepts this Spark,
  verifies the tree hash, and records `git`/`rev`/`version`; the index is cached in `.spark-registry/` for offline use.
  `spark update vX.Y.Z` still reports the disabled self-update.

### Video

- `Video.load("assets/intro.spv", { looping, volume, autoplay })` plays engine-native `.spv` clips: RLE-compressed
  RGBA frames plus an optional WAV soundtrack, decoded in pure Rust with no system codec or ffmpeg. The current frame
  is a Texture you draw on a material; `play`, `pause`, `seek`, `stop`, `set_looping`, `set_volume` and `destroy`
  control it, and `on("video_ended", fn)` reports the end of a non-looping clip. `seek` waits for the exact frame, so
  scrubbing and tests are deterministic, while normal playback follows the simulation clock on a decoder thread.
  `Video.max` is the per-world limit. See [the video format](docs/dev/adr/0015-video.md) and the kit’s `video-demo` scene.

### Templates

- `spark new --template racing` and `--template thirdperson`: a lap race with a raycast-wheel car, checkpoint sensors,
  a follow camera and a best lap saved with `save.set`, and a third-person character with an orbit camera (with
  collision), jumping and a small level. Both ship render defaults (atmosphere sky, TAA, SSR on the wet-looking road,
  contact shadows) and a scenario test.

### Vehicles

- `vehicle.attach` takes a `drivetrain` table: an engine torque curve, gearbox with reverse and automatic or manual
  shifting, clutch, open or limited-slip differential, a Pacejka tyre per axle with load sensitivity, wheel inertia,
  anti-roll bars, downforce, ABS and traction control. `Vehicle.rpm`, `Vehicle.gear`, `Vehicle:shift(n)` and the wheel
  `slip_ratio` / `slip_angle` expose the telemetry. A car without the table keeps the simple force model unchanged.
- A drivetrain car engine-brakes in gear when the throttle is released (about 30 % of the engine torque at the current
  rpm, fading out below 2 m/s), so it slows instead of coasting at a constant speed.
- The handbrake brakes all four wheels and ignores the throttle, as documented; it used to lock the rears only while
  the engine still drove the fronts. Brake torque is applied before the tyre reads the wheel speed, so a car braking
  out of reverse reaches zero instead of alternating locked and rolling.
- `vehicle.attach` on an object that already has a vehicle is an error (use `vehicle.of` and `detach` first) instead of
  silently replacing the first handle; a `gearbox` with no gear is rejected at parse time.

### Trails and paths

- `obj:trail(spec)`, `trail.attach` and `[node.trail]`: a ribbon made from an object's recent world positions. It fades
  and narrows towards the tail, faces the camera (`align = "view"`) or lies flat on the ground (`align = "up"`), and
  takes a texture. The look is a component saved with the scene; samples are runtime state.
- `line.create(points, spec)`: a standalone world-space polyline drawn as the same ribbon, with `line:set_points`,
  `loop`, a color, width and texture, camera-facing or ground-aligned.
- `Spline.new(points, { closed, kind })`: Catmull-Rom or cubic Bezier curves through every point, sampled by normalized
  parameter (`point`, `tangent`), by arc length (`length`, `at_distance`) or closest point. `path.follow` moves an
  object at constant speed in the fixed step, and `Mesh.extrude` sweeps a 2D profile along a curve into a road or pipe.
- `.scene` files author the new `[node.trail]` and `[node.spline]` components (`trail.of` / `Spline.of` read them);
  The original trails demonstration covered these variants.

### Sound

- Reverb zones: `sound.reverb_zone({ min, max, preset = "room", mix = 1 })` gives every sound the reverb of the room
  the listener stands in. Presets are `"hall"`, `"room"`, `"cave"` and `"outdoor"`; the zone fades in over 3 metres
  beyond its box, so walking between zones crossfades instead of switching; a restart drops them. The handle exposes
  `mix` (read/write), `preset` and `remove()`.
- Positional sounds take `occlusion = true` (quieter and duller behind physics bodies, now smoothed over a quarter
  second instead of stepping) and `doppler = true` (pitch follows the relative speed of the source and the listener).

### Rendering

- `Material:with_subsurface(amount, color, radius)` and `:with_subsurface_thickness(metres)`: subsurface scattering for
  skin, wax, marble and back-lit leaves. The diffuse wraps past the terminator, and light from behind the surface
  shines through thin parts (a leaf, a candle) tinted by `color`, with `radius` as the mean free path inside the
  material. glTF `KHR_materials_diffuse_transmission` / `KHR_materials_volume` import into it.
- `graphics.auto_exposure` (`min_ev` -4, `max_ev` 4, `speed_up` 2, `speed_down` 0.5 EV/s, `compensation` 0):
  automatic exposure (eye adaptation). The GPU meters the frame as the geometric mean of its log2 luminance, the CPU
  adapts the EV at a frame-rate-independent speed and the linear scene is scaled by `2^EV` before color grading and
  tonemapping. Off by default; one frame of lag (the meter is read back without ever blocking the frame).
  The kit’s `auto-exposure` scene shows the adaptation.
- `graphics.render_scale` (0.5..1, same knob as `graphics.scale` in that range): temporal upscaling with
  `graphics.taa`. The 3D scene renders at the fraction, TAA reconstructs it at window size with a Catmull-Rom history
  and a light unsharp mask, and everything after TAA (SSAO, bloom, 2D layer) runs at full size. 0.67 renders 45% of
  the pixels and stays close to native; `spark-render`'s `taa_upscale_bench` (GTX 1660 SUPER, 1280x720) reports
  3.62 ms GPU at 1.0 versus 2.25 ms at 0.67 for a shading-bound scene, while a scene where the post chain dominates
  pays the ~0.2 ms of the reconstruction instead. See the kit’s `temporal-upscale` scene.
- GPU-driven culling: the color pass now draws from compacted instance lists the GPU builds, with one compute pass
  over the frame's instance records (frustum and the previous frame's Hi-Z occlusion) and `DrawIndexedIndirect`
  arguments per batch, so 100k instanced objects can be culled without a CPU round trip. The CPU path remains the
  fallback on adapters without the compute/indirect features, and `spark bench` / `spark report` report `gpu_culled`
  and `gpu_visible` (one frame old) next to the CPU counters. The reference scene is `city-100k` in the kit.
- Dense point lights no longer break the lit pool into rectangular cluster blocks: a cluster keeps its 128 most
  important lights (brightness at the cell) instead of the first 32, 256 lights of moderate range fit without a cut,
  `lights_dropped` counts distinct lights drawn nowhere (never more than the light count) and the new
  `cluster_overflow` counts the light-cluster pairs a full cluster cut.
- Particles without a `texture` now draw a generated soft round sprite instead of hard translucent squares, so smoke,
  fire and dust look right by default; `texture` still overrides it. `ParticleSpec.size` is documented as
  `{ birth, death }` (they need not be sorted), and `SkySpec` names what `top` / `bottom` mean.
- `spark report` fills its per-pass GPU timings (`passes`) only with `SPARK_PASS_TIMINGS=1`, now documented next to the
  other tool flags.
- `graphics.ssr` (0..1) and `graphics.ssr_distance`: screen-space reflections on glossy surfaces, traced through the
  previous frame; misses keep the sky reflection.
- `reflection_probe({ position, size, blend, update, resolution })`: a box-shaped capture of the scene that the surfaces
  inside it reflect instead of the sky (a mirror in a room shows the room), box-projected so it stays anchored as the
  camera moves; up to 8 probes, captured once, every frame or on demand.
- `graphics.ssgi` (0..1) and `graphics.ssgi_distance`: screen-space global illumination, bounce light and colour
  bleeding from nearby surfaces on screen, gathered at half resolution and blurred.
- `graphics.gi_probes`: diffuse irradiance probes (`min`, `max`, `spacing`, `strength`, `auto`), the bounce light of the
  whole scene including geometry off screen, gathered by 64 probes per frame against a coarse voxelization; each probe
  stores its mean hit distance so light does not leak through a thin wall. `graphics.debug_view = "probes"` shows it.
  A `spacing` outside 0.25..16 m, a `strength` outside 0..1, or a `min` that is not below `max` on every axis (when
  `auto` is off) is an error instead of GI silently doing nothing.
- A spot light lights the volumetric fog along its cone, including the searchlight case where the camera looks straight
  down the beam; the fog used to sample the cone at a point perpendicular to the spot axis and render nothing.
- A glass tint keeps exactly the channels it names: absorption multiplies the volume's ambient term too, so a black tint
  no longer renders as white ambient and a red tint as cyan.
- The light API docs now match the runtime: `intensity` must be 0 or more and `range` 0.01 or more; an out-of-range value
  is an error, not a silent clamp.
- `sky({ atmosphere = true })` now follows the sun: moving it re-bakes the sky and its lighting (time of day);
  `follow_sun = false` keeps the first bake. Calling `sky` again is no longer needed.
- `graphics.contact_shadows` (0..1) and `graphics.contact_shadow_length`: small sun shadows where objects touch the
  ground, traced on screen where the shadow map is too coarse.
- `graphics.volumetric_light` also scatters point and spot lights: halos round lamps and searchlight cones in fog.
- `graphics.fog_falloff` and `graphics.fog_height`: height fog, thinning out above a height (misty valleys).
- `Material:with_sheen(amount, roughness)`: fabric sheen (velvet, cotton, felt), a soft glow at grazing angles.
- `Material:with_transmission(amount, ior, thickness, tint)` (and the `transmission`, `ior`, `thickness`,
  `transmission_tint` fields): glass, water and ice refract the opaque scene of the same frame, blurred by roughness,
  tinted by Beer-Lambert absorption over `thickness` and reflecting the sky/SSR by Fresnel. glTF
  `KHR_materials_transmission`, `KHR_materials_volume` and `KHR_materials_ior` import into it.
- `spark diagnose` is quieter and consistent: an object with particles, an animator, a cloth or a vehicle is not
  "nothing to draw"; unnamed objects off camera are one info note listing their ids instead of a warning each; text output
  prints object ids; `--why` gives SPK-CAM-OUTSIDE for an off-camera object like plain diagnose (SPK-RENDER-CULLED is
  now only occlusion). The scene dump lists an object's extra `components`.
- `spark api show Object` (any class or table) lists its members with their signatures, not only the class name.
- `spark screenshot --debug-view NAME` (and the game runner's `--debug-view`): a debug view without editing the game.
- `Material:with_clearcoat(amount, roughness)`: a clear lacquer layer over PBR materials (car paint, varnish).
- `graphics.debug_view`: `"albedo"`, `"normals"`, `"roughness"`, `"metallic"`, `"lighting"` or `"reflections"` instead
  of the lit image.
- `decals.add({ texture, position, normal, size, rotation, color })`: images projected onto the opaque surfaces
  inside a box (bullet holes, scorch marks, road markings), lit like the surface; up to 128, the oldest goes first.
- Custom WGSL that reads the instance record directly sees a new `coat: vec4<f32>` at the end of `Object` (224 bytes).

### Saving

- `save.migrate(version, steps)` upgrades an old save step by step, all or nothing, and stores its version
  (`save.version()`); a save written by a newer game is never overwritten. The key `"$version"` is now reserved.

### Streamed worlds

- `world.stream({ folder = "world", radius = 2 })` loads `world/cell_X_Z.scene` around the camera (or `target`) on a
  background thread and unloads cells beyond `radius + 1`; a frame instantiates at most `budget` cells. The folder's
  `world.toml` sets `cell_size` (default 64 m) and `persistent.scene` is always loaded. `world.on("cell_loaded", fn)` /
  `world.on("cell_unloaded", fn)`, `world.cells()` and `world.stats()` expose the loaded cells and counters; `spark
  bench --json` and `spark report --json` include them as `stream`.
- `spark world split big.scene --cell 64 [--out DIR] [--json]` splits one scene into `cell_X_Z.scene` files by object
  position, plus `persistent.scene` and `world.toml`; splitting the same scene again is byte-identical.
- The kit’s `open-world` scene streams a 7×7 world around a fly camera. A minimap shows which cells are loaded.

### Input

- A key function passed a bound action name now names the function to use instead: `input.pressed("restart")` says
  `(did you mean input.action_pressed?)` instead of only listing valid keys.
- One action map now drives keyboard, mouse and gamepad with analog axes: `input.vector(left, right, down, up)` returns
  the movement vector (x, y) with its length clamped to 1, so a diagonal is not faster than a single direction while
  `pad:left_x+` keeps its analog value. `input.dead_zone(value)` sets a radial stick dead zone, 0..0.95 (default 0.15),
  and rescales the remaining travel to 0..1 so the value is continuous at the edge. `input.save_bindings()` returns the
  bindings as a plain table for `save.set`; `input.load_bindings(t)` validates it (an unknown binding is an error that
  names the action and the text) and replaces every action.

### Vehicles

- A vehicle can be authored in a scene as `[node.vehicle]`: `wheels = [{ position = ..., steer = ... }]` plus
  `engine_force`, `brake_force`, `max_steer` and `grip`. The inspector and commands add, edit and remove it like any
  other component; the driver inputs and per-wheel state are never saved.
- `vehicle.of(obj)` returns the handle of the vehicle an object already carries, so a script can drive a car a level
  authored without `vehicle.attach`.

### Camera

- `camera.rig(opts)` makes an authorable, deterministic camera rig: `follow` (offset, frame-rate-independent position
  and look damping, velocity look-ahead) or `orbit` (distance, yaw, pitch with min/max limits). Both can pull in when
  a ray from the target hits geometry, blend from the current camera over N seconds with smoothstep, and shake with
  trauma 0..1 that decays per second and uses noise seeded per rig. `rig:set(opts)`, `rig:shake(trauma)` and
  `rig:stop()`; the rig updates once per frame after `late_update` and writes the scene camera.

### Physics

- `ground:set_height` lifts the dynamic bodies resting on the terrain as the surface rises under them. A heightfield
  is one-sided, so a body left below the new surface got no contact and fell out of the world.
- Water buoyancy no longer adds energy: a still volume is simulated with one physics substep per fixed step, so a body
  dropped into it bobs down to its waterline instead of climbing out, and `drag` is now a true 1/s rate (not scaled by
  the submerged share). The default `drag` is 2/s so a 100 kg or 500 kg cube settles in a few seconds.
- `physics.character(obj, opts)` returns a stateful `Character` handle: it keeps velocity, ground state, coyote time,
  jump buffering, air control, gravity scale and terminal velocity, climbs steps up to `max_step`, snaps down, slides on
  slopes steeper than `slide_slope`, rides kinematic and dynamic platforms (translation and turn), pushes dynamic bodies
  up to `push_mass` with `push_force`, and crouches with a shorter capsule that refuses to stand under a ceiling and
  stands up again in the open while walking. `obj:move` keeps its stateless behaviour.
- `physics.ragdoll` now makes cone-and-twist joints with limits chosen by bone name (`spine`, `upper_arm`, `thigh`,
  `shin`, `head`, ...), overridable with `limits = { [bone] = { swing, twist } }` in radians. Bodies start with the
  velocity of the last two animation poses; the returned Ragdoll has `drive(strength)` (0 limp, 1 full torque) to power
  the bones back up, `recover(seconds)` to blend back to the animation and resume its clips, and `settled`.
  `rag.bodies` and `rag.joints` list only what is still simulated, so both are empty after `recover`; the bone objects
  stay under the model.
- `physics.rope(a, b, opts?)`: a physical rope of 2..128 capsule segments joined by ball joints and drawn as one smooth
  tube between two objects or world points. It replaces the visual "rope" joint for cables, winches and chains: the
  segments collide, a shorter `length` pulls the load and a longer one sags. `stiffness` (0 springy .. 1 rigid,
  default 1) softens the chain, and `anchor_a` / `anchor_b` choose the tie point; by default an object end is tied at
  the surface facing the other end, so the rope does not start inside its load. The handle has `length` (write it to
  winch), `tension` in newtons, `alive`, `cut(index?)` and `remove()`. The rope's joints are articulated
  (`multibody`), so a long chain carries a heavy load without stretching, and links of one articulation do not
  collide with each other; `physics.joint(..., { multibody = true })` does the same for one joint, and `softness`
  (0 rigid .. 1 springy) softens any joint. A rope spawned closer than its length pulls the load taut at spawn, a
  heavy load no longer gains energy on every swing (a rope world uses four solver iterations), a slack rope reports
  tension 0, and a `bounciness` outside 0..1 is an error.

### Destruction

- `obj:destructible({ strength, pieces, debris_life })` pre-fractures a box-like object into convex chunks, and
  `obj:shatter(point?, force)` breaks it into dynamic bodies that keep the original velocity plus an outward push from
  `point`; the object fires `broken` (globally `on("broken", fn(object, info))`, per object
  `obj:on("broken", fn(info))`). A collision stronger than `strength` breaks it too, `debris_life` seconds removes the
  chunks and `0` keeps them.

### Game AI

- `ai` behavior trees (`ai.tree`, selector/sequence/parallel/inverter/succeeder/repeat/cooldown/wait, actions returning
  `"running"` / `"success"` / `"failure"`, a blackboard per agent), perception (`ai.perceive` with a sight cone and
  raycast line of sight, hearing through `ai.noise`, decaying last-known positions) and steering helpers on top of `nav`
  (`ai.move_to`, `ai.flee`, `ai.patrol`, `ai.separate`). See the `ai` docs page.
- A selector re-tests its children from the first every tick, so a higher-priority chase interrupts a running patrol,
  and a sequence re-checks the condition children above its resumed action, so a `sees` gate ends the branch when it
  turns false.

- `physics.water({ min, max, level, density, drag, angular_drag, flow, waves })` makes a water volume. Dynamic bodies
  inside get buoyancy from their submerged volume, so light bodies float, heavy ones sink and a low keel rights a boat;
  the water also drags them and carries them with `flow`. `obj.in_water` is the submerged share (0..1), and
  `obj:on("water_enter")` / `obj:on("water_exit")` report crossings. Optional deterministic waves (three sine
  components) move the surface; `water:height(x, z)` reads it, `water.level` / `water.flow` are writable and
  `water:remove()` drops the volume.

### Terrain

- `terrain.create({ size, resolution, height, max_height, layers, splat })`: a CPU height grid drawn as chunked LOD
  meshes with up to four baked, triplanar material layers (splat or slope/height rules), a matching rapier heightfield
  collider, and `ground:height(x, z)`, `ground:normal(x, z)` and `ground:set_height(x, z, radius, delta)`, which
  rebuilds the touched chunk meshes, their baked textures and the collider. See the kit’s `terrain-demo` scene.

### AI tooling

- `spark map path/to/game [--frames N] [--json]` reads the scene as an agent plans against it: every object with its
  stable node id, role (`camera`, `light`, `body3d`, `body2d`, `script`, `prefab_root`, `prefab_member`, `mesh`,
  `group`), parent, world position, visibility, components, attached script and prop overrides, and prefab, grouped
  by role with the scripts, the UI and the script errors. MCP: `spark_map`.
- A folder that does not exist or has no `main.luau` is `SPK-1403` (exit code 2) with an actionable fix, and
  `spark schema` lists the new `map` surface next to `logs` and `state-diff`.
- `spark replay record path/to/game --out FILE` records one headless run as JSON an agent can read and edit: the
  engine version, seed, viewport, frame count, fixed step, game folder and every input event in frame order, plus the
  state hash and screenshot hash the run produced. `spark replay verify FILE` replays it and compares both hashes: exit 0
  reproduced, 1 different, 2 not a replay file (a stable error code says why). `--replay FILE` on `inspect`,
  `screenshot` and `check` runs the recorded run instead of the flags.
- Every `spark mcp` tool error now carries a registered `SPK-` code next to its message, in the text JSON and in
  `structuredContent`: `SPK-1700` bad arguments, `SPK-1701` a missing game folder or scene file, `SPK-1702` a runtime
  failure (the child could not start or printed nothing, a timeout, or a command the attached game rejected).
- `spark inspect`, `diagnose`, `screenshot` and `bench` report a failed start as the structured `SPK-` error `spark
  check` gives (`SPK-1100` with file and line, or `SPK-1403` for a missing `main.luau`), never as a raw log or the CLI
  help. An object script that fails no longer aborts these runs: `inspect` keeps the scene and lists the failure in
  `errors` (`code`, `message`, `object`, `node`), and `diagnose` names it. `--input` accepts `DOWN|UP` and `PRESS|RELEASE`
  in any case, `spark api show Mesh.cubee` suggests `Mesh.cube`, and `spark api search` exits 1 when nothing matches.

### Scripting

- An argument error in a method or property setter now numbers the values a script passes from 1
  (`bad argument #1 to \`Type.member\``): mlua counted the hidden self as argument one, so the first value read #2.
  Plain function callbacks keep their numbering.
- `sound:set_position` is a no-op with no audio device, like every other sound call, even for a 3D handle queued on an
  earlier frame (its spatial entry has aged out, but the call must not error).

### Networking

- `net.id` is nil once the session is closed (after a kick, `net.close` or a timeout), as documented, instead of the
  stale peer number until the next frame. `net.stats(peer).loss` reports the loopback link's loss; it used to be
  always 0 because the sender decides which unreliable packets to drop.
- A player's own object is now predicted on that player's client and reconciled by the host. The owner moves it on the
  frame of its input and sends the move with a move number; the host (authoritative, after `validate`) acknowledges the
  newest move it applied together with the pose it has there, and the client drops the moves the host confirmed. A
  disagreement under `net.snap_distance` (4 m) is removed over the next frames at `net.correction_speed` metres per
  second (20 by default, 0 = at once), position only, so a lagging or lossy link makes the body drift instead of
  snap; a move `validate` refuses, a bigger disagreement or `net.correct(obj)` puts the body at the host's pose at once
  and forgets the moves the host never applied. `net.prediction(obj)` reports the last acknowledged move, the
  unconfirmed moves, the measured disagreement and the host's pose, so a game can show lag compensation.
- `spark test` multiplayer scenarios set their link in the test file header: `-- latency: 100` (one-way delay in
  milliseconds) and `-- loss: 0.05` (share of unreliable packets lost). The in-process network runs on a virtual clock
  stepped once per frame, so 100 ms is exactly 6 frames at 60 Hz and the same run delivers on the same frame every
  time instead of depending on wall-clock time.

### Simulation

- Cloth is a scene component: `[node.cloth]` saves its grid, pins and forces, the editor and undoable commands edit
  it, and `cloth.of(obj)` returns the handle of an authored cloth.
- `obj:foot_ik({ left, right, pelvis, max_step, foot_height, weight, layers })`: feet planted on uneven ground
  every frame after the clips, tilted to the slope, with the pelvis lowered so both legs reach.

- `cloth.attach(obj, { width, height, columns, rows, pin, stiffness, damping, wind, gust, gravity_scale, colliders })`
  replaces an object's mesh with a deterministic Verlet grid and returns a handle: `wind` and `gust` are writable,
  `particles` reads world-space positions, and `pin(col, row, on)`, `reset()` and `detach()` steer it. Pins follow
  the object, the ground plane `y = 0` always collides, and `colliders` accepts objects or `{ center, radius }`
  spheres. Flags, capes and curtains are the same call with different pins.

### Animation

- `obj:motion_matching({ clips, features, trajectory, root, sample, search, blend })` and
  `obj:motion_target(velocity, facing?)`: a pose database built from the clips, searched every `search` seconds for the
  pose that best continues the requested path, and cross-faded to over `blend` seconds. The path is the root's future
  places and directions at the `trajectory` times; the features are the places and speeds of the named bones relative to
  the root. The search is deterministic and bounded, and `obj:play` / `obj:stop` end matching.

### Rendering

- `spark import` bakes block-compressed texture caches by role: a normal map (a file name ending in one of the words
  `normal`, `nrm`, `norm` or `n` after `_`, `-` or `.`) imports as BC5, which keeps only x and y and lets the surface shader rebuild z,
  and colour as BC3, or BC7 with `--bc7`. `--no-bc5` leaves normal maps uncompressed and `--bc5` compresses them on
  their own. The cache records its codec (`spark import` prints `imported (bc5)`), a second run reports `current`, and a
  device without BC texture support, or an image whose size is not a multiple of 4, loads the uncompressed chain.
  The BC7 encoder is a from-scratch mode-6 encoder in `crates/spark-codecs/src/bc7.rs`; the bound it documents (mean at
  most 2.0, worst at most 16 per channel) is enforced on its CPU decoder, a GPU test decodes the same blocks with the
  driver and asserts worst at most 8 on a clean ramp, and the CLI fixture uses its own tuned bounds — three different
  numbers for three different fixtures, not one claim about all three.
- In the Hi-Z occlusion scene (one wall and eight cubes behind it),
  instances go from 9 to 1 with 8 reported as occluded and the picture unchanged (mean channel error 0.0). The readback
  never waits for the GPU, and the per-object query is skipped with a provably necessary condition, which measured
  0.25-0.36 ms of the frame. The 2.86 ms p50 recorded in the board is a measurement on the reference GPU (GTX 1660
  SUPER, Vulkan), not a budget; the roadmap budget is p50 under 8 ms, and the A/B run here shows only a relative
  improvement (3.135 to 3.090 ms median p50 in the same window).
- The frame's passes are data: `crates/spark-render/src/pass_graph.rs` declares the sun shadow, light shadow, scene
  color, depth resolve, occlusion record, 2D scene layer and every post stage in the order they run, with the images
  each reads and writes and their live ranges, so a post pass is added, reordered or disabled without editing the
  scene, lighting and post files (a new 3D pass still needs a `PassKind` variant and an executor arm in `scene.rs`).
  The renderer executes that declaration; with `SPARK_PASS_TIMINGS=1` a debug build asserts the executed order
  against it and adds the order and GPU time of every executed pass to `FrameStats` and to `spark inspect --json`.

## 1.0.0 - 2026-12-07

**Preview, not a stable release.** Builds can share this version number. Use
`spark --version --json` and `spark-editor --version --json` to compare their source revisions.

### Version

- Spark reports 1.0.0 across the workspace, CLI, editor and generated templates. `spark new` writes `spark = "1.0"`;
  the API reference, status and roadmap describe the 1.0 line.

### AI tooling

- `spark diagnose` (MCP `spark_diagnose`) runs the same headless state as `spark inspect` and explains why an object
  is invisible, still or detached. Every finding carries a stable `SPK-` code, the cause and the fix, so an agent can
  act without reading prose. `--object NAME` narrows the report; exit code 1 means a real defect.
- MCP `isError` now means the call itself failed: bad arguments, a broken environment or a timeout. A check, test,
  screenshot or diagnose that legitimately finds a problem returns `isError:false` with the structured errors, so an
  agent reads the result instead of retrying a call that already ran.
- `spark build` validates the game before packaging. A syntax error, a broken prefab or a missing asset now fails the
  build (exit 1) instead of producing an executable and exiting 0, and `build --json` carries the whole `spark check`
  report as `validation`. `--skip-check` packages without validating; `--allow-broken` packages despite errors and
  reports them as a warning; `--check-frames N` also exercises N frames before packaging.
- MCP serializes the tools that write inside one game folder. Two `spark_test`, `spark_build` or `spark_screenshot`
  calls on the same game now wait for each other instead of sharing `tests/snapshots/`, `dist/` and
  `screenshots/`; read-only tools and calls on other games still run in parallel.
- `spark logs path/to/game [--tail N] [--json]` reads what the last run wrote (`error.log`, the game's own `*.log`
  files and a packed game's crash logs), newest file first, each line with its file and line number. MCP:
  `spark_logs`.
- `spark schema [--json]` prints the machine-readable contract of the build: every component field with its type,
  unit and default, every event, and every Luau global with its signature, generated from the same registry as
  `spark api show` and the docs, ordered by name. MCP: `spark_schema`.
- `spark state-diff a.json b.json [--json]` compares two `spark inspect --json` reports and prints only what changed:
  objects added or removed and each field whose value differs, matched by node id so a rename is not an add plus a
  remove. Exit 0 identical, 1 different, 2 bad input. MCP: `spark_state_diff`.
- `spark profile path/to/game [--frames N] [--json]` runs the same headless path as `spark check` with profiling on
  and reports per-system CPU time (`input`, `scripts`, `fixed_update`, `update`, `physics`, `animation`, `audio`,
  `render_submit`, `scene`, `other`) with calls, mean, last and share, ordered by descending mean, plus the measured
  timer overhead. Profiling is off by default and reads no clock when off. MCP: `spark_profile`.

### Release verification

- In this preview, local verification and CI shared a desktop gate for clean commits, minimum Rust versions,
  GPU checks and installed CLI and editor smoke tests. The release workflow collected the verified archives.
- The generated `SpawnProps`, `BodySpec`, `ColliderPart`, `Body2dSpec`, `ColliderPart2d` and `LightSpec` tables are
  checked against the script parsers: every documented key must reach a typed converter, and undocumented keys stay
  rejected. Units, ranges and defaults come from the same registry text the gate regenerates and compares.
- Updated the ZIP writer and the Linux accessibility stack's D-Bus XML dependency for the release audit.
- Preview builds refuse `spark update` without downloading or running an installer. Install the release archive
  manually after checking its checksum. The checksum does not authenticate the publisher.

### Security
- `spark install` and `spark add` refuse a git source that uses a transport helper (`ext::sh -c ...`, `fd::3`,
  `file:///...`). Git runs those on this machine, so an untrusted `game.toml` could execute a command; only
  `https://`, `http://`, `ssh://`, `git@host:path` and local folders are accepted now, and every git call also sets
  `GIT_ALLOW_PROTOCOL` and disables the two helpers.
- `spark-net` bounds what an unauthenticated peer can make it allocate: a packet queue and a total-bytes budget with
  a drop counter, and a per-source limiter on `CONNECT`, so a flood of small packets or handshakes cannot grow memory
  without bound. A normal packet still gets through after the cap is hit.
- `THIRD_PARTY_LICENSES.md` ships the Luau runtime license (it is linked into the binary through `luau0-src`) and no
  longer contains the unfilled `{yyyy}` appendix of the Apache text. The release checks also detect stale notices.

### Editor
- **One Play path.** The menu, the toolbar and `F5`/`Ctrl+P` all go through the same entry point, which saves (or
  explicitly snapshots) the open scene before the game starts. The viewport path no longer runs a stale scene.
- **Editor-wide shortcuts.** `Ctrl+P` (pause), `Ctrl+Shift+P` (step), `F5`/`F6`/`F7` and the save keys are handled
  once at the top level, so they work whatever has focus; a scene undo (`Ctrl+Z`) still yields to a text field, and a
  modal dialog or the running game still owns the keyboard.
- **A prefab keeps its environment.** Making a prefab no longer resets an `Environment` component to the defaults;
  only a scene may edit the environment. A round-trip test (scene -> prefab -> instance) compares it exactly.
- **`make_prefab` is one undoable step** that owns the file it writes; undo restores the scene exactly and removes the
  file it created, and the prefab path must stay inside the project folder.

### Rendering
- Objects draw from a per-frame **instance storage buffer**: one indexed draw per `(mesh, material, skin)` batch
  instead of one per 64-object uniform window. 5,000 identical objects are 1 draw call and 1.04 MB of records
  (previously 79 draws). The buffer grows geometrically, and a batch split at the binding limit never drops an
  object. A GPU that cannot grant two storage buffers is refused at device creation with a message that names the
  requirement, instead of shipping pipelines that fail validation.
- Point / spot lights moved out of the frame uniform into a read-only storage buffer (`@group(0) @binding(6)`,
  `array<Light>`). Read `lights[i]` instead of `frame.lights[i]` in a custom surface shader; `frame.light_count.x`
  is unchanged. **Breaking for a hand-written surface shader that used the old name.** The visible-light budget rises
  from 64 to 256 (`Light::MAX_VISIBLE`; 8 may still cast shadows), and `FrameStats::lights_dropped` reports the
  visible lights the budget left out (culled lights are not counted).
- GPU skinning keeps one palette per **drawn instance**, not one per mesh: two animated instances of the same mesh no
  longer overwrite each other's pose. The renderer packs every pose of a frame into one palette buffer, uploads it
  once when anything moved, dispatches one compute pass for the frame, and shadow passes read the same deformed
  vertices. `Batch3::skin` is now an `ObjectId`, so a skinned instance is never merged into an instanced batch.
- A native desktop GPU is no longer opened with the WebGL2 limit baseline. The device is chosen from an explicit
  profile: `desktop` (the WebGPU defaults raised to what the adapter reports, plus `TIMESTAMP_QUERY`,
  `INDIRECT_FIRST_INSTANCE`, `MULTIVIEW` and `PIPELINE_CACHE` when the adapter offers them) or `limited` (the previous
  conservative request, used for a GL/ANGLE adapter or one below that baseline). Each requested feature is
  intersected with the adapter, so device creation cannot fail on a missing feature, and the chosen profile is
  logged and readable as `Renderer::gpu_profile()` for `spark diagnose`.

### Documentation
- The API reference is split into 16 focused pages under `docs/api/` (each under 20 KB), generated from one source
  table: `docs/SPARK_API.md` is now a short router, `llms.txt` routes an agent to the page that answers its task, and
  a test fails when an item is on zero or two pages, when a page leaves the context budget, or when `llms.txt`
  stops reaching a shipped page. Field defaults and units from the registry survive into `api.json`, `spark api
  show` and every page.
- `spark new` ships `docs/CONTRACTS.md`: one table of the units, axes and angles, and one of the `kind`/`type` field
  names that differ between files and Luau. A new test fails when a shipped page links to a page that is not shipped,
  or when the documented light budget stops matching `spark_core::Light::MAX_VISIBLE` (now 256, 8 of them shadow
  casters, in both `SPARK_API.md` and `SPARK_SHADERS.md`).
- `spark new` writes its starter scenario test as `tests/template_smoke.luau` instead of `tests/smoke.luau`, and the file says what it is: a test of the starter game that should be deleted or rewritten when `main.luau` is replaced, so a new game no longer inherits a red test for the old template's HUD.
- The generated Luau definitions no longer mention `vec2(...)` or `vec4(...)`: a two-component vector is written
  `vec3(x, y, 0)`, and a test rejects any default that names a constructor the API does not declare.

### Correctness
- The 32-layer budget is now enforced by the world, not by whichever bodies happen to be alive. Destroying every
  body that used a name no longer frees it, and a 33rd name from any path (`physics.layers_collide`,
  `physics2d.layers_collide`, `obj.layer = ...`, placing a body, or loading a scene) is an error that names the limit
  instead of being silently aliased to the last bit. Scene loading checks every layer name before it spawns anything.
- An object script's `on_collision` now runs for **2D** bodies as well. It was gated to the 3D solver, so a pickup or
  a door script that worked in a 3D game was silently dead in a 2D one (`collision2d` events did fire).
- `physics.joint(..., { limits = { min = -1, max = 1 } })` works as documented. It used to read only the positional
  `{ -1, 1 }` pair, so the documented named form failed with "expected a number, got nil". Named keys now win, the
  positional pair still parses for older scripts, and any other key is an error.
- `obj:forward()`, `obj:right()` and `obj:up()` return **world** axes, like `world_position()` and `bounds()`, as
  `CONTRACTS.md` always said. They used to use the object's local rotation, so a child of a rotated parent reported a
  direction that disagreed with its own world position.
- A `[node.overrides]` table on a node that is not a prefab instance is now a load error with the line of the table.
  It used to load silently and be dropped on the next save, so an override written on the wrong node did nothing.
  Overrides still work on instances (`prefab = "..."`), in scenes and in prefabs.
- `spark check` says why the run stopped. The report carries `ended`: `limit` (every requested frame ran),
  `quit` (the game called `quit()` early, with a note saying the rest was not exercised), `error`, `startup` or
  `static`. `ok:true` with 3 of 60 frames no longer looks like a completed run.
- `spark check` and `spark inspect` report the validation profile and both requested and executed frames.
  `--frames 0` is a startup-only check and says so instead of looking like a completed run.
- Inspection, screenshots and scenario runs share a reproducible run: `--seed` and `--input` are accepted by
  `spark inspect` and `spark screenshot`, `spark inspect --screenshot FILE` saves the picture of the inspected frame,
  and the reports carry `run` (`seed`, `frame`, `viewport`, `input`). `spark check --json` reports its `seed`.
  MCP `spark_inspect` with `screenshot: true` returns both, and the server answers a long tool call while it runs
  instead of holding back the next request.
- The rules behind the first API areas (scenes, transforms, physics, input, UI) are in `docs/CONTRACTS.md` and run as
  executable contracts in the gate. `docs/spark.d.luau` exports its type aliases, so a game can annotate `Key`,
  `ParticleSpec` and the rest, and `spark check --types` catches a wrong value.
- `spark check --types` reports the analyzer and version that ran, and the shipped `docs/spark.d.luau` now
  loads in luau-lsp (the reserved `local` key is quoted). The release gate downloads a pinned luau-lsp with
  a checked checksum, so type diagnostics are reproducible from a clean checkout.
- Package recovery can run on its own (`spark install --recover`), even when the source is offline. Builds refuse
  unfinished package transactions or declared packages that do not match `spark.lock`. New projects preserve exact
  package and lock bytes in Git checkouts.
- Scene and prefab saves compare and replace under the same lock. File-based MCP exposes a revision for stale-edit
  checks, and the editor keeps a rejected visual or text edit as a recovery draft without overwriting the other save.
- The model preview can scrub an animation to a chosen time and pauses while it is being scrubbed.
- Animation state machines support two-parameter blend spaces for directional movement.
- Add per-instance glTF morph targets and animated weights, including on skinned meshes, and retarget clips between models relative to their bind poses.
- Add an optional analytic binaural spatial effect for positioned sounds, with listener-relative direction and head shadow.
- Add `timeline` for synchronized property tracks and events, with pause, resume and cancellation.
- Add named animation layers with node masks, additive blending and clip event markers.
- Add `draw.sprites` to draw 2D sprites in stable depth order.
- Tiled JSON maps load by path or stable ID and support external tilesets, multiple atlases, tile rotations and flips, nested tile groups, parallax and sparse infinite chunks. Asset moves update Tiled references. Added rule-based autotiling and a pixel-snapped 2D camera.
- Mixer buses support a configurable compressor, three-band equalizer and adjustable feedback delay. Music playlists advance and crossfade based on actual playback position.
- 3D bodies can have multiple collider parts in one rigid body, with queries, contacts and joints at body level. Kinematic character movement accepts per-call step, slope, snap, up-direction and sliding options and sees new bodies before the first step.
- Added independent XY physics with compound bodies, layers, collision events, queries, joints and a kinematic character controller.
- Animation clips can have per-instance named time markers delivered to object event listeners, including loop wraps and reverse playback.
- The scene editor reloads nested prefabs without reopening the document. Surviving nodes keep their IDs, old runtime handles are rejected, and undo and redo use the new prefab baseline.
- The scene editor reloads textures, cubemaps, shaders and compatible models without reopening the document. An invalid update leaves the previous asset in use.
- A failed scene reload or switch keeps the unsaved document and its recovery draft. Save conflicts compare bytes, including invalid UTF-8.
- Luau rejects kinematic velocity and unmanaged coroutine waits and stops consecutive restart loops. Repeated dynamic-body teleports emit a warning, and `spark check` reports missing translations as notes.
- Asset checks distinguish status text in the `scene` template and `08-scenes` example from file references, including missing paths with spaces. Repeated asset renames keep the registered ID.
- Prefab reload replaces the affected instances as one transaction. After rejection, runtime saves, snapshots, loads and spawns keep using the accepted versions.
- Package operations recover legacy markers when the owning process is confirmed gone and flush staged package data and lock backups before commit. Power-loss behavior remains unverified.
- Added a content-checked offline import cache for texture mip chains, optional BC3, and glTF geometry, animation, tangent frames and LODs. Both synchronous and background loads use it. Exports use deterministic archive metadata.
- Added retained widget trees, anchors, rich labels, multiline input, bidirectional text shaping, primary-touch pointer input and an AccessKit tree in the desktop runner.
- The worker pool now runs bounded isolated Luau computations, HTTPS requests to manifest-approved hosts, private text storage and native text file dialogs. Added per-asset CPU budgets and GPU payload reporting.
- Asset previews show registry IDs. Renaming assets from the editor updates references and keeps existing IDs.
- Added the desktop task board reference project with 5,000 virtual rows, responsive layout, editable tasks, two languages and persistence.
- Application UI adds weighted grids, widget themes, localized menu and dialog labels, word navigation, native text clipboard support and IME composition previews.
- Model workers now prepare geometry, materials, textures and animation in the background. The frame thread publishes at most one prepared model per frame. The loader bounds the queue and keeps cancelled workers counted until they stop.
- `spark bench` reports frame times including startup frames, frames exceeding the 60 Hz budget and per-asset CPU memory. The 50-model workload verifies that registered assets and mesh data are reclaimed after release.
- API search recognizes common gameplay terms. MCP adds a guide table of contents, section reading, PNG comparison via `spark_diff`, and format checks and migration via `spark_migrate`.
- Luau physics queries see spawned and destroyed colliders in the current frame, including before the first physics step.
- Scenario waits, timeouts and key holds advance in unscaled simulation time, including when `time.scale = 0`. If a scenario reaches `--max-time` while paused, the error points out that game timers are paused.
- Application UI adds tabs, dropdowns, modals, confirmations, virtual lists, tables and trees. `jobs.read_text` reads a text file on a worker thread.
- `Texture.load_async` / `Model.load_async` return a `Loading` handle for progress, cancellation, errors and retrieving the result. Loaders accept stable asset ids (`Texture.load("a0001")`).
- `asset(id)` in Luau returns the current path of an asset by its stable id from `spark.assets.toml`, so a renamed file does not break the game; an unknown id is an error with the closest id.
- `spark assets --rename OLD NEW [--dry-run]` moves an asset and rewrites every reference to it (`./x`, `../x` and game-relative styles are kept), keeps the asset's id and refuses a wrong extension, an existing target or a path outside the game. Also MCP `spark_assets` (`rename_from`, `rename_to`, `dry_run`).
- `spark assets`: asset registry with stable ids (`spark.assets.toml`), SHA-256, renames and edits tracked, who uses what, unused assets and broken references with suggestions. `spark check` reports missing assets as `SPK-1103`. MCP: `spark_assets`, `spark_bench`.
- `spark inspect` also reports `time`, the named UI widgets, `physics` (recent collisions) and `resources`. `spark check --json` errors carry `actual`, `expected` and `suggestions`.
- Developer docs now separate current status, roadmap, architecture and open risks; the 20-task agent benchmark remains specified but not yet run.
- Scenario tests find UI by meaning: `test.widgets()`, `test.widget(id)` and `test.click_widget(id)` use the id the game gave a widget instead of pixel coordinates. The `app` template's test uses them.
- `spark new --template` adds genre starters: `platformer`, `topdown`, `puzzle`, `fps`, `multiplayer` and `app` (desktop UI with saved data). Each has a scenario test that `spark test` runs green.
- Replication paces its sends by game time instead of the wall clock, so scenario tests (which step frames faster than real time) see replicated moves.
- `spark check` errors: `Color.rgb` channels above 1 and global `on_collision` / `on_destroy` / `on_reload`; note: angles that look like degrees. `spark new|docs|api|migrate|update --help` print their usage.
- The scene dump (`spark inspect`, `--dump-scene-json`) adds `in_view` (the object's bounds touch the camera frustum at 16:9; `null` without bounds), `tags` and `script` per object.
- `spark check` finds wrong API names statically (`SPK-1102`): an unknown `Namespace.member` or a mistyped `:method()` is an error with line and suggestion even in branches no frame reaches. Property typos on objects still need `--types`.
- Regression test: node ids across undo, redo and reload.
- Regression tests: handles taken before `scene.restore` or a replacing `scene.load` never reach the new scene's objects (`obj.id` is only a slot number; `==` includes the generation). A replication soak test combines loss, duplication, jitter and a cut link with 100 moving objects.
- Replication tests cover a lost position delta followed by a rotation-only delta, convergence on the next full refresh, and a chunk with a malformed second entry leaving the replica untouched (ADR 0010 acceptance 3 and 5).
- Package operations use an operating-system lock and recover journaled transactions after a terminated process.
- Replication preserves updates when another object cannot be serialized or another peer's send fails. Session changes clear stale replication state, and ownership changes are sent to clients.
- Ending a client session removes its replicated scene copies, so reconnecting to a new session can recreate the same nodes.
- Replicating a parent whose descendant is already replicated is rejected before clients receive conflicting scene trees.
- Package transactions journal replacements and restore the previous package tree, game manifest and lock after an interrupted commit.
- Package operations reject malformed lock entries and refuse to proceed when an unfinished transaction has retained backups.
- UDP rejects inconsistent fragment counts and invalid fragment lengths.
- Package add and remove restore previous files and metadata when the lock commit fails.
- Package installation rolls back removal of undeclared packages if the lock commit fails and reports directory-reading failures.
- Replication validates complete state chunks before applying them. Protocol 5 uses independent state chunks, field-group sequence numbers and object incarnations; peers using older protocols are refused.
- Restart no longer revives stale object handles: scene slot generations survive world reset.
- Scene editor saves detect external file deletion and unreadable files rather than silently replacing them.
- Package installation rejects invalid or incompatible engine versions declared in package.toml.
- Package health detects changed dependency sources, and invalid UTF-8 manifest/lock files are not treated as missing.
- spark install --locked verifies the exact dependency set and content hashes before installation without rewriting spark.lock.
- Package installation stages all dependencies before replacing installed ones and rolls back ordinary commit failures.
- Replication rejects oversized JSON fields; unused state bandwidth accumulates and dirty objects rotate fairly.
- Scenario tests reject colliding snapshot filename prefixes and snapshot names within a test.

### Nested prefabs (scene and prefab format v2)
- A `.prefab` may contain instances of other prefabs, to any depth. Overrides and added children inside nested instances use a path of node ids (`"d1/handle/knob/material.color"`, `parent = "h1/d1/handle/knob"`). Cycles are an error that shows the chain; nesting is limited to 256 levels (the hierarchy depth limit) and 200000 expanded nodes.
- `format_version` is now **2**. Version 1 files still load; `spark migrate` rewrites them (only the version changes). Spark writes version 2, so older Spark versions cannot open files saved by this one.
- Errors name the file, the line and the chain of instances; `spark check` reports broken nested prefabs as `SPK-1200`.
- Hot reload: a prefab file that changes on disk rebuilds every live instance that uses it, also through nested prefabs (node ids, scene overrides and run-time changes are kept).

### Behavior changes (stricter validation; check your game if it relied on the old leniency)
- **Numbers must be finite.** `NaN`, `inf` and values that overflow a float now raise an error naming the argument
  (before: `every(0/0, fn)` fired 1000 times per frame, `Mesh.cube(0/0)` made a broken mesh, `camera.fov = 0/0` blanked the screen).
  Applies to every numeric argument, vectors and colors.
- **File paths from game code stay inside the game folder.** `Texture.load`, `Model.load`, `Font.load`, `sound.play`, `Shader.load`,
  `sky { cubemap = ... }` and `require` reject absolute paths, drive letters (`C:`), UNC paths, `..` above the game folder and
  `:` (before: any file on the machine could be opened). glTF / FBX texture lookup rejects drive prefixes too.
- **`spark test` fails when a script on an object fails** (before: PASS). `test.expect_script_error("text")` announces one
  that is meant to happen.
- **`spark check` loads every `.scene` / `.prefab`** of the game, used or not: syntax, prefabs, models and scripts that do
  not exist are errors (`SPK-1200`).
- `spark check --types` is an error when luau-lsp or `docs/spark.d.luau` is missing, or luau-lsp itself fails (before: a note).
- `spark build` refuses to write over the game or over files it did not make; a failed archive is an error, and a failed
  build leaves the previous one in place. `--json` lists the artifacts.
- MCP `scene_apply` with `dry_run` and no `path` is refused (it used to change the running game).
- Minimum Rust version of the engine and CLI: 1.89 (what the dependencies need).
- Unknown `--flags` when running a game are an error with a "did you mean" hint (before: ignored, a window opened).
- `obj:every(0, fn)` is an error like the global `every(0, fn)`.
- **Reading an undefined global is an error** with a suggestion (`unknown global 'mth' (did you mean 'math'?)`). Writing new
  globals and `rawget(_G, name)` still work; `if some_unassigned_global then` now fails - declare it with `local` first.
- **A misspelled callback is an error** (`function Update`, `fixedUpdate`, `Render`, `draw2d` -> "did you mean 'update'?")
  instead of never being called. Helper names like `updateScore` are not affected.
- `on` / `once` / `obj:on` / `obj:once` reject a near miss of a built-in event (`colision` -> "did you mean 'collision'?").
  Custom event names still work.
- **Luau sandbox:** built-in libraries (`math`, `string`, `table`, ...) and Spark API tables (`Mesh`, `Material`, `input`, `ui`,
  `draw`, `sound`, ...) are read-only; writing to them (`math.sin = nil`, `Mesh.cube = f`, `setmetatable(string, ...)`) fails
  with `SPK-1007`. Scripts get their own writable globals shared by `main.luau`, modules, tasks and tests; `_G` and callbacks
  work as before; your own globals are always read with their current value in every file (main, modules, tests).
  Side effect: `math.*`-heavy scripts run about 3x faster (Luau safe-env fast paths for built-ins).
- `--devtools` accepts only loopback addresses and is ignored by packed (shipped) games.
- An unknown key in a `spawn{...}` table suggests the closest one (`colour` -> "did you mean 'color'?"); the list of allowed
  keys in that message is in a new order.
- **Unknown object fields are errors for reads too** (`cube.postion` -> "did you mean 'position'?"); before, reading one
  returned `nil`.

- **`save` keeps number keys:** `{ [1] = "a", [3] = "b" }` comes back with numbers as keys (before: the texts `"1"`, `"3"`). Values
  saved by older versions still have text keys. A NaN in a vector is an error.
- `restart()` and hot reload reset bus and master volumes, bus effects and pauses, and `Font.fallbacks`: apply saved
  settings in `start()`.
- Presses made while `time.scale = 0` no longer reach `fixed_update` after the pause.
- Options that were ignored are errors: `limits`, `axis`, `motor` on a joint that is no hinge or slider, `length` on one that
  is no rope or spring, `stiffness` / `damping` on one that is no spring, unknown keys of `motor` and of `pick` options, a
  negative force of `set_motor`, a NaN or negative `max` of `raycast`, `pick`, `physics.sweep`, a third number in a particle
  range. A particle `color = { 1, 0.5, 0 }` is one color (before: two hex numbers, the third lost).
- `spark test` under CI (`--ci` or the `CI` variable) fails on a missing snapshot instead of writing it.
- Methods of a destroyed object that did nothing or answered as if it were idle are errors: `stop`, `is_playing`,
  `animation`, `animation_time`, `set_animation_speed`, `animations`, `find`, `paint`, `children`, `emit`, `emit_later`,
  `after`, `every`.
- A NaN or infinite position of `draw.sprite` and `draw.tilemap`, or `max` of `physics.raycast_all`, is an error.
- On `self` of an object script, a name one letter away from a member or method (`self.positon = ...`) is an error.
- Listeners and timers owned by a destroyed object go at the start of the next frame (before: they stayed until their
  event was emitted again, keeping their closures).
- The object that draws particles is no longer found by `find` / `find_all`, hit by `pick` or listed by `spark inspect` and
  test snapshots.
- Model animations are updated in a fixed order (by object), so state machines of several objects behave the same every run.
- Reading `graphics.post` returns a scene-size pass as `{ shader = s, size = "scene" }` (before: the size was lost).
- **More arguments are checked** instead of being clamped or ignored: segments and cells of `Mesh.sphere` / `cylinder` /
  `Texture.checker` / `Material.checker`, fog `far` above `near`, a zero sun direction, `times` of `every`, `fps` of `draw.sprite`
  without `grid`, volume / pitch / pan / fade / range of sounds (and a did-you-mean for bus names), spot angles and other angles
  above 2ПЂ (a hint to use `math.rad`), colors written as `0xAARRGGBB`, a 33rd physics layer and unknown layer names in queries.
- **Tiled maps that Spark cannot show are errors** (several tile sets, margin / spacing, group layers, infinite maps) instead of
  loading wrong; `Tilemap.load{ layers = {...} }` keeps the order of a list. `map:move` has a step limit.
- `game.toml` is read as real TOML: lists over several lines and commas inside quotes work; `[sections]` are an error (they
  were ignored); width and height above 16384 are an error.
- `spark screenshot` / `inspect` / `bench` / `diff` / `golden`: a bad `--frames`, `--tolerance` or `--max-bad` and unknown extra
  arguments are usage errors (exit 2) instead of using the default. `spark test` / `spark check` print a JSON error with
  `--json`; `spark test` with a folder that is no game is an error, not a test filter; `spark update` usage errors exit 2.

- Normal and ORM maps are read as plain numbers with mips of their own kind (before: through the sRGB curve, with color mips):
  distant PBR surfaces look rougher and less noisy than before.
- glTF models: opaque materials ignore the alpha of their texture (as the format says); masked ones use their own cutoff.

### Added
- **Packages** (ADR 0007): shared Luau code and assets. `spark add NAME --path DIR | --git URL [--rev REV]`, `spark remove`,
  `spark install`, `spark packages`; `[dependencies]` in `game.toml`, vendored into `packages/`, pinned by `spark.lock`
  (git commit, SHA-256 of the files); `require("@pkg/name")`; `spark check` reports a missing or edited package (`SPK-1300`).
  A package runs in the game's sandbox (no native code).
- **Networking** (ADR 0008, 0009): `net.host` / `net.join` / `net.send` / `net.on` - named messages with Luau data between a
  host and its clients, handled at the start of the frame; joins, leaves with a reason, kicks, a password, the same game only,
  flood limits, `net.stats`. Over UDP with three channels (`reliable`, `unreliable`, `sequenced`), fragmentation, resends,
  RTT, heartbeat and a congestion window; a swappable transport (loopback with simulated loss and latency for tests).
  `net.join` returns at once (`net.on("join")` / `net.on("leave", reason)`). A lost link is dialed again for 10 s and keeps the
  player number (reliable messages wait); `net.tick` is the host's tick on every side. `spark serve` (and `--serve`, `--port`,
  `--public`) runs a game as a dedicated server. **Replication:** `net.replicate(obj, { sync = {...} })` sends an object to
  every client (later joiners too), with its transform and synced fields in a compact binary form within a bandwidth
  budget, interpolated on clients; destroy follows. Objects a player owns (`owner = peer`) move on that client at once and
  the host follows (`validate` may refuse a move: the owner is corrected; `net.correct`); `net.rpc(obj, "rpc_x", ...)` calls
  `rpc_` methods of object scripts on the other side; `net.relevance` leaves far objects out. **Multiplayer tests:**
  `-- players: N` at the top of a `spark test` file runs it on N instances of the game on an in-process network (no sockets),
  `test.player` / `test.players` / `test.sync(name)`, snapshots per player. F1 overlay: a network section (role, tick, rtt,
  loss and bytes per second of every peer). Not yet: encryption, NAT
  traversal, a web transport, input replay on the host.
- **Physics:** collision layers (`body = { layer = ... }`, `physics.layers_collide`), joints (`physics.joint`: fixed, hinge,
  slider, ball, rope, spring; limits and motors), `physics.raycast_all` / `overlap` / `sweep`, query options
  (`layers`, `sensors`). Scenes with many resting bodies cost less per step.
- **Input actions:** `input.bind`, `input.action` / `action_pressed` / `action_released` / `strength` / `axis`, `input.bindings` and
  `input.captured` for controls menus.
- **UI:** text fields, scroll areas, `ui.split` layout, keyboard and gamepad focus (`ui.navigation`).
- **Animation:** state machines with blends (`obj:animate`), root motion, two-bone and look-at IK (`obj:ik`); models loaded from a
  `.scene` can be animated.
- **Audio:** low-pass and reverb per bus (`bus:effects`), `occlusion` of 3D sounds.
- **Particles:** `obj:particles` (emitters with ranges, color and size over life, sprite sheets).
- **Navigation:** `nav.bake`, `nav.path`, walking objects with `nav.go`.
- **2D:** tile maps (`Tilemap`, `draw.tilemap`, Tiled files, `map:move` collisions), `draw.camera`, sprite animation (`fps`, `frames`).
- **Localization:** `locale.load` (CSV, JSON), `tr(key, params)` with plural forms and fallback languages.
- **Saved games:** `scene.snapshot()` / `scene.restore(text)` keep a whole scene in `save`.
- **Fonts:** `Font.fallbacks` for characters a font does not have.
- **Temporal antialiasing:** `graphics.taa`.
- **Cascaded sun shadows:** `graphics.shadow_cascades` (1..4, default 1).

### Fixes
- **Memory falls when a level is left:** models, textures and cubemaps loaded only for the old level are freed after a scene
  replace; a document that fails to load leaves no assets behind; a failed model load leaves nothing half-made.
- Long sound files (over 512 KiB) are streamed instead of decoded whole into memory.
- Navigation: a target on another island is refused at once (no full search each second); stuck walkers search again after 1,
  2, 4, 8 s; neighbours are found through a grid; a walker under a turned parent faces where it goes.
- Models: zero quaternions are no rotation; deep rigs are computed fully and cyclic node trees are an error; `stop` / `speed`
  attach the animation to the model most of the meshes come from.
- Losing focus releases gamepad buttons and axes too; scroll areas that are not drawn any more are forgotten; packed builds
  refuse names that differ only in case and files over 1 GiB; a transient child is not saved in a scene; a restored snapshot is
  no longer reported as the level file.
- Editor: only a prefab the open scene uses reloads it; instancing a prefab too deep for the scene is refused (one undo step);
  lost file-watcher events rescan the project; drafts are written on a thread and only when changed; thrown-away edits leave no
  draft; a rename that only changes case is allowed.
- Rendering: renderers on a shared device (the editor) share one device-lost flag; recovery after a driver reset makes the new
  device before it drops the old one and retries with a pause; a frame that could not be presented is not counted (screenshots
  wait for one); a mesh edited with another vertex count is uploaded again; TAA history and shadow cubes are dropped on a level
  change, a restart and a camera cut; a capture (F12) on the first TAA frame no longer mixes in an empty history.
- Mip chains of textures, normal / ORM maps and sky cubemaps are drawn on the GPU instead of computed on the CPU at load (a
  large texture no longer stalls the frame). Colors now use the exact sRGB curve, so distant textures may differ very slightly.
- With `graphics.taa` the 2D "scene" layer (sprites, text drawn into the 3D image) is drawn after the temporal pass: thin lines
  and small text are no longer blurred.
- Editor: the game view is built on a worker thread; saving a heavy game no longer freezes the editor, the old picture stays
  until the new one is ready, and Play starts when its game is built. Physics and audio backends must be `Send` now.
- A `--timeout` run stuck inside one frame or `start()` is ended by a watchdog (exit 124); Discord stops retrying after it refused the
  handshake; a dropped devtools link ends its reader thread even when the peer keeps the socket open.
- MCP `game_control step` answers when all the frames ran; `spark migrate` and `scene_apply` write through a temporary file;
  `spark build` removes build folders that old runs left behind.
- `spawn(mesh, { position = ... })` takes the table as properties; a table that is no color is an error everywhere (was: black).
- A body scaled to zero no longer turns into NaN; IK on tiny models no longer crashes; `obj:move` passes bodies whose layer does not
  collide with it; a 3D sound stays where its object was destroyed.
- Emitters use their meshes again; `Texture.solid` / `Texture.checker` / `Material.checker` make a texture once; `mesh:free()` drops a
  `Mesh.custom` mesh.
- Object scripts share one time limit per frame stage: many stuck scripts no longer stop the game for minutes.
- `nav.bake` sees bodies spawned, moved or destroyed in the same frame (before: it found nothing in `start()`).
- `texture:free()` and `model:free()` drop what a level loaded from files.
- `spark update` on Linux and macOS fails when the download fails (before: success, nothing installed).
- A release is published after all its files are there and the tests passed; CI also tests with overflow checks.
- A malformed model, or a panic on a thread other than the main one, no longer shows the "Spark stopped" box over a game that goes on.
- A level with hierarchies deeper than 256 can be left; a level that fails to load leaves the old objects with the same handles
  and state.
- A minimized windowed run ends at `--frames` and `--timeout`.
- The MCP server stops a tool run after 5 minutes (a build after 30), clamps `frames` of `spark_screenshot` / `spark_inspect` to
  3600, and stops the game of `attach` when it ends.
- A huge or infinite `fade` no longer panics.
- `scene.load(..., { replace = true })` calls `on_destroy` of the old objects while they still exist.
- `spawn(model, { node = ... })` leaves the table alone: the second spawn with it no longer makes the whole model.
- Mip levels are made from 8-bit levels on all cores: no float copy of the image (about 5 times faster).
- A minimized game answers screenshot requests of the editor or an agent with an error at once.
- `spark check`, `test` and `migrate` do not follow links or junctions (a link to a parent folder repeated the walk).
- Editor: Escape after a drag that failed no longer undoes an earlier edit; the result of `spark check` is not lost when
  the process ends quickly.
- The editor's question about a scene draft cannot be closed without an answer (the draft was overwritten).
- Spark Editor: the frozen game view is rebuilt when a `.scene`, `.prefab`, `.fbx`, `.csv`, `.webp` or `.bmp` file is saved
  (one list of game files, kept by the engine); an open scene shows a changed texture, model or shader (at once without
  edits, after the next save with edits).
- `save` writes its file on a background thread: a slow or busy disk no longer stalls the frame; `save.flush()` and exit wait
  for the write.
- More different glyphs in one frame than the text atlas holds: the atlas grows (up to 4096x4096) instead of being rebuilt
  every frame (flicker); past that a warning is logged once.
- `Shader.load`, `Shader.new`, `Font.load` and texture paths in shader settings no longer count toward the 5 s script limit.
- A game paused by the editor goes on when the editor is gone; the editor restarts hung and starting games.
- **Materials survive saving:** textures, normal / ORM / emissive maps, shaders and the sky cubemap loaded from files are
  written to `.scene` / `.prefab` as project paths (also textures inside a model: `"assets/robot.glb#2"`). The editor's
  inspector picks them, accepts files dropped from the explorer, and `set material.texture` works in commands and MCP.
- glTF: metallic-roughness, occlusion and emissive textures are imported; `emissive_map` and `alpha_cutoff` are new material
  properties. Vertex colors, morph targets and second UV sets are named in a warning instead of being ignored silently.
- Skinned models under uneven scale are lit correctly; `spawn(model, { node = "..." })` with an unknown node leaves no empty
  object behind.
- **Data loss:** Spark Editor's "Save all" (menu, Ctrl+Shift+S, close dialog) writes the scene too; a failed save keeps the
  editor, the project, the tab and the scene open and does not start run / check / build; a scene or script that changed on
  disk is never replaced without asking, and a renamed scene file keeps saving to its new place.
- **Data loss:** a `save.json` that cannot be read (locked, no permission) is left alone instead of being replaced by an empty one.
- Scenes: nesting is limited to 256 levels with an error (a deep `.scene` overflowed the stack); two editors or agents adding
  nodes to copies of a file no longer create the same ids; MCP `scene_apply` and `scene.save` keep the file's name and
  leading comment, and `scene_apply` finds the game folder of a scene in a subfolder.
- Spark Editor: changing one axis of several selected nodes keeps their other axes; a component that comes from a prefab
  cannot be removed (it came back on reload); a new `.prefab` can be saved; "Save as prefab" in the hierarchy; unsaved work
  is offered again after a crash.
- `restart()` and hot reload start from a clean state (`time.scale`, `time.fixed_dt`, mouse lock, title) and keep unchanged
  textures and `.glb` models on the GPU instead of loading them again.
- Physics: sleeping bodies with a rotation are no longer woken every step; the order of bodies does not depend on a hash seed.
- Live link (devtools protocol 5): edits of one level are never applied to another one, answers are not lost when the editor
  is slow, huge scenes do not cut the connection, stray local connections cannot keep the game out; the editor says when the
  running game no longer follows the scene. MCP: `game_screenshot`, and unknown protocol versions are not claimed.
- `--!strict`, `--!native` and `--!optimize` at the top of a script take effect again.
- `--max-fps`, `--size` and `--fixed-dt` reject impossible values; `--timeout` works with a window too.
- Materials with alpha < 0.3 and blending (alpha / additive) are no longer cut out (the 0.3 cutout applies to opaque materials only).
- `spark screenshot|inspect|diff|golden --help` print usage instead of running a game.
- `save`: a failed write no longer loses the "unsaved" mark; the file is written with fsync + atomic rename, a failure while
  playing is logged and retried every 2 s instead of stopping the game; real cycle detection (the old "cycle?" appeared on any
  table nested deeper than 32 levels); a 100k-value limit per `save.set`.
- Game packs: entry sizes are validated against the file before allocating; files over 1 GiB are refused.
- Devtools: lines over 8 MiB cut the connection; the incoming queue is bounded.
- `spark check` accepts UTF-8 files with a BOM (it reported a syntax error on every file).
- Spark Editor: untagged stderr lines (panics) are no longer shown as Info.
- Spark Editor: the Debug and Scene panels showed garbled separators and icons (text that had been double-encoded).
- Object scripts: a vector prop (`offset = [0, 4, 0]`) or a color prop (`tint = "#ff8800"`) written in a `.scene` /
  `.prefab` file was rejected ("must be a vector, got list"); the value is now read by the type of the declared default
  (three numbers = a vector, a color string or number list = a color), so `scene.save` -> `scene.load` round-trips them.
- `scene.load`, `scene.save` and `spawn("x.prefab")`: reading files, loading the level's models and the durable write
  no longer count towards the "script ran too long" limit (like `Model.load`).
- Linux / macOS: `cargo clippy -D warnings` is clean again (a Windows-only constant was compiled everywhere).

- Script error tracebacks no longer show engine-internal frames (`__mlua_*`, `[C]: in ?`).
- **Security / robustness:**
  - FBX loader no longer panics or exhausts memory on malformed files (checked indices and arithmetic, caps on nesting,
    nodes, arrays and inflated bytes, parent cycles repaired); glTF index buffers are validated and a panic inside the
    `gltf` crate becomes a load error. The preview added seeded mutation checks and a cargo-fuzz harness.
  - Devtools link is authenticated (protocol 3): Spark Editor issues a per-run token through `SPARK_DEVTOOLS_TOKEN` and drops
    connections with a wrong or missing token or from non-loopback peers.
  - `ImageData` is validated (size cap 16384, checked arithmetic); invalid images fall back to a placeholder instead of panicking.
  - `spark build` does not follow symlinks / junctions and passes `--` to `tar`; the exe-icon step uses a unique temp file.
  - Installers verify the new binary before replacing the old one; `install.ps1` rolls back on failure, `install.sh` uses
    `mktemp` + atomic `mv` and honours `SPARK_ALLOW_UNVERIFIED`.
  - The renderer no longer mutates the environment (`unsafe remove_var("WGPU_BACKEND")` removed); `#![forbid(unsafe_code)]`
    in every crate without FFI, the rest (`spark`, `spark-cli`, `spark-editor`) deny it outside the Win32 modules.
- Spark Editor survives a panic of the in-editor game (viewport stops, message in console / problems / toast; script
  watchdog 3 s) and its Scene inspector can edit a running game's object (position, rotation, scale, visibility).
- The infinite-loop message points to `task(function() ... end)` instead of the non-existent `task.spawn`.

### Tooling
- `docs/AI_GUIDE.md`: the short start for AI agents (what is easy to get wrong, coming from other engines, recipes run by a test). It is
  copied into games and readable over MCP (`spark_guide` topic `agents`).
- Descriptions in `API_REFERENCE.md`, `api.json` and `spark api` belong to the right entry (they were shifted by one inside tables).
- This preview renamed the original `demo` and `hello` examples to `playground` and `rust-hello`.
  Developer documents moved to `docs/dev`.
- `spark bench path/to/game`: p50 / p95 / max of update, recording and GPU time per frame (`--json`).
- Devtools / MCP `scene_apply`: `spawn` nodes carry the `camera` and `tags` components, and `set` works on `camera.fov` and `tags`.
- The `script` component is in the component registry: commands `add_component`/`remove_component` and `set` on `script.path` and `script.props.<name>` (also in devtools / MCP JSON, undoable); a prop change reaches a running script's `self.<prop>` on the next frame.
- `spark check --json` reports failures of scripts attached to objects (SPK code, script path, node id).
- Devtools protocol 4: `EditorCommand::Command` applies a JSON `Command` (spawn, delete, set, reparent, add/remove component, batch) to the running game through `World::apply` and answers with the inverse command, the changed node ids or a structured error (`code`, `message`, `path`, did-you-mean `suggestions`). Scene snapshots carry `node_id`. `SetObject` still works (now a batch of `SetProperty`); games and editors of protocol 2 and 3 still connect. See ADR 0005, C-13.
- This preview added `rustfmt.toml` and ran `cargo fmt --check` and `clippy -D warnings` in CI.
- Every `spark check --json` error has a stable `code` (`SPK-1000`..`SPK-1006`, `SPK-1100` syntax, `SPK-1101` types) and an
  optional `hint`; the table is under "Error codes" in `docs/SPARK_API.md`.
- **Third-party notices are shipped**: `THIRD_PARTY_LICENSES.md` (generated by `cargo run -p licenses` from `cargo metadata`,
  with a staleness test; a compact list of name / versions / license / repository / copyright holders plus one copy of each
  license text, ~100 KB) goes into release archives; `spark build` writes `THIRD_PARTY_LICENSES.txt` next to the game and into
  its archive; `spark licenses` and `game --licenses` print it.
- This preview added `deny.toml` and a CI `cargo-deny` job for licenses, bans and sources. `ASSETS.md` lists the origin and license of every media file.
- The stray `crates/spark-editor.zip` archive was removed; `*.zip` is ignored.
- Removed foreign assets that came from another project (`figure.glb` test model, `hit.wav` / `spawn.wav` demo sounds). The
  model tests generate a small skinned rig at run time in a temp folder; the demo example no longer plays sounds.
- `--seed N` seeds `math.random` for reproducible runs; headless runs, `spark check` and `spark test` default to seed 0
  (reseeded on restart and hot reload); windowed runs without `--seed` stay random. `spark check` / `spark test` accept `--seed N`.
- Packed games write `error.log` and `spark-crash.log` to `<user data>/SparkGames/<game>/logs/` (they could not be written
  next to the exe or inside the pack before); dev runs still write `error.log` next to `main.luau`. The error screen and the
  crash dialog show the real path. `spark_core::paths` holds the shared per-user folders.
### Added
- **Spark Editor is a scene editor** (stage D): Hierarchy, Scene view with move / rotate / scale gizmos (snapping,
  world / local), an Inspector generated from the component registry, undo / redo for every edit, Ctrl+S to the
  canonical `.scene` / `.prefab` text, prefab drag and drop, and live mirroring of edits into the running game.
  New layout: Hierarchy + Project left, Scene / Game / code middle, Inspector right, Console / Problems below.
- `spark new --template scene`: a level in `scenes/main.scene` with a script attached to an object.
- Root objects keep their order (`Scene::roots`); a deleted and restored root goes back to its place.
- `History::state_id` (unsaved-changes tracking) and one undo step for a drag of several nodes.
- **Object scripts: props are saved, `on_reload` per object.** `scene.save` now writes what a script changed in its
  declared props (`self.speed = 5`): a prop the scene already set takes the current value, a prop moved away from its
  declared default is added, a prop still at the default is not written; other fields of `self` stay run-time state.
  From Rust: `ScriptGame::store_script_props`. `function Door:on_reload(old)` in an object script is called for every
  running object after its file was hot-reloaded (`self` keeps its state, `old` is the module as it was). **Changed:**
  for a script attached to objects the module-level call `Door.on_reload(old)` is no longer made (plain modules keep it).
- **Commands on the scene environment**: `SetProperty` on the reserved node `@environment` (`sun.intensity`, `fog.color`, `ambient`, `sky.top`, ...) with undo, also over the devtools JSON form and MCP `scene_apply` on `.scene` files; other commands reject `@environment` and node ids cannot start with `@`.
- **Tags, camera objects and the scene environment** (ADR 0005, C-17): `obj.tags`, `obj:has_tag(t)`, `obj:add_tag(t)`, `obj:remove_tag(t)` and `find_all_tagged(t)` (additive; tags are saved in `.scene` / `.prefab` as `tags = [...]` and can be overridden on a prefab instance, `"leaf/node.tags" = [...]`). A `[node.camera]` (`fov`, `near`, `far`, `ortho`, `active`) makes an object a camera: the `camera` global follows the first active camera object, and `camera.position = ...` / `camera.fov = ...` change that object so `scene.save` writes them; a scene without a camera object behaves exactly as before. Instantiating a scene no longer warns about `camera` and `tags`. The `[environment]` table (sun, ambient, background, fog, sky) already round-tripped and is covered by a test.
- **Hot reload of one module** (ADR 0006): saving a module you `require` (or an object script) no longer restarts the game. The file runs again, its table is updated in place (everybody holding it sees the new functions), the optional `on_reload(old)` hook gets a copy of the previous table, and the scene, objects and loaded assets stay. Object scripts keep their `self` state. A broken module keeps the old version running with a "Module error" banner. `main.luau` (and a module that returns a function) still restarts. Files are checked every 50 ms (was 300). Measured with 50 models loaded: a reload takes under 1 ms. The devtools undo tokens are dropped when the game restarts (`World::resets`).
- **`spark mcp` scene and live-game tools** (ADR 0006): `scene_read`, `scene_apply` (JSON commands, all-or-nothing, structured errors `{code, message, path, suggestions}`, an `inverse` command that undoes the call; on a `.scene` file or on the attached game), `attach` (launches the game with devtools, or `listen` and returns `{addr, token}`), `game_control` (status, pause, resume, step, reload, overlay, stats) and `detach`.
- **`.scene` format v1** (TOML, ADR 0003, described in `docs/SCENE_FORMAT.md`): the new `spark-scene` crate reads and writes scene and prefab files; the document model, `capture(world)` and `instantiate(doc, world)` are in `spark_core::doc`. The writer is canonical (field order, defaults left out, degrees, hex colors, shortest numbers), so loading and saving a canonical file gives the same bytes. Errors carry the line, unknown component and field names come with a "did you mean", duplicate ids and missing parents are rejected, a mesh made by `Mesh.custom` or a texture handle is reported by node instead of being dropped.
- **Prefabs and scenes in scripts**: `scene.load(path, { replace = bool })` returns the root objects of a `.scene`, `scene.save(path)` writes every object and the environment to a `.scene` (returns a list of warnings; not in packed games), and `spawn("prefabs/door.prefab", { position = ... })` creates an instance of a `.prefab`. Paths stay inside the game folder; errors name the file and the line. A scene node with `prefab = "..."` is an instance: its own components replace the prefab root's, `[node.overrides]` (`"leaf/material.color" = "#8a3b2f"`) changes the prefab's other nodes, and children added in the scene use `parent = "door1"` or `parent = "door1/leaf"`. When saving, overrides are computed by diffing the instance against a fresh one, so a value set back to the prefab's disappears from the file. v1: property overrides and added children only; nested prefabs are rejected, removed or reparented prefab nodes are reported as warnings and not saved. New in the Rust API: `spark_scene::{load_scene, save_scene, spawn_prefab, expand, collapse}`, `spark_core::doc::instantiate_replacing`. The `08-scenes` example is now in the offline kit.
- **Object scripts** (ADR 0005): `obj:attach_script("src/door.luau", { speed = 4 })`, `obj.script`, or `[node.script]` with `[node.script.props]` in a `.scene` / `.prefab` (instantiating a scene now attaches scripts instead of warning). The module returns a table with `props` (defaults) and `start / update / fixed_update / late_update / on_collision / on_destroy`; each object gets a `self` with `self.object`, forwarded Object members (`self.position`, `self:rotate_y(a)`) and its own state. Callbacks run after the global ones, in attach order. An error or infinite loop in one object's script fails only that object (logged once with `SPK-xxxx`, script, callback, object name and node id; devtools `script_error` gets an optional `node_id`); the game and the other objects keep running. Unknown or mistyped props and props named like an Object member are errors with a "did you mean" (`SPK-1008`); misspelled object callbacks are `SPK-1002`. See "Object scripts" in `docs/SPARK_API.md`.
- **`spark migrate [--check] [--json] <path>...`**: rewrites `.scene` / `.prefab` files (or a folder of them) to the current `format_version`; `--check` writes nothing and exits 1 when a file needs migration. A file with a newer version than your Spark is refused with "update Spark".
- **API registry**: `docs/API_REFERENCE.md`, `docs/api.json`, `llms.txt` are generated from `docs/spark.d.luau`; tests fail when the docs and the engine disagree. `spark new` ships them plus `CLAUDE.md`.
- **Agent CLI**: `spark api search|show|list`, `spark doctor`, `spark screenshot`, `spark inspect`, `spark golden`, `spark diff`, `spark mcp` (Model Context Protocol server on stdio); `--json` on `new`, `docs`, `build`, `update`. Exit codes: 0 ok, 1 failed, 2 usage/environment.
- Range checks: `camera.fov` 1..179, `near`/`far`, mesh sizes and radii, body `mass`/`friction`.
- Devtools protocol 2: `SetObject` (edit a running object), `Hello.token`. Luau memory limit (1 GiB).
- This preview included 12 examples with reference images, starting with `01-hello`, and removed `starfall`.
- **FBX import** (`.fbx` in `Model.load` / `spawn`): binary and ASCII 7.x, hierarchy, meshes per material, skins, animation stacks,
  unit / up-axis conversion, texture lookup next to the file with automatic PBR sets (`_Normal`, `_AO`, `_Roughness`, `_Metallic`, `_Opacity`).
- `spawn(model, { node = "name" })` and `model.nodes`: use one part of a model that holds a whole kit.
- **ORM maps** (`mat:with_orm_map`, `obj.orm_map`): ambient occlusion / roughness / metallic from one texture in PBR materials.
- Opaque materials now cut out pixels with alpha < 0.3 (was 0.01): foliage no longer shows dark fringes.
### Luau API / tools
- `spark new --template 3d|2d|empty` (the flag was documented but did nothing). The original starter scenario was named `tests/smoke.luau`.
- `spark check` also validates every `.wgsl`, `.png` / `.jpg` and `.gltf` / `.glb` in the game, and takes `--types`
  (type-check with luau-lsp). The JSON report has a new `notes` array.
- `spark test`: `test.texts()`, `test.sees(s)`, `test.expect_text(s)`, `test.wait_text(s)` read what the game drew.
- Docs inside games and in this repo now share one name: `docs/SPARK_API.md`, `docs/SPARK_SHADERS.md`
  (this repo used `LUAU_API.md` / `SHADERS.md`).

### Fixes
- The sky gradient / cubemap was mirrored vertically (reversed-Z introduced in the renderer was not applied to the
  skybox ray). Games that worked around it by swapping `top` / `bottom` colors should undo that.

### Packaging
- Release archives contain `spark-editor` next to `spark`; every archive has a `.sha256` that the installers verify.

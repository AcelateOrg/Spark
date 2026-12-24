# Spark game API guide

Spark 1.0.2. This is the router, not the guide: open the page for the system you need. Every page is under
`docs/api/`. `spark api search <word>` finds a name; `spark api show <name>` prints its signature, field
defaults and units. `spark check . --json` after an edit, `spark test . --json` for a scenario. Start with the
[short game guide](AI_GUIDE.md); the [API index](API_REFERENCE.md) lists every global, table, class and type.

**Pages**

- [Getting started](api/getting-started.md) - Create, run, check and build a game; conventions; script callbacks; a complete example.
- [Game structure, time and events](api/game-structure.md) - The game folder and modules; timers, tasks and waits; events; vectors and math.
- [Objects](api/objects.md) - Spawning, grouping, transforms, tags and finding objects (the camera is on the camera page).
- [IK and foot placement](api/ik.md) - Limb, look-at and full-body IK on a model's bones, and feet planted on uneven ground.
- [Motion matching](api/motion-matching.md) - A pose database built from the clips, searched for the desired trajectory and blended to the best pose.
- [Camera and camera rigs](api/camera-rigs.md) - The camera, camera objects, and follow / orbit rigs with damping, collision, transitions and shake.
- [Decals](api/decals.md) - Images projected onto surfaces: bullet holes, footprints, scorch marks, road markings.
- [Reflection probes](api/reflection-probes.md) - Box-shaped scene captures that make a mirror in a room reflect the room, not the sky.
- [Object scripts and type checking](api/object-scripts.md) - Per-object scripts with props and callbacks; static type checking with luau-lsp.
- [Meshes, materials, camera and lights](api/rendering.md) - Meshes, textures, materials, colors, the camera, lights and graphics settings.
- [Render settings, post effects and shaders](api/render-settings.md) - Shadows, SSAO, bloom, tone mapping, post effects and custom WGSL shaders.
- [Models, animation, particles and tweens](api/animation.md) - glTF models and clips, particles, cut-scene timelines and tweens.
- [FBX models](api/fbx.md) - Loading Autodesk FBX 7.x: nodes, meshes, skins, animation stacks and PBR sets found by name.
- [Animation machines in a scene](api/animation-machine.md) - A node's animator component: states, transitions, blend spaces and event payloads, authored in the scene file.
- [3D physics](api/physics-3d.md) - Rigid bodies, colliders, joints, raycasts, queries and layers.
- [Navigation and agents](api/navigation.md) - Bake grids and meshes, find paths, steer walkers, mark areas and cross runtime links.
- [Destruction](api/destruction.md) - Pre-fractured objects that break into physical debris when a hit is strong enough.
- [Character controller](api/character.md) - Move a kinematic capsule like Unreal CharacterMovement: steps, slopes, platforms, pushing, jumping, crouching.
- [Game AI](api/ai.md) - Behavior trees, perception with line of sight and memory, and movement helpers on top of nav.
- [Ropes and articulated joints](api/ropes-articulations.md) - `physics.rope` winches and cables, and the `multibody` / `softness` joint options.
- [Water and buoyancy](api/water.md) - Water volumes with buoyancy, drag, flow, waves, `in_water` and enter/exit events.
- [Terrain](api/terrain.md) - Scene heightmaps and `terrain.create`: chunked LOD, height sampling, sculpting and collision.
- [Vehicles](api/vehicles.md) - Raycast-wheel cars: wheels and springs, engine and gearbox, tyres, grip and per-wheel telemetry.
- [Cloth](api/cloth.md) - Deterministic Verlet flags, capes and curtains: pins, wind, gusts, sphere colliders and particle readback.
- [Hair and fur](api/hair.md) - Strands that grow on a mesh or come from a file: simulated guides, wind, curls, fur, colors and highlights.
- [Soft bodies](api/soft-bodies.md) - Jelly, rubber, clay and balloons: meshes that bend, squash and spring back, with pins, pushes and pressure.
- [Trails, lines and splines](api/trails.md) - Camera-facing and ground ribbons, standalone polylines, smooth splines, path following and extruded meshes.
- [2D physics](api/physics-2d.md) - The XY solver: Y-down gravity, bodies, joints and queries.
- [2D drawing and pictures](api/drawing.md) - 2D drawing, Tiled tile and object layers, the virtual screen, screenshots and inspection.
- [UI widgets](api/ui.md) - Immediate-mode widgets, text editing, tabs, modals, lists, tables and jobs.
- [UI layout](api/ui-layout.md) - Flex rows and columns: grow, shrink, basis, gap, padding, alignment and wrapping.
- [Input, time and sound](api/input-audio.md) - Keyboard, mouse, gamepad and IME input; time; sound and buses.
- [Video playback](api/video.md) - Engine-native `.spv` clips with an optional soundtrack: load, draw on a material, seek, loop and end.
- [Networking and Discord](api/networking.md) - Multiplayer join, peer identities, reconnects, messages, the dedicated server and Discord presence.
- [Assets, scenes and localization](api/assets.md) - Asset ids, texture import profiles, scenes and prefabs, localization and loading.
- [Streamed worlds](api/world-streaming.md) - A folder of `.scene` cells loaded around the camera: split a level, budget loading, cell events, stats and a moving origin for huge maps.
- [Saving, window and platform](api/save-misc.md) - Save slots, concurrent writes, `--save-file`, platforms, the window, the debug overlay and remaining globals.
- [Diagnosis and scenario tests](api/tooling.md) - Diagnosis codes, the scene map and headless scenario tests.
- [Editor extensions](api/editor-extensions.md) - Scripts that extend the editor: commands, panels, inspector sections, marks and handles in the scene view.
- [Editing a project together](api/collaborate.md) - Several editors in one project at the same time: a host, an invite, shared scenes and files.
- [Lint (spark lint)](api/lint.md) - Static warnings for code that compiles but does nothing: key/action mix-ups, use after destroy, noisy light without TAA and more.
- [Benchmarks and render counters](api/bench-report.md) - Frame times, resources and what the 3D pass and the 2D canvas drew.

## Running

The commands that create, run, check, test, build, serve and update a game.

[Read Getting started](api/getting-started.md#running).

## Conventions

Y-up metres and radians in Luau, -Z forward, and the few places that use degrees or pixels.

[Read Getting started](api/getting-started.md#conventions).

## Script structure

The lifecycle callbacks (`start`, `update`, `fixed_update`, `render`, ...) and the frame order.

[Read Getting started](api/getting-started.md#script-structure).

## Game structure (modules)

The game folder, `game.toml`, `main.luau`, modules under `src/`, assets and hot reload.

[Read Game structure, time and events](api/game-structure.md#game-structure-modules).

## Scheduler (timers and tasks)

Timers, frames, tasks and waits in game time; results do not depend on frame rate.

[Read Game structure, time and events](api/game-structure.md#scheduler-timers-and-tasks).

## Events

Named events with `on`, `emit`, priorities, owners and one-shot listeners.

[Read Game structure, time and events](api/game-structure.md#events).

## Math

Vectors, scalar helpers, easing and random numbers.

[Read Game structure, time and events](api/game-structure.md#math).

## Meshes, textures, materials, colors

Primitive meshes, shared instances, textures, materials and colors.

[Read Meshes, materials, camera and lights](api/rendering.md#meshes-textures-materials-colors).

## Objects

`spawn`, `group`, transforms, hierarchy, visibility and finding objects by name.

[Read Objects](api/objects.md#objects).

## Tags

Free labels on objects, saved in scenes and prefabs and queryable with `find_all_tagged`.

[Read Objects](api/objects.md#tags).

## The camera and camera objects

The `camera` global and scene objects with a camera component stay in step.

[Read Camera and camera rigs](api/camera-rigs.md#the-camera-and-camera-objects).

## Camera rigs

`camera.rig` follows or orbits an object, frame-rate independent and seeded.

[Read Camera and camera rigs](api/camera-rigs.md#camera-rigs).

## Decals

`decals.add` presses an image onto the opaque surfaces inside a box. Move a live projection with `mark.position = hit.point` instead of allocating a new decal every frame.

[Read Decals](api/decals.md#decals).

## Reflection probes

`reflection_probe` captures the scene inside a box and blends it into reflections.

[Read Reflection probes](api/reflection-probes.md#reflection-probes).

## Object scripts

One module per object with props and callbacks; every instance gets its own state.

[Read Object scripts and type checking](api/object-scripts.md#object-scripts).

## Scenes and prefabs

`.scene` and `.prefab` files: loading, saving, instantiating and spawning a node.

[Read Assets, scenes and localization](api/assets.md#scenes-and-prefabs).

## Streamed worlds

`world.stream({ folder = "world", radius = 2 })` loads cells around the camera and unloads them beyond a margin.

[Read Streamed worlds](api/world-streaming.md#streamed-worlds).

## 3D models and animation (glTF)

Loading glTF models, clips, cross-fades, bones, IK and animation state.

[Read Models, animation, particles and tweens](api/animation.md#3d-models-and-animation-gltf).

## IK and foot placement

`obj:ik` aims a bone; `obj:full_body_ik` solves multiple goals; `obj:foot_ik` plants feet.

[Read IK and foot placement](api/ik.md#ik-and-foot-placement).

## Motion matching

`obj:motion_matching` builds the pose database; `obj:motion_target(velocity, facing)` steers the search every frame.

[Read Motion matching](api/motion-matching.md#motion-matching).

## FBX models

FBX 7.x binary and ASCII: hierarchy, meshes, skins, animation stacks, PBR sets discovered by file name, and what is ignored.

[Read FBX models](api/fbx.md#fbx-models).

## Animation machines in a scene (animator)

A node's `animator` component: states, transitions, blend spaces, events with payloads, and the error a bad machine reports.

[Read Animation machines in a scene](api/animation-machine.md#animation-machines-in-a-scene-animator).

## Particles

`obj:particles(spec)`: rates, life, shapes, gravity, textures, bursts and limits.

[Read Models, animation, particles and tweens](api/animation.md#particles).

## Sequences

`obj:sequence()`: saved tracks of properties, clips, sounds, events and cameras on one clock.

[Read Models, animation, particles and tweens](api/animation.md#sequences).

## Cut-scene timeline

`timeline(cues)`: camera shots, animation, audio, events and property changes in game time.

[Read Models, animation, particles and tweens](api/animation.md#cut-scene-timeline).

## Tweens

`tween(target, to, seconds, ease)`: interpolate object, camera and light properties.

[Read Models, animation, particles and tweens](api/animation.md#tweens).

## Camera, lights

Camera fields and methods, sun and ambient light, point/spot lights and shadows.

[Read Meshes, materials, camera and lights](api/rendering.md#camera-lights).

## Several cameras

`cameras.add` draws the scene again: monitors, mirrors, minimaps and split screen.

[Read Camera and camera rigs](api/camera-rigs.md#several-cameras).

## Labels, sprites and outlines

Text in the world, pictures that face the camera and lines around objects.

[Read Meshes, materials, camera and lights](api/rendering.md#labels-sprites-and-outlines).

## Render settings and shaders

Shadows, SSAO, bloom, tone mapping, post effects and custom WGSL.

[Read Render settings, post effects and shaders](api/render-settings.md#render-settings-and-shaders).

## Physics

rapier 3D: bodies, colliders, joints, raycasts and `physics.sweep` queries on fixed ticks.

[Read 3D physics](api/physics-3d.md#physics).

## Destruction

`obj:destructible` fractures an object into chunks; `obj:shatter` and hard contacts break it into debris.

[Read Destruction](api/destruction.md#destruction).

## Character controller

`physics.character` adds gravity, coyote time, jump buffering, air control, platform carry and crouching to `obj:move`.

[Read Character controller](api/character.md#character-controller).

## Water

`physics.water` makes a volume; a body's mass decides whether it floats, sinks or rights itself.

[Read Water and buoyancy](api/water.md#water).

## Terrain

Load `[node.terrain]` with the scene, or use `terrain.create` for script-owned, layered ground.

[Read Terrain](api/terrain.md#terrain).

## Levels from pieces

A `blocks` component builds a level from the pieces of a palette on a 3D grid.

[Read Terrain](api/terrain.md#levels-from-pieces).

## Levels from solids

A `solid` component is a form of flat faces that is pulled, cut and painted.

[Read Terrain](api/terrain.md#levels-from-solids).

## Instances and foliage

Thousands of copies in a few draw calls: placed by hand, or grass and forests grown by a rule.

[Read Terrain](api/terrain.md#instances-and-foliage).

## Crowds

Thousands of animated people that walk past each other, bent by the graphics card.

[Read Terrain](api/terrain.md#crowds).

## Vehicles

`vehicle.attach` puts a raycast-wheel car on a dynamic body and reads its wheel state.

[Read Vehicles](api/vehicles.md#vehicles).

## Cloth

`cloth.attach` replaces an object's mesh with a simulated grid and returns its handle.

[Read Cloth](api/cloth.md#cloth).

## Clothes on a character

`cloth.wear` gives weight to a cape, a skirt or a coat of a skinned model.

[Read Cloth](api/cloth.md#clothes-on-a-character).

## Hair and fur

`hair.grow` covers a mesh with strands, `hair.fur` with a short coat.

[Read Hair and fur](api/hair.md#hair-and-fur).

## Soft bodies

`soft.attach` makes the mesh of an object bend and spring back, and returns its handle.

[Read Soft bodies](api/soft-bodies.md#soft-bodies).

## Ropes and articulations

A physical rope of capsule segments (`physics.rope`), and joints solved as one articulation.

[Read Ropes and articulated joints](api/ropes-articulations.md#ropes-and-articulations).

## Trails, lines and splines

Trails and lines drawn as ribbons, splines sampled by parameter or distance, `path.follow` and `Mesh.extrude`.

[Read Trails, lines and splines](api/trails.md#trails-lines-and-splines).

## 2D physics (physics2d)

The independent XY solver: Y-down gravity, bodies, joints, queries and layers.

[Read 2D physics](api/physics-2d.md#2d-physics-physics2d).

## Navigation (nav)

Bake a navigation grid or mesh, find paths, move agents, mark areas and cross runtime links.

[Read Navigation and agents](api/navigation.md#navigation-nav).

## AI (behavior trees, perception, steering)

Behavior trees with a per-agent blackboard, sight/hearing perception with memory, and nav steering helpers.

[Read Game AI](api/ai.md#ai-behavior-trees-perception-steering).

## Sound

Playing, looping, fading and spatialising wav/ogg/mp3/flac through buses.

[Read Input, time and sound](api/input-audio.md#sound).

## Video

`Video.load` decodes a `.spv` clip in pure Rust; the current frame is a Texture and playback follows the simulation clock.

[Read Video playback](api/video.md#video).

## 2D drawing (draw, screen, Font)

Sprites, text, tiles and the virtual screen. Find Tiled markers with `map:objects` and `map:object`.

[Read 2D drawing and pictures](api/drawing.md#2d-drawing-draw-screen-font).

## UI widgets (ui)

Immediate-mode widgets with stable ids, layout, text input, views and themes.

[Read UI widgets](api/ui.md#ui-widgets-ui).

## UI layout (ui.flex)

The ui.flex solver: item growth, limits, gaps, padding, alignment and wrapping.

[Read UI layout](api/ui-layout.md#ui-layout-uiflex).

## Retained view layout

The same flex keys on retained-view row and column children and container styles.

[Read UI layout](api/ui-layout.md#retained-view-layout).

## Input and time

Keys, `input.text()` and `input.repeated(key)`, mouse, gamepad, `time` and frame timing.

[Read Input, time and sound](api/input-audio.md#input-and-time).

## Type checking

`spark check --types` and luau-lsp against the shipped `spark.d.luau`.

[Read Object scripts and type checking](api/object-scripts.md#type-checking).

## Pictures and inspection

`spark screenshot` and `spark inspect`: render a frame and read the game state.

[Read 2D drawing and pictures](api/drawing.md#pictures-and-inspection).

## Benchmarks and render counters (spark bench, spark report)

`spark bench` frame times and `spark report`'s render counters, including the separate 2D canvas counts.

[Read Benchmarks and render counters](api/bench-report.md#benchmarks-and-render-counters-spark-bench-spark-report).

## Snapshots: save a frame, restore it (spark state-diff --restore)

Save the simulation state of one frame, restore it and print the canonical state hash - the time-travel check.

[Read Diagnosis and scenario tests](api/tooling.md#snapshots-save-a-frame-restore-it-spark-state-diff---restore).

## The scene as a map (spark map)

Objects grouped by role or a compact --summary, plus loaded scene files.

[Read Diagnosis and scenario tests](api/tooling.md#the-scene-as-a-map-spark-map).

## Diagnosis (spark diagnose)

Stable `SPK-` codes that explain why an object is invisible, still or lost.

[Read Diagnosis and scenario tests](api/tooling.md#diagnosis-spark-diagnose).

## Scenario tests (spark test)

Drive keyboard, mouse or gamepad; check state, drawn text and sound requests in headless scenarios.

[Read Diagnosis and scenario tests](api/tooling.md#scenario-tests-spark-test).

## Editor extensions

`*.editor.luau` files with the global `editor`: change the open scene in one undo step, add windows and tools.

[Read Editor extensions](api/editor-extensions.md#editor-extensions).

## Editing a project together

Host or join a session, what is shared, own undo, locks, merging, lost connections and leaving.

[Read Editing a project together](api/collaborate.md#editing-a-project-together).

## Merging scenes (spark merge)

Git merges scenes and prefabs object by object; what is left as a conflict and how to choose.

[Read Diagnosis and scenario tests](api/tooling.md#merging-scenes-spark-merge).

## Lint (spark lint)

The warning-only static scan and its stable `SPK-11xx` codes, run by `spark lint` and printed by `spark check`.

[Read Lint (spark lint)](api/lint.md#lint-spark-lint).

## Application widgets, text editing and jobs

Tabs, dropdowns, modals, lists, tables, trees, text fields and background jobs.

[Read UI widgets](api/ui.md#application-widgets-text-editing-and-jobs).

## Assets and their ids

`spark.assets.toml`, stable ids, renaming, missing-asset errors and `asset()`.

[Read Assets, scenes and localization](api/assets.md#assets-and-their-ids).

## Data files

Weapons, items and levels as tables with typed columns: `data.load`.

[Read Saving, window and platform](api/save-misc.md#data-files).

## Saving

Persistent key/value storage: isolated slots, migration, backups and flushing.

[Read Saving, window and platform](api/save-misc.md#saving).

## Localization

`locale.load` from CSV or JSON, language lookup, plural forms, voice-over and subtitles.

[Read Assets, scenes and localization](api/assets.md#localization).

## Networking (net)

Host/join, named messages, ownership, interpolation and the dedicated server.

[Read Networking and Discord](api/networking.md#networking-net).

## Discord Rich Presence

What the player is doing on Discord, over local IPC with no SDK.

[Read Networking and Discord](api/networking.md#discord-rich-presence).

## Platforms and versions

The same API on Windows, Linux and macOS, and what `spark build` produces.

[Read Saving, window and platform](api/save-misc.md#platforms-and-versions).

## Web

A game in the browser: how to build it, put it on a site, and what differs.

[Read Saving, window and platform](api/save-misc.md#web).

## Window

Fullscreen, title, size, resize and minimum size.

[Read Saving, window and platform](api/save-misc.md#window).

## Achievements and leaderboards

Goals the player reached and tables of the best results, on this computer or on a server.

[Read Saving, window and platform](api/save-misc.md#achievements-and-leaderboards).

## Mods

What players add to a finished game: folders and `.sparkmod` files.

[Read Saving, window and platform](api/save-misc.md#mods).

## Native code

Modules of a game in C, C++ or Rust.

[Read Saving, window and platform](api/save-misc.md#native-code).

## FMOD and Wwise

Banks and events of FMOD Studio or Wwise, with your own libraries.

[Read Saving, window and platform](api/save-misc.md#fmod-and-wwise).

## Console

Commands and settings to type into the running game.

[Read Saving, window and platform](api/save-misc.md#console).

## Debug overlay

F1 metrics, the `debug` table and the standard Luau debug library.

[Read Saving, window and platform](api/save-misc.md#debug-overlay).

## Misc

`print`, `dump_scene`, `quit` and the remaining globals.

[Read Saving, window and platform](api/save-misc.md#misc).

## Example

A complete small game that uses meshes, physics, input, sound and UI.

[Read Getting started](api/getting-started.md#example).


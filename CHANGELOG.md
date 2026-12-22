# Changelog

What was added, changed and fixed in each version of Spark, newest first.

To move a game to a newer version, back it up, run `spark docs .` and `spark check . --types` in its folder, fix what
they report, then raise `spark = "..."` in `game.toml`. Moving from an early preview? See the
[migration notes](docs/migration/LUAU_PREVIEW_MIGRATION.md).

## 1.0.1 - 2026-12-22

### Added

**Rendering**

- Screen-space reflections, screen-space global illumination, reflection probes and diffuse light probes, with
  `spark bake-gi` to precompute rooms and stream them.
- Automatic exposure, temporal upscaling (`graphics.render_scale`), contact shadows, height fog and light shafts from
  point and spot lights.
- Material options: clear coat, fabric sheen, glass and water transmission, subsurface scattering. The matching glTF
  extensions and vertex colors import too.
- Decals, trails, lines and splines.
- GPU culling, automatic detail for large meshes (`graphics.meshlet_lod`) and GPU-simulated particles.
- A sky that follows the sun, with clouds, stars and a moon.
- Debug views: albedo, normals, roughness, metallic, lighting, reflections, wireframe, overdraw and light complexity.

**Gameplay**

- `terrain.create`: heightmap terrain with levels of detail, material layers, collision and sculpting at run time.
- `world.stream`: large worlds that load around the player, and `spark world split` to cut a scene into cells.
- Ropes, water with buoyancy, cloth, destruction, ragdolls that recover, and a full character controller.
- Vehicles: drivetrain with gearbox, differential, tyre model, ABS and traction control; `[node.vehicle]` in scenes.
- Game AI: behavior trees, sight and hearing, steering. Navigation: avoidance, moving obstacles, links and area costs.
- Animation: motion matching, foot and full-body IK, motion warping, masked layers, humanoid retargeting, `Cutscene`.
- `camera.rig` for follow and orbit cameras with collision, blending and shake.
- Input: one action map for keyboard, mouse and gamepad with analog axes; bindings can be saved and loaded.
- Sound: reverb zones, occlusion and Doppler, pause and resume of a single voice.
- Saves: `save.migrate` upgrades old files, and two running games cannot overwrite each other's progress.
- Networking: a player's own object is predicted locally and corrected by the host.
- 2D: lights with shadows, particles, skeletons and Tiled object layers.
- `Video.load` plays `.spv` clips.

**Spark Editor**

- A redesigned editor: new project library and creation wizard, inspector, hierarchy, project browser, diagnostics
  panels and scene toolbar. Panel layouts can be saved.
- Command palette, project-wide search, Claude assistant, tile map painting, terrain sculpting, material and animation
  previews, asset thumbnails and a profiler.
- Cameras: preview the selected camera in the scene view, look and steer through it, align cameras and views
  (Ctrl+Shift+F), and keep up to nine view bookmarks per scene.
- Isolate, hide and lock objects without changing the scene file, set them down on the surface below (End), group them
  (Ctrl+G) and copy them between scenes.
- A History panel that jumps to any undo step, favorite inspector properties, expressions such as `2*5` and `+=1` in
  number fields, and copying whole components.
- Drag files, folders and objects between panels. Moving files updates the references Spark tracks and first lists the
  ones it cannot update.
- Every shortcut can be changed in the settings.
- Imports, builds, moves and deletions show what they will change before they start.

**Tools**

- New commands: `spark map`, `spark lint`, `spark replay`, `spark world split`, `spark bake-gi`, `spark search`,
  `spark add NAME@version`, `spark update NAME` and `spark api compat`.
- Texture import to BC5 and BC7, and import rules per asset in `spark.import.toml`.
- Experimental web export with `spark build --web` (WebGPU browsers only).

### Changed

- `spark new` and the editor offer four starters: `3d` (an editable scene, formerly `scene`), `2d`, `app` and `empty`.
  The genre templates (`platformer`, `topdown`, `puzzle`, `fps`, `multiplayer`, `racing`, `thirdperson`) were removed.
  Existing projects keep their files. The [examples](examples/README.md) are the same four projects.
- Spark Editor default shortcuts: Ctrl+P opens a file (Play is F5), Ctrl+Shift+P opens the command palette (Pause is F6)
  and Ctrl+Shift+S saves under a new name (Save all is Ctrl+Alt+S).
- `obj.mass`, `obj.layer` and `obj.gravity_scale` can be nil in strict Luau. Check for nil before using them.
- `vehicle.attach` on an object that already has a vehicle is an error. Use `vehicle.of` or `detach` it first.
- The handbrake brakes all four wheels and ignores the throttle.
- The save key `"$version"` is reserved.
- `graphics.gi_probes` and light settings out of range are errors instead of being ignored.
- Custom surface shaders that read the instance record see a new `coat` field at its end.
- Rust: read `World::nav()`, `physics2d()` and `particles()` instead of the fields, and end `Material` literals with
  `..Material::default()`.
- The built-in character pack was removed. Files already in a project stay.

### Fixed

- Vehicles no longer shake while parked, braking or rolling to a stop, and brakes hold a car on a slope.
- `graphics.ssgi` no longer draws bands across the screen or leaves a dark strip at its edge.
- A delayed `tween` no longer starts after it was cancelled or its object was destroyed. With `unscaled = true` the
  delay ignores `time.scale`.
- Long `wait_until` calls no longer pile up timers and slow down the frame that resumes them.
- `save` keeps binary strings unchanged instead of damaging them.
- A new object no longer inherits the AI state of a destroyed one.
- Playlists advance without an audio device, for example in tests and on servers.
- Volume and pitch fades work on 3D sounds.
- Networking: one oversized packet no longer stalls every connection, a flood of packets cannot hold up the frame, a
  restarted client can rejoin a full server, and one burst of loss slows sending down only once.
- Path search visits fewer nodes on grids and navigation meshes.
- `broken` reports the right point for objects with a parent, and very small objects can be shattered.
- Terrain edited on a chunk border no longer shows a lighting seam.
- `spark` commands with a time limit no longer hang when a stopped program leaves child processes behind.
- "Did you mean" hints in object scripts are the same on every run.
- Direct3D 12 no longer crashes the shader compiler, and TAA leaves fewer trails behind moving objects.
- Lowering or raising terrain no longer drops the bodies resting on it out of the world.
- Water no longer adds energy to floating bodies.
- A prefab made from a textured object keeps its textures.
- Packed games no longer pick up files that lie next to them.
- Removing a body, joint or parent inside a callback no longer triggers callbacks for deleted objects.

## 1.0.0 - 2026-12-07

First public preview.

- **Games in Luau**: a sandboxed scripting API with types, hot reload, object scripts and errors that suggest the fix.
- **3D rendering**: PBR materials, up to 256 visible lights, cascaded shadows, temporal antialiasing, GPU skinning,
  custom WGSL shaders and post-processing.
- **2D**: sprites, Tiled maps, sprite animation, 2D physics and cameras.
- **Physics**: rigid bodies, compound colliders, joints, layers and queries.
- **Animation**: state machines, blend spaces, layers, morph targets, root motion and IK.
- **Sound**: buses with effects, 3D and binaural sound, streaming and playlists.
- **UI**: widgets, layouts, focus for keyboard and gamepad, bidirectional text, localization and accessibility.
- **Multiplayer**: messages, replication and dedicated servers over UDP, with multiplayer tests on one machine.
- **Scenes and prefabs**: readable `.scene` and `.prefab` files, nested prefabs with overrides and stable asset ids.
- **Import**: glTF, FBX, common image and sound formats, with a cache.
- **Spark Editor**: scene view, inspector, code editor, console and play mode with live edits.
- **Command line**: `spark new`, `run`, `check`, `test`, `build`, `bench`, `inspect`, `screenshot`, packages, and an MCP
  server for AI agents.

# Changelog

What was added, changed and fixed in each version of Spark, newest first.

To move a game to a newer version, back it up, run `spark docs .` and `spark check . --types` in its folder, fix what
they report, then raise `spark = "..."` in `game.toml`. Moving from an early preview? See the
[migration notes](docs/migration/LUAU_PREVIEW_MIGRATION.md).

## 1.0.2 - unreleased

### Added

**Platforms**

- Games in the browser: `spark build --web` makes a folder for a site, `spark web` (Build for the browser in the editor)
  also opens it. The engine comes with Spark, so nothing is compiled. Rendering, physics, scripts, sound, saves, gamepads,
  `http`, `dialogs`, the clipboard and the microphone work as on the desktop.
- Players in a browser can join a network game: `net.host({ web = true })`, then `net.join` in the browser.
- `spark build --for windows|linux|macos` makes a build for another system.
- macOS on Apple Silicon: Spark Editor as an app in a disk image, the command line tools as an archive.
- Crashes below Rust (a driver, a native library) leave a report on Linux and macOS too.

**Rendering**

- Ray tracing on graphics cards with ray queries: `graphics.rt_reflections` shows what is off screen, `rt_shadows` get
  softer with distance, `rt_ao` darkens corners and `rt_gi` lets light bounce off walls. `rt_distance`, `rt_sun_size`,
  `rt_light_size` and `rt_half_resolution` set reach, softness and cost. Without such a card the screen-space effects
  stay, and `graphics.ray_tracing` and `spark doctor` say which it is.
- Virtual geometry: meshes of millions of triangles, thousands of times over. The graphics card picks the detail of every
  part of every copy by its size on the screen, without cracks, in shadows too, and streams what is in view. Switched on
  with `spark import --virtual`, `virtual = true` in `spark.import.toml` or a checkbox in the editor, and
  `mesh:virtualize()` for meshes made in code. `graphics.virtual_error` and `graphics.virtual_memory` set detail and memory.
- Baked light: `spark bake-light` computes bounced light for everything that stands still, `graphics.lightmap` shows it
  and `light.baked` marks the lamps that go into it.
- `graphics.clouds`: clouds with volume that move with the wind and throw shadows on the ground and into the haze.
- Upscaling: temporal upscaling was rewritten, `graphics.upscale = "fsr"` is a cheaper spatial one, and
  `graphics.sharpness` and `graphics.dynamic_resolution` go with both.
- `graphics.transparent_layers` draws see-through surfaces in the right order for every pixel.
- Mirrors: walls, polished floors and water that show the scene exactly, in every camera (`Material:with_mirror`).
- Iridescent materials for bubbles, petrol and tempered steel, also from glTF.
- Material graphs: `*.graph.toml` files become surface shaders, and shader parameters can have defaults.
- Compute shaders with `GpuBuffer` and `Texture.compute`.
- HDR output on displays that have it: `graphics.hdr` and `screen.headroom`.
- Color grading with LUTs, lens flares, object outlines, local fog (`fog_zones`), zones with their own look
  (`post_zones`), IES profiles for lamps, more lamps with shadows and extra cameras (`cameras`).
- `graphics.quality` sets a whole level of quality at once, `graphics.texture_budget` streams textures within a budget.
- 2D particles can run on the graphics card (`particles2d.emit({ gpu = true })`). 3D particles have curves, gradients,
  forces, collisions, child effects, lights, ribbons and models.

**Worlds**

- Terrain in tiles with painting, plants and grass (`foliage`), distant objects as pictures, and thousands of copies of
  a mesh (`instances`).
- The origin of the world can follow the player (`world.auto_shift`), so far places stay precise.
- Levels from solids: the `solid` component and `Solid` make walls, rooms, stairs and arches, saved in the
  scene.
- Levels from 3D pieces on a grid: the `blocks` component and `Blocks`.
- Isometric, staggered and hexagonal tile maps, animated tiles, cell queries and paths.
- Navigation is built in tiles and can have several named surfaces.

**Physics**

- Soft bodies (`soft_body`, `soft.attach`), conveyor belts, one-way platforms, force zones, surfaces with their own
  friction, joints that break and six-axis joints.
- Characters climb ladders and swim. Vehicles can be tanks, motorcycles, boats and aircraft.
- Destruction follows the shape, textures and materials of the mesh.

**Characters and animation**

- Clothes made for the same skeleton can be worn over a character (`cloth.wear`), and crowds of thousands of animated
  people are drawn at once (`crowd.create`).
- Hair and fur on any mesh, also an animated one: `hair.grow`, `hair.fur` and `hair.strands`, `[node.hair]` in scenes and
  "Hair and fur" in the inspector. Strands feel wind and gravity, stay out of the body, let light through, cast shadows
  and thin out with distance. Lines of a glTF file and hair curves of a Blender file can be the strands.
- Nested states, blend trees, inertial transitions, spring bones, bone constraints, and IK for long chains and along
  splines.
- The `sequence` component moves properties, plays clips and sounds, sends events and switches cameras.
- State trees for game AI, and lip sync with `obj:lips` and `obj:mouth`.

**Sound**

- Named sounds with variants and limits (`sounds.toml`, `sound.define`), the `sound` component, voice limits with
  priorities, and falloff curves.
- `sound.music` changes music in layers on the beat, the bar or the end. Buses can duck and have new effects.
- Made sounds (`sound.render`, `sound.synth`), the microphone, voice chat, and sound that bends around walls.
- FMOD Studio and Wwise (preview, not tried with the real SDKs yet): `middleware` plays the banks and events of your own
  copy, set up in `[middleware]` of `game.toml`. Spark ships nothing of either SDK. `spark native new --wwise` makes the
  bridge to build against yours.

**Interface and input**

- `*.ui.toml` interfaces with live reload, interfaces on objects of the world, drag and drop, tooltips and transitions.
- Rounded corners, gradients, shadows, background blur, nine-slice frames, outlines of text and color emoji.
- Subtitles from `.srt` and `.vtt`, sound captions and voice-over per language.
- Action sets, chords, holds, taps and combos, rumble and the motion sensors of gamepads (`input.motion`).
- More windows (`window:open`), a list of monitors, borderless windows, cursors, `window.vsync` and `window.max_fps`.

**Scripts and tools**

- Data tables, `Curve`, `Gradient`, `Noise`, `Quat`, HTTP, WebSocket and a console for the player.
- A script debugger in the editor: breakpoints, steps, call stack, values and watches. `spark debug` serves other code
  editors.
- Native modules in C, C++ and Rust: `native.load` and `spark native`.
- Mods as folders and `.sparkmod` files (`mods`, `spark pack`), with a switch in the project options.
- Achievements and leaderboards, with a server for them (`spark scores`).
- Recording video with sound: `recording.start` and `--record`.
- `spark build --sign` and `--notarize`.
- `WGPU_ADAPTER_NAME` chooses the graphics card by a part of its name.
- `spark merge` joins two versions of a scene object by object, and `spark diff` shows how two scenes differ.
- Textures and cubemaps saved while the game runs are updated in it.
- Models from `.blend` files through an installed Blender, a second UV set and texture transforms in glTF.
- `spark publish-index-entry --into` writes an entry into a package index. Packages can have a description, author,
  license, tags and a picture, and can consist of assets only.

**Networking**

- Up to 1000 players, and a match that goes on when its host leaves.
- `net.rewind` checks a shot against the places where the player saw the others.
- Friends join a host behind a home router without setting anything up. `net.host` can ask the router to open the port
  (`open_port`) and use a meeting server (`server`) that connects the players directly or carries their encrypted traffic.
  `net.invite` is a line to send, `net.reach.code` a code of six characters to read out. `spark relay` is that server.

**Spark Editor**

- Editing a project together: one person starts a session in **View > Collaborate**, the others join with its invite.
  Everyone sees the edits, selections and cameras of the others at once, undo takes back only your own steps, files are sent
  and merged, objects can be locked, and there is a chat. Edits made without a connection are kept and sent later. The
  invite works over the internet too, through the router or a meeting server.
- A new welcome screen: a list of projects and one page for a new one, with an optional Git repository.
- A Git panel (Ctrl+Alt+G): changed files, differences, commits, branches, pull and push, and conflicts in scenes solved
  field by field.
- A Packages panel that finds, installs, updates and removes packages.
- A shaping tool for solids (B), a tool for block levels, and a visual editor for interfaces.
- A Timeline for sequences, a graph of animation states, and a graph for materials with a live preview.
- Curves, gradients, lists and files are edited in the inspector, and every component field has a caption in both
  languages.
- Extensions written in Luau (`*.editor.luau`): commands, panels, inspector sections and handles in the scene.
- FBX models have previews and can be imported from the Project panel. Render layers are picked by number.
- If the editor itself crashes, it keeps the unsaved work, writes a report and says what happened.

### Changed

- Large scenes need about a third of the CPU time per frame: a 4 x 4 km test city went from 29 to 10 ms.
- A game that stops with an error shows Spark's own window with the error, the call stack and the log, and can start
  again. The game can read the report on its next start (`crashes`).
- Network traffic is encrypted. Versions 1.0.1 and 1.0.2 cannot play together.
- `ReverbZone.preset` can be nil in strict Luau: a zone can now describe its own room.
- The graphics card has to bind 26 textures at once in a shader. Cards that cannot are refused with a message.
- Spark Editor: saved views open with Shift+B, because B shapes solids.
- `spark build` leaves out `tests/` at the top of the game folder and warns about a script that needs a file from it.
- Negative damping and bounciness are errors.
- The hash of a package is made from the committed files. A hash made by 1.0.1 on a system that changes line ends can
  differ: publish the entry again.

### Fixed

- Moving an object to the end of its siblings (a `Reparent` without an index) did nothing when the parent stayed the same.
- Skies and textures with light above white (`.hdr`, `.exr`) lost their smaller copies: rough reflections and distant
  surfaces read empty ones.
- Normal and height maps on meshes without tangents were mirrored.
- The picture no longer turns white with bloom or TAA on some settings, and a screenshot the graphics card refused is
  an error instead of a wrong picture.
- `KHR_texture_transform` turns fabric textures the right way round.
- Tiles no longer bleed into their neighbours.
- Removed and moved nodes and removed components of a prefab instance are saved.
- An error in one player's message no longer stops the host's game.
- A joint or water no longer lowers the precision of physics in the whole world.
- Looped tweens keep the rest of a frame.
- Objects that a scene file makes destructible now break.
- Spark Editor: selecting thousands of objects no longer slows it down, a scene deleted by another program stays open as
  unsaved, changes made outside are noticed in projects with very long paths, and units and file sizes follow the chosen
  language.
- Hair from a `.blend` file is kept when other meshes in it have shape keys.
- Games with thousands of replicated objects can be joined: they arrive as fast as the connection takes them. An object too
  large to send is an error at `net.replicate`, not the end of the match for the next player who joins.
- Objects that move are sent before those that only get a refresh, so they stop in the right place sooner.
- A player who does not keep up, or leaves at the wrong moment, no longer stops the host. Wrong messages of a player no
  longer fill the log.
- `net.join("localhost:7777")` works, and looking up the name of a host no longer holds up a frame.
- `spark scores` refuses a file it does not understand instead of writing over it.
- Ropes carry heavy swinging loads, lie over beams, and rigid ones no longer slow down the whole world.
- A dynamic object whose collision shape closes a hole of its mesh is reported.
- One late sound buffer no longer stops all sounds of the game.
- macOS and Linux builds made on Windows can be started after unpacking, and games with a title in Cyrillic get an
  identifier of their own on macOS.
- An error caught with `pcall` is text, so `"failed: " .. err` and `assert(pcall(...))` work, and errors of `wait` can be
  caught too. Errors of scripts name types plainly, and `--json` prints valid JSON when a
  command fails.
- Plural forms for Welsh, Czech, Slovak, Lithuanian and Slovenian.
- Very small and flattened objects are lit correctly.
- `spark bench` measures all cameras of a game, not only the main one.
- `spark lint` reports files it cannot read (`SPK-1113`) instead of skipping them.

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

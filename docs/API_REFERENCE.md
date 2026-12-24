# Spark Luau API reference

Generated from `docs/spark.d.luau` for Spark 1.0.2; edit it and run `SPARK_BLESS=1 cargo test -p spark-api`.

## Getting started

[Getting started](api/getting-started.md) - Create, run, check and build a game; conventions; script callbacks; a complete example.

## Game structure, time and events

[Game structure, time and events](api/game-structure.md) - The game folder and modules; timers, tasks and waits; events; vectors and math.

- `vec3(x: number?, y: number?, z: number?) -> vector` - global function
- `length(v: vector) -> number` - global function
- `normalize(v: vector) -> vector` - global function
- `dot(a: vector, b: vector) -> number` - global function
- `cross(a: vector, b: vector) -> vector` - global function
- `distance(a: vector, b: vector) -> number` - global function
- `lerp<T>(a: T, b: T, t: number) -> T` - global function - numbers, vectors, colors and Quats
- `vec2(x: number?, y: number?) -> vector` - global function - A point of the plane: a vector whose z is 0. One number fills both.
- `Vec2` (table) - The plane: angles in radians, 0 to the right, growing towards +Y.
- `Quat` (table)
- `Quat` (class) - A turn in space without the limits of Euler angles. `a * b` turns by b first and then by a, `q * v` turns a vector.
- `Curve` (table)
- `Curve` (class) - A number that depends on another one: damage on distance, speed on time. `curve(x)` is the same as `curve:at(x)`.
- `Gradient` (table)
- `Gradient` (class) - Colors along a way from 0 to 1. `gradient(t)` is the same as `gradient:at(t)`.
- `Noise` (table)
- `Noise` (class) - Noise made by a rule, the same on every machine. `noise(x, y)` is the same as `noise:at(x, y)`.
- `NoiseOptions` (type)
- `after(seconds: number, fn: () -> (), owner: Object?) -> Timer` - global function
- `every(seconds: number, fn: (n: number) -> (), opts: (number | { times: number?, owner: Object? })?) -> Timer` - global function
- `next_frame(fn: () -> (), owner: Object?) -> Timer` - global function
- `after_frames(n: number, fn: () -> (), owner: Object?) -> Timer` - global function
- `task(fn: (...any) -> (), ...: any) -> Task` - global function
- `wait(seconds: number?) -> number` - global function
- `wait_frames(n: number?)` - global function
- `wait_until(condition: () -> boolean, timeout: number?) -> boolean?` - global function
- `wait_event(name: string, timeout: number?) -> ...any` - global function
- `on(name: string, fn: (...any) -> ...any, opts: ListenerOptions?) -> Listener` - global function
- `once(name: string, fn: (...any) -> ...any, opts: ListenerOptions?) -> Listener` - global function
- `emit(name: string, ...: any) -> boolean` - global function
- `emit_later(name: string, ...: any)` - global function
- `off(listener: Listener | string)` - global function
- `Timer` (class)
- `Task` (class)
- `Listener` (class)
- `ListenerOptions` (type)

## Objects

[Objects](api/objects.md) - Spawning, grouping, transforms, tags and finding objects (the camera is on the camera page).

- `spawn(what: Mesh | Model | string, material: (Material | Texture | ColorLike | SpawnProps)?, props: SpawnProps?) -> Object` - global function
- `group(props: SpawnProps?) -> Object` - global function
- `light(spec: LightSpec?) -> Object` - global function - Creates a standalone light object; `light()` creates a point light with default settings.
- `find(name: string) -> Object?` - global function
- `find_all(name: string) -> { Object }` - global function
- `find_all_tagged(tag: string) -> { Object }` - global function
- `destroy(obj: Object)` - global function
- `dump_scene() -> string` - global function
- `Object` (class)
- `SpawnProps` (type)

## IK and foot placement

[IK and foot placement](api/ik.md) - Limb, look-at and full-body IK on a model's bones, and feet planted on uneven ground.

- `IkSpec` (type)
- `BodyIkTarget` (type)
- `FullBodyIkSpec` (type)
- `FootIkSpec` (type) - Automatic foot placement: rays from each animated foot find the ground; feet are planted on it (foot_height above),
- `FootChain` (type)

## Motion matching

[Motion matching](api/motion-matching.md) - A pose database built from the clips, searched for the desired trajectory and blended to the best pose.

- `MotionMatchingSpec` (type)

## Camera and camera rigs

[Camera and camera rigs](api/camera-rigs.md) - The camera, camera objects, and follow / orbit rigs with damping, collision, transitions and shake.

- `Camera` (class)
- `camera: Camera` (value) - The scene's camera. A loaded scene can contain an object with a `camera` component (`[node.camera]`); then this camera
- `CameraRig` (class) - A camera rig returned by `camera.rig`. It updates once per frame after `late_update`, then writes the scene camera.
- `CameraRigSpec` (type) - Options of `camera.rig` and `rig:set`. Omitted keys keep the current value (and the defaults below on a new rig).
- `cameras` (table) - More cameras: a security monitor, a mirror, a map, split screen. Each draws the scene once more. Removed on restart.
- `ExtraCamera` (class) - A camera besides the main one. Its fields are those of CameraOptions and can be read and changed at any time.
- `CameraOptions` (type)

## Decals

[Decals](api/decals.md) - Images projected onto surfaces: bullet holes, footprints, scorch marks, road markings.

- `decals` (table) - Images pressed onto surfaces (bullet holes, footprints, scorch marks, road markings): every opaque surface of the
- `Decal` (class)
- `DecalSpec` (type)

## Reflection probes

[Reflection probes](api/reflection-probes.md) - Box-shaped scene captures that make a mirror in a room reflect the room, not the sky.

- `reflection_probe(spec: ReflectionProbeSpec) -> ReflectionProbe` - global function - A box-shaped capture of the scene, reflected by the surfaces inside it: a mirror in a hallway reflects the hallway
- `ReflectionProbe` (class)
- `ReflectionProbeSpec` (type)

## Object scripts and type checking

[Object scripts and type checking](api/object-scripts.md) - Per-object scripts with props and callbacks; static type checking with luau-lsp.

## Meshes, materials, camera and lights

[Meshes, materials, camera and lights](api/rendering.md) - Meshes, textures, materials, colors, the camera, lights and graphics settings.

- `Mesh` (table)
- `Texture` (table)
- `Material` (table)
- `Color` (table)
- `Shader` (table)
- `GpuBuffer` (table)
- `Font` (table)
- `sun(direction: vector, color: ColorLike?, intensity: number?, layers: Layers?)` - global function
- `ambient(color: ColorLike)` - global function
- `background(color: ColorLike)` - global function
- `fog(color: ColorLike?, near: number?, far: number?)` - global function
- `sky(spec: (SkySpec | boolean)?)` - global function - Sets the sky gradient and atmosphere; `false` removes the sky. Its fields: `spark api show SkySpec`.
- `label(text: string | number, opts: LabelOptions?) -> Object` - global function
- `LabelOptions` (type) - Text standing in the scene: a name above a head, a sign, damage numbers. The result is an ordinary object that turns to
- `Layers` (type) - Render layers: one number 1 to 32, a list of them, "all" or "none".
- `Color` (class)
- `Mesh` (class)
- `Texture` (class)
- `Material` (class)
- `Shader` (class)
- `GpuBuffer` (class) - Numbers on the GPU, four in every element.
- `GpuRead` (class)
- `Font` (class)
- `LightRef` (class)
- `ColorLike` (type) - "red", "#ff8800", "#f80", "#rrggbbaa", 0xff8800, Color.rgb(...), vec3(r, g, b) or {r, g, b}
- `BlendMode` (type)
- `MeshOptions` (type)
- `LightOptions` (type)
- `LightSpec` (type)

## Render settings, post effects and shaders

[Render settings, post effects and shaders](api/render-settings.md) - Shadows, SSAO, bloom, tone mapping, post effects and custom WGSL shaders.

- `graphics` (table)
- `VirtualStats` (type) - What virtual geometry did in the last drawn frame (`graphics.virtual_stats`). The GPU counts arrive a few frames late.
- `SkySpec` (type) - atmosphere = true bakes a physically based sky (Rayleigh + Mie scattering) from the current sun; turbidity is haze
- `BloomSettings` (type)
- `AutoExposureSettings` (type) - Automatic exposure (eye adaptation): meters the frame and scales linear light before tonemapping.
- `SsaoSettings` (type)
- `GiProbesSettings` (type) - Diffuse irradiance probes: the bounce light of nearby geometry, including what is off screen (`nil` / `false` = off,
- `CloudsSettings` (type) - Clouds with volume: a layer of air around the world (`nil` / `false` = off, `true` = defaults, a table = settings).
- `HdrSettings` (type) - Output to a monitor in HDR mode (`nil` / `false` = off, `true` = as the monitor says, a table = settings).
- `GiVolumeSettings` (type) - One fixed diffuse GI box. At most four boxes share 32768 probes (32 per axis) and a 64-probe frame budget.
- `MotionBlurSettings` (type)
- `DofSettings` (type)
- `ColorGradingSettings` (type)
- `ChromaticAberrationSettings` (type)
- `FilmGrainSettings` (type)
- `VignetteSettings` (type)
- `LutSettings` (type) - A color table: a `.cube` file, or an image of N squares of N x N pixels in one row. strength 0..1 (default 1).
- `LensFlareSettings` (type) - Ghosts and a halo around bright lights. threshold is the brightness that starts one (default 2), ghosts 0..8.
- `DynamicResolutionSettings` (type) - Lowers and raises the size of the 3D image to hold a frame rate: fps to hold (default 60), scale between min and max.
- `fog_zones` (table)
- `FogZone` (class)
- `FogZoneSpec` (type) - A cloud of fog in a box or a ball: mist in a valley, smoke in a room.
- `post_zones` (table)
- `PostZone` (class) - `alive`, `remove()` and the fields of PostZoneSpec; the effects are write only.
- `PostZoneSpec` (type) - Effects of a place: inside the box they replace those of `graphics`, `blend` meters around it they fade in.

## Models, animation, particles and tweens

[Models, animation, particles and tweens](api/animation.md) - glTF models and clips, particles, cut-scene timelines and tweens.

- `Model` (table)
- `Model` (class)
- `Particles` (class)
- `SequencePlayer` (class) - The player of an object's `sequence` component (`obj:sequence()`).
- `Tween` (class)
- `Timeline` (class)
- `Cutscene` (table) - Create cues for timeline(). Times and optional playback lengths are in game seconds.
- `tween(target: any, goals: { [string]: any }, seconds: number, ease: (Ease | TweenOptions)?) -> Tween` - global function
- `timeline(cues: { TimelineCue }) -> Timeline` - global function
- `Ease` (type)
- `LodLevel` (type) - `{distance, mesh}`: from `distance` meters away the object draws `mesh`.
- `TweenOptions` (type)
- `TimelineCue` (type)
- `CameraShot` (type) - A camera move, or a cut for zero duration. Choose either a rotation or a live point of interest.
- `ParticleSpec` (type)
- `ParticleForce` (type)
- `SpringBonesSpec` (type) - Bones that swing after the body: hair, tails, coats, straps. `bone` is the first one; all bones below it swing too.
- `BoneConstraintSpec` (type) - A bone that follows another bone of the model or, when the model has no bone of that name, an object of the scene.
- `SequenceSpec` (type)
- `SequenceTrackSpec` (type) - One track of a sequence. `target` is the name of an object; without it the track moves the owner.
- `LipsOptions` (type) - How a mouth moves (`obj:lips`).
- `AnimStates` (type) - A state that others name as their `parent` is a group: it plays nothing itself, `start` is the state it begins in, and
- `AnimTransition` (type)
- `AnimSpec` (type)

## FBX models

[FBX models](api/fbx.md) - Loading Autodesk FBX 7.x: nodes, meshes, skins, animation stacks and PBR sets found by name.

## Animation machines in a scene

[Animation machines in a scene](api/animation-machine.md) - A node's animator component: states, transitions, blend spaces and event payloads, authored in the scene file.

## 3D physics

[3D physics](api/physics-3d.md) - Rigid bodies, colliders, joints, raycasts, queries and layers.

- `physics` (table)
- `raycast(origin: vector, dir: vector, max: number?, opts: QueryOptions?) -> Hit?` - global function
- `pick(origin: vector, dir: vector, max: number?, opts: { ignore: Object? }?) -> Hit?` - global function
- `BodyType` (type)
- `ColliderPart` (type)
- `BodySpec` (type)
- `Hit` (type) - `surface` = what it is made of there: the name on the body, or the layer of the terrain.
- `CollisionInfo` (type)
- `SurfaceSpec` (type) - What things are made of. Keys the engine does not know are kept for the game.
- `JointAxis` (type) - One axis of a joint: held, free, between two limits, or driven. `x`, `y`, `z` are in metres, `rx`, `ry`, `rz` in radians.
- `QueryOptions` (type) - What a physics query looks at: `layers` = only these, `sensors` = sensors too, `one_way = false` = without the
- `ShapeQueryOptions` (type)
- `QueryShape` (type) - A sphere radius, a box size or a shape with its keys.
- `RagdollOptions` (type)
- `Ragdoll` (class) - A dynamic body per skin joint and a cone joint between each bone and its parent bone.

## Navigation and agents

[Navigation and agents](api/navigation.md) - Bake grids and meshes, find paths, steer walkers, mark areas and cross runtime links.

- `nav` (table) - Walkable places of the level (made from its physics bodies), paths and walking objects.
- `NavMode` (type) - The kind of the main surface, or the name another one was baked with.
- `NavArea` (type)
- `NavLink` (type)

## Destruction

[Destruction](api/destruction.md) - Pre-fractured objects that break into physical debris when a hit is strong enough.

- `DestructibleSpec` (type) - Options of `obj:destructible`: how many chunks an object breaks into, how hard a hit must be, how long debris stays.

## Character controller

[Character controller](api/character.md) - Move a kinematic capsule like Unreal CharacterMovement: steps, slopes, platforms, pushing, jumping, crouching.

- `Character` (class) - A stateful character controller on a kinematic capsule: gravity, steps, slopes, moving platforms, jump timing
- `CharacterOptions` (type)

## Game AI

[Game AI](api/ai.md) - Behavior trees, perception with line of sight and memory, and movement helpers on top of nav.

- `ai` (table) - Behavior trees, perception and steering for game agents.
- `BehaviorTree` (class) - A behavior tree with its own per-agent state and blackboard. Actions get `(agent, blackboard, dt)`.
- `StateTree` (class) - A state tree with its own state and blackboard for every agent.
- `StateRule` (type) - When a state tree goes to another state. All conditions given must hold.
- `StateSpec` (type) - A state of a state tree; the states inside it stand in the list part of the table.
- `Perception` (class) - Perception for one object: what it sees now and what it remembers.
- `BehaviorNode` (type) - One node of a behavior tree. A node is a table whose first entry names it:
- `PerceptionSpec` (type)
- `PerceptionSight` (type)
- `PerceptionHearing` (type)
- `SeparationSpec` (type)

## Ropes and articulated joints

[Ropes and articulated joints](api/ropes-articulations.md) - `physics.rope` winches and cables, and the `multibody` / `softness` joint options.

- `RopeOptions` (type) - How `physics.rope` builds a rope.
- `Rope` (class) - A chain of capsule bodies joined by ball joints, drawn as one smooth tube.
- `JointOptions` (type)
- `Joint` (class)

## Water and buoyancy

[Water and buoyancy](api/water.md) - Water volumes with buoyancy, drag, flow, waves, `in_water` and enter/exit events.

- `Water` (class) - A water volume returned by `physics.water`. It pushes and drags dynamic bodies that overlap it and carries them with
- `WaterSpec` (type)
- `WaterLook` (type) - How a water volume is drawn: reflections, depth color, shore foam, light on the floor and the view from below.
- `WaveSpec` (type)

## Terrain

[Terrain](api/terrain.md) - Scene heightmaps and `terrain.create`: chunked LOD, height sampling, sculpting and collision.

- `terrain` (table) - CPU height grid drawn as chunked LOD meshes with per-pixel layers and a rapier heightfield collider.
- `Terrain` (class) - A terrain returned by `terrain.create`. Positions are world XZ metres.
- `TerrainSpec` (type) - Options of `terrain.create`. Omitted keys use the defaults below.
- `TerrainLayer` (type) - One material layer of a terrain.
- `TerrainHeight` (type) - A height source for `terrain.create`: a function (x, z) -> metres, a greyscale image (8 or 16 bit PNG) or raw `.r16` path, or nil for flat.
- `TerrainHills` (type) - Rolling land for `terrain.create`. The same numbers always give the same land.
- `Blocks` (table) - The 24 turns of a piece in a `blocks` level.
- `BlockLevel` (class) - The level of an object's `blocks` component (`obj:blocks()`). Cells are vectors of whole numbers.
- `BlocksSpec` (type) - The `blocks` component of an object: a level of pieces that stand in the cells of a grid.
- `BlockCell` (type) - A filled cell. `turn` is one of the 24 ways a piece can stand, 0 to 23.
- `BlockHit` (type)
- `Solid` (table) - Shapes for the `solid` component. They stand on y = 0 with their middle at the origin; stairs and slopes rise towards -Z.
- `SolidShape` (class) - A form of flat faces, made by `Solid`. It is a value to work on: an object shows what it was given last. Faces and points
- `SolidPart` (class) - The `solid` component of an object (`obj:solid()`).
- `SolidSpec` (type) - The `solid` component of an object: a form of flat faces that can be reshaped, joined and cut.
- `SolidPaint` (type) - A material for single faces of a solid.
- `SolidHit` (type)
- `instances` (table) - Copies placed by hand: fences, stones, lamps, crowds of props.
- `foliage` (table) - Plants that grow by a rule around the camera, in any number, always the same in the same place.
- `Instances` (class) - Many copies of one object in a few draw calls. They are not objects: no scripts, no names, no single handles.
- `crowd` (table) - Crowds of one animated model: the graphics card bends every person, so thousands cost little.
- `Crowd` (class) - Thousands of people of one model. A person is a number, not an object. Where a call takes `who`, that is a number, a
- `CrowdOptions` (type)
- `CrowdPerson` (type) - One person, as `crowd:get` tells it.
- `InstanceOptions` (type)
- `InstanceItem` (type) - One copy for `instances:add`.
- `FoliageRule` (type)
- `FoliageOptions` (type)
- `PlantKind` (type)
- `PlantOptions` (type)

## Vehicles

[Vehicles](api/vehicles.md) - Raycast-wheel cars: wheels and springs, engine and gearbox, tyres, grip and per-wheel telemetry.

- `vehicle` (table) - Cars, tanks, motorcycles, boats, planes and helicopters on an object with a dynamic body. A car is a raycast-wheel
- `Vehicle` (class) - A vehicle returned by `vehicle.attach` or `vehicle.of`. Set the input fields; the physics step applies the forces and
- `VehicleSpec` (type) - Options of `vehicle.attach`. Omitted keys use the defaults below.
- `TracksSpec` (type) - Tracks: the wheels of a side run together and the difference between the sides steers.
- `BalanceSpec` (type) - Keeps a two-wheeler upright and leans it into turns. A machine without wheels is held level and tilts with `pitch` and
- `VehicleControl` (type) - The input that turns a wing or runs a thruster: `pitch`, `roll` or `steer` ("yaw"). "none": `throttle` for a thruster.
- `ThrusterSpec` (type) - A propeller, a screw, a rotor or a jet.
- `WingSpec` (type) - A wing, a tail fin, a keel or a rudder, in air or in water.
- `WheelSpec` (type) - One wheel of a raycast car: where it is mounted, how it is sprung and what it does.
- `WheelState` (type) - What one wheel found in the last fixed step (read through `Vehicle.wheels`).
- `DrivetrainSpec` (type) - Engine, gearbox, differential, tyres and aero. A vehicle without this table keeps the simple force model.
- `TireSpec` (type) - A simplified Pacejka tyre for one axle. Peak grip is `d` times the wheel load; the shape is `b`, `c`, `e`.
- `TorquePointSpec` (type) - One engine torque curve point: torque in N*m at an engine speed.

## Cloth

[Cloth](api/cloth.md) - Deterministic Verlet flags, capes and curtains: pins, wind, gusts, sphere colliders and particle readback.

- `cloth` (table) - Deterministic Verlet cloth drawn as the object's mesh: flags, capes, curtains and banners.
- `Cloth` (class) - A cloth returned by `cloth.attach`. `wind` and `gust` are writable; the particles and the grid belong to the solver.
- `ClothSpec` (type) - Options of `cloth.attach`. Omitted keys use the defaults below.
- `Garment` (class) - Clothes on a character, from `cloth.wear`.
- `GarmentOptions` (type) - Options of `cloth.wear`.

## Hair and fur

[Hair and fur](api/hair.md) - Strands that grow on a mesh or come from a file: simulated guides, wind, curls, fur, colors and highlights.

- `hair` (table) - Hair and fur: strands that grow on a mesh, swing, and catch the light.
- `Hair` (class) - Hair of an object, returned by the `hair` table. Every key of `HairSpec` but `colliders` can be read and written: the look
- `HairSpec` (type) - What `hair.grow`, `hair.fur` and `hair.strands` take, and the keys of a `[node.hair]` table. Unknown keys are errors.

## Soft bodies

[Soft bodies](api/soft-bodies.md) - Jelly, rubber, clay and balloons: meshes that bend, squash and spring back, with pins, pushes and pressure.

- `soft` (table) - Meshes that bend, squash and spring back: jelly, rubber, clay, balloons.
- `SoftBody` (class) - Handle of a soft body. What it does reaches the body at the next fixed step.
- `SoftSpec` (type) - Options of `soft.attach`.
- `SoftPin` (type) - Points of a soft body that are held in place from the start: those within `radius` of `point`, in the object's space.

## Trails, lines and splines

[Trails, lines and splines](api/trails.md) - Camera-facing and ground ribbons, standalone polylines, smooth splines, path following and extruded meshes.

- `trail` (table) - Trails: `obj:trail(spec)` or `trail.attach(obj, spec)` makes a ribbon from an object's recent positions.
- `Trail` (class) - A trail returned by `obj:trail` or `trail.attach`. Its samples are runtime state; the fields edit the component.
- `line` (table) - Standalone polylines: debug paths, roads and markers that do not follow an object.
- `Line` (class) - A standalone polyline returned by `line.create`. The engine rebuilds it when a field changes.
- `Spline` (table) - Splines: smooth curves through points, for paths and extruded meshes.
- `Spline` (class) - A smooth curve through `points`. The handle owns its copy, so editing it never changes a running path follower.
- `path` (table) - Paths: move objects along a spline at a constant speed in the fixed simulation step.
- `PathFollow` (class) - A running `path.follow`. `distance` and `speed` are writable; an open path sets `finished` at its end.
- `TrailSpec` (type) - Options of `obj:trail(spec)`, `trail.attach` and `[node.trail]`. Omitted keys use the defaults below.
- `LineSpec` (type) - Options of `line.create`. Omitted keys use the defaults below.
- `TrailAlign` (type) - How a ribbon faces the camera.
- `SplineKind` (type) - How the spans of a spline are interpolated. Both kinds pass through every point.

## 2D physics

[2D physics](api/physics-2d.md) - The XY solver: Y-down gravity, bodies, joints and queries.

- `physics2d` (table) - Independent XY solver with +Y down by default. Returned vectors have Z = 0.
- `Joint2d` (class)
- `ColliderPart2d` (type)
- `Body2dSpec` (type)
- `ShapeQueryOptions2d` (type)
- `QueryShape2d` (type)
- `JointOptions2d` (type)

## 2D drawing and pictures

[2D drawing and pictures](api/drawing.md) - 2D drawing, Tiled tile and object layers, the virtual screen, screenshots and inspection.

- `draw` (table)
- `RectOptions` (type)
- `NineOptions` (type)
- `Gradient2d` (type) - A second color, or a table: `angle` in radians (0 = to the right, default a quarter turn = down), `radial` = from the middle.
- `BoxShadow` (type) - `true`, a color, or a table; `spread` makes it larger than the box.
- `Tilemap` (table)
- `screen` (table)
- `particles2d` (table) - A 2D emitter in canvas coordinates: virtual pixels, Y down. Distances are pixels, times seconds. `particles2d.emit`
- `Skeleton2d` (table) - A 2D skeleton loaded from JSON: bones (name, parent?, x, y, rotation, length) and animations
- `Tilemap` (class)
- `TileObject` (type) - A fresh snapshot of a Tiled point or unrotated rectangle, not a Spark scene object.
- `TileObjectOptions` (type)
- `TileCell` (type) - One-based column and row of a cell.
- `TileReach` (type) - A cell of `map:reachable` with what it costs to get there.
- `TileWalkOptions` (type)
- `Emitter2d` (class) - A running 2D emitter.
- `Skeleton2d` (class)
- `TextOptions` (type)

## UI widgets

[UI widgets](api/ui.md) - Immediate-mode widgets, text editing, tabs, modals, lists, tables and jobs.

- `ui` (table)
- `jobs` (table) - Background jobs: the work runs on a worker thread, the frame only collects the result (one worker per CPU core less one, at least 4).
- `http` (table) - Requests to the hosts in `http_hosts` of game.toml, on worker threads. get() of the handle returns
- `HttpOptions` (type)
- `HttpRequest` (type)
- `Socket` (class) - A WebSocket from http.socket. What is sent before it is open waits.
- `dialogs` (table)
- `clipboard` (table) - The text copied by Ctrl+C / Ctrl+X in a text field (inside the engine: the operating system clipboard is not connected).
- `Align` (type)
- `WidgetId` (type)
- `UiRect` (type)
- `UiSpan` (type)
- `UiAnchor` (type)
- `UiViewValue` (type)
- `UiViewEvent` (type)
- `UiTheme` (type)
- `UiStyleFields` (type) - What a style can say; see ui.define_style. Colors, border and corners of a style with `transition` change over that many seconds.
- `UiViewChange` (type) - What ui.view_set changes.
- `UiSurfaceOptions` (type)

## UI layout

[UI layout](api/ui-layout.md) - Flex rows and columns: grow, shrink, basis, gap, padding, alignment and wrapping.

- `UiFlexItem` (type) - One item of a ui.flex layout. Main-axis and cross-axis sizes are virtual pixels, the same space as ui.split.
- `UiFlexOptions` (type) - Options of ui.flex. All sizes are virtual pixels, the same space as ui.split.
- `UiViewStyle` (type) - Style of a retained-view node. pad and gap are virtual pixels, as in ui.split. align/justify/wrap switch a row or column to flex layout (see ui.flex).
- `UiViewNode` (type) - One node of a retained view. A child of a row or column also takes the flex keys below; a slider's min/max stay its value range.

## Input, time and sound

[Input, time and sound](api/input-audio.md) - Keyboard, mouse, gamepad and IME input; time; sound and buses.

- `input` (table)
- `PadMotion` (type) - Axes as the player holds the pad: x to the right, y up out of its face, z towards the player.
- `time` (table)
- `sound` (table)
- `mic` (table) - The microphone of the player. It is closed until the game opens it, and the system may ask the player first.
- `Sound` (class)
- `Synth` (class) - A sound from `sound.synth`. What is set changes while it plays, without a click.
- `ReverbZone` (class) - The reverb the listener gets inside a box (`sound.reverb_zone`). Its edge fades over 3 metres, so walking from
- `Music` (class) - Music from `sound.music`. `on("music_beat", fn(music, bar, beat))` hears every beat.
- `SoundEmitter` (class) - The player of an object's `sound` component (`obj:sound()`).
- `Playlist` (class)
- `Bus` (class)
- `Key` (type) - Keys accepted by input.down / pressed / released / repeated and sent by key_pressed / key_released
- `MouseButton` (type)
- `PadButton` (type)
- `PadAxis` (type)
- `SoundOptions` (type)
- `SoundFalloff` (type) - "smooth" falls fast at first, "inverse" is the open air (half as loud at every doubling of the distance beyond
- `SoundFile` (type)
- `SynthPatch` (type) - How a made sound is made (`sound.synth`, `sound.render`). Every field may be left out.
- `Wave` (type)
- `Pitch` (type) - A frequency in Hz, or a note: "A4", "C#5", "Eb3".
- `SoundSpec` (type) - A sound with a name (`sound.define`, `sounds.toml`).
- `SoundEmitterSpec` (type) - The `sound` component of an object. With the name of a sound from `sound.define` only `volume` and `pitch` count, on
- `MusicSection` (type)
- `ReverbZoneOptions` (type) - A box in world metres whose reverb reaches the listener inside it.
- `PlayOptions` (type) - `inertial`: the body keeps its speed and flows into the new clip at once, instead of mixing both clips during the fade.

## Video playback

[Video playback](api/video.md) - Engine-native `.spv` clips with an optional soundtrack: load, draw on a material, seek, loop and end.

- `Video` (table)
- `Video` (class) - A `.spv` clip decoded at runtime with no system codec (`Video.load`). Its texture follows the playback position.
- `VideoOptions` (type)

## Networking and Discord

[Networking and Discord](api/networking.md) - Multiplayer join, peer identities, reconnects, messages, the dedicated server and Discord presence.

- `net` (table) - Named messages between a host and its clients (UDP; ADR 0008, 0009). Handlers run at the start of the frame.
- `voice` (table) - Players of a network game talk to each other.
- `VoiceOptions` (type) - How another player is heard (`voice.set`).
- `discord` (table)

## Assets, scenes and localization

[Assets, scenes and localization](api/assets.md) - Asset ids, texture import profiles, scenes and prefabs, localization and loading.

- `asset(id: string) -> string` - global function - The path of an asset by its stable id in spark.assets.toml (written by `spark assets --update`), e.g. `Texture.load(asset("a0001"))`.
- `tr(key: string, params: { [string]: any }?) -> string` - global function - The text of a key in the current language; `{name}` is replaced by `params.name`, `params.count` picks the plural form.
- `scene` (table)
- `locale` (table) - Texts of the game in several languages.
- `subtitles` (table) - Lines at the bottom of the screen, over everything. Texts may be keys of `locale`. The fields are the settings of the player.
- `SubtitleOptions` (type)
- `Loading` (class) - A texture or model that is loading in the background (`Texture.load_async`, `Model.load_async`).
- `SceneLoadOptions` (type) - Levels and prefabs (`.scene` / `.prefab` files, see docs/SCENE_FORMAT.md). `spawn("prefabs/door.prefab", props)` makes

## Streamed worlds

[Streamed worlds](api/world-streaming.md) - A folder of `.scene` cells loaded around the camera: split a level, budget loading, cell events, stats and a moving origin for huge maps.

- `world` (table) - A world of `cell_X_Z.scene` files around the camera. The folder also has `world.toml` (cell size) and
- `WorldCell` (type) - One loaded cell of a streamed world.
- `WorldStreamOptions` (type)
- `WorldStreamStats` (type) - What a streamed world is doing now; also the `stream` member of `spark bench --json` / `spark report --json`.

## Saving, window and platform

[Saving, window and platform](api/save-misc.md) - Save slots, concurrent writes, `--save-file`, platforms, the window, the debug overlay and remaining globals.

- `middleware` (table) - FMOD Studio or Wwise with your own libraries (see "FMOD and Wwise" in the guide). The first call starts the engine that
- `SoundEvent` (class) - An event of FMOD or Wwise that was started. When it has ended, writing to it does nothing.
- `SoundEventBus` (class) - A bus ("bus:/Music") or a VCA ("vca:/Voices") of FMOD. In Wwise a bus follows a parameter: use `middleware.set`.
- `SoundEventOptions` (type)
- `save` (table)
- `data` (table) - Tables of weapons, items and levels: `*.data.toml` files, which Spark Editor shows as a table. The rows are read-only.
- `console` (table) - The console over the running game: ` opens it. `help` lists what it knows, Tab completes, `=` before a line runs it as Luau while the
- `ConsoleCommandOptions` (type)
- `ConsoleSettingOptions` (type)
- `window` (table)
- `WindowOptions` (type)
- `MonitorInfo` (type)
- `GameWindow` (class) - One more window of the system. It shows its texture: give the window to a camera as `target` or to `ui.surface`.
- `storage` (table)
- `crashes` (table) - Reports of crashes of the engine on this computer. Nothing is sent by itself: ask the player, then use http.post.
- `recording` (table) - A video (.avi) of what the game shows and plays, in the folder of its files on this computer. Not in the browser.
- `achievements` (table) - What the player reached. Kept in a file of its own: `save.clear` and other save slots do not touch it.
- `AchievementOptions` (type)
- `Achievement` (type)
- `leaderboard` (table)
- `Score` (type)
- `Leaderboard` (class) - A table of results on this computer (`leaderboard.open`).
- `OnlineLeaderboard` (class) - A table of results on a server (`leaderboard.online`). Every method returns a Loading: `:get()` gives the answer.
- `mods` (table) - Mods the player added (mods = true in game.toml).
- `native` (table) - Functions of the game written in C, C++ or Rust (see "Native code" in the guide).
- `ModInfo` (type)
- `debug` (table) - Spark's debug overlay merged with the standard Luau debug library.
- `quit()` - global function
- `restart()` - global function

## Diagnosis and scenario tests

[Diagnosis and scenario tests](api/tooling.md) - Diagnosis codes, the scene map and headless scenario tests.

- `test` (table) - Exists only in files under tests/ run by `spark test`.
- `TestWidget` (type)

## Editor extensions

[Editor extensions](api/editor-extensions.md) - Scripts that extend the editor: commands, panels, inspector sections, marks and handles in the scene view.

## Editing a project together

[Editing a project together](api/collaborate.md) - Several editors in one project at the same time: a host, an invite, shared scenes and files.

## Lint (spark lint)

[Lint (spark lint)](api/lint.md) - Static warnings for code that compiles but does nothing: key/action mix-ups, use after destroy, noisy light without TAA and more.

## Benchmarks and render counters

[Benchmarks and render counters](api/bench-report.md) - Frame times, resources and what the 3D pass and the 2D canvas drew.


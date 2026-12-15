# Models, animation, particles and tweens

> glTF models and clips, particles, cut-scene timelines and tweens.

Spark 1.0.0. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## 3D models and animation (glTF)

```lua
local hero = spawn(Model.load("models/hero.glb"), { position = vec3(0, 0, 0) })
hero:play("walk")                                   -- loops, cross-fades from the previous clip (0.2 s)
hero:play("attack", { loop = false, fade = 0.1 })
wait_until(function() return not hero:is_playing("attack") end)
local hand = assert(hero:find("hand.R"), "missing hand.R on this rig")
spawn(Mesh.cube(0.1), "cyan", { parent = hand })   -- a marker follows the hand bone
```

- Formats: `.glb` (recommended), `.gltf` (+ .bin / images next to it) and **`.fbx`** (binary or ASCII 7.x; see [FBX](fbx.md)). Export from Blender: File > Export > glTF 2.0,
  "+Y up", forward = -Z for Spark (models face -Z like every Spark object; `obj:look_at` turns -Z to the target).
- Supported: meshes (triangles), node hierarchy, base color factor + texture, normal map, emissive factor + texture,
  metallic / roughness factors + texture and occlusion (packed into one ORM map; used when `pbr = true`),
  alpha mask with its cutoff, `KHR_materials_unlit`,
  skins (up to 4 bones per vertex, CPU or GPU skinning), morph targets and animations of translation / rotation / scale / morph
  weights (step, linear, cubic). Vertex colors (`COLOR_0`, linear RGB or RGBA) multiply the base color factor and texture;
  RGB defaults to full alpha, and a missing color to white. Masked and blended materials use the interpolated alpha.
  Not (yet): secondary UV sets for ordinary maps, or cameras / lights in the file. See the fabric exception below.
- Plain models keep classic shading until you set `obj.pbr = true`. A nonzero `KHR_materials_clearcoat` or
  `KHR_materials_transmission` factor enables PBR on that part automatically. Coat roughness is independent of
  base roughness; glass preserves the glTF base roughness (default 1), including with `KHR_materials_ior` and
  `KHR_materials_volume`. These extensions use factors only; coat, transmission and thickness textures are not read.
  `KHR_materials_sheen` keeps its independent linear RGB and roughness factors (both default to zero).
  A nonblack tint turns PBR on. Each built-in sheen map accepts its own `KHR_texture_transform`
  (scale, rotate about the top left in radians, then translate), even when sharing an image. The inner
  `texCoord` overrides the outer index. Rigid and skinned glTF/GLB primitives can supply separate dense
  or sparse `TEXCOORD_n` accessors in a GLB binary chunk, base64 data URI or external buffer.
  Keep external files beside or below the model in the same asset layer (loose files or pack);
  loose paths must not use links. These two coordinates travel with the mesh; the
  base, normal, ORM and emissive maps still use UV0. A custom shader retains its own textures and UV0.
  Affected primitives stay at full detail rather than using a generated LOD with different vertex order.
  Skinning preserves these UVs on both CPU and GPU. Morph targets still require UV0. An unsupported
  optional transform falls back to the outer mapping with a warning; required unsupported mappings are
  rejected on both direct and cached imports. Press F for separate and packed maps in the example.
  In the offline check kit’s `tests/fixtures/games/graphics/fabric-lab`, press Space to compare imported sheen with a matte surface.
- `Model.load(path)` -> Model (cached by path). `model.name`, `model.animations` (list of clip names), `model.size`
  (bind-pose size vector), `model:duration(name)`. `model:free()` drops it with its meshes and textures when a level is left (an
  error while objects of the scene use it); nothing loaded from files goes away on its own before `restart()`.
- `spawn(model_or_path, material?, props?)` -> root Object (empty, named after the file); every glTF node becomes a
  child object with the node's name, so bones can be found, moved and used as parents. `spawn("models/x.glb", props)`
  loads and spawns in one go. A `material` replaces every part's material. The second argument can be a color table,
  e.g. `spawn(model, {1, 0, 0}, {name = "Red"})`. As with a mesh, use only one table of object properties.
- `obj:play(name, { loop = true, speed = 1, fade = 0.2, restart = false })` - starts / cross-fades to a clip.
  Playing the clip that is already playing only changes its options (use `restart = true` to start over).
  A finished one-shot clip (`loop = false`) holds its last frame.
- `obj:play_layer(name, clip, opts?)` plays a separate layer over the base animation or state machine. Options are
  `weight` (0..1), `speed`, `loop`, `additive`, `mask` (model node names, including their descendants), `fade` (seconds
  to fade in; a replaced layer fades from its current weight, so swapping a clip does not pop) and `order` (layers
  blend from the lowest order up, ties by name, so a higher order wins where masks overlap). Additive layers use the
  model's bind pose as their reference. Layers trigger clip markers.
  `obj:set_layer_weight(name, weight, fade?)` moves a layer's weight smoothly (aim, upper-body reload, breathing).
  `obj:stop_layer(name, fade?)` fades a layer out and removes it, restoring the affected pose. `obj:stop()` affects
  the base animation, and each layer can be stopped separately.
- `target_model:retarget(source_model, clip, new_name, { map = { ["source bone"] = "target bone" }, scale = 1 })`
  copies an animation to a loaded model. Unmapped node names must match, and each animated node needs a unique match.
  Translation, rotation and scale are transferred relative to each model's bind pose. `scale` multiplies translation
  offsets. The new clip belongs to the loaded model and is available to its instances until that model is reloaded.
- `target_model:retarget_humanoid(source_model, "walk", "hero_walk", { Pelvis = "hips" })` is the opt-in humanoid
  variant. An optional source-to-target map wins over exact names and then common aliases such as `mixamorig:LeftArm`
  and `upper_arm.L`. It transfers joint turns through the two parent bind frames and scales translation offsets by
  corresponding bone lengths (median ratio for roots). The rigs need a common facing direction and corresponding
  animated bones. Supply explicit names for ambiguous matches. This does not invent missing joints or foot contacts.
- `obj:morph_weights(node, weights?)` reads or replaces the per-instance glTF morph weights of a model node. Supply one
  finite value per target. Morph positions, normals and tangents are applied before skeletal skinning.
- `obj:stop(fade = 0.2)`, `obj:is_playing(name?)` (finished one-shot = false), `obj:animation()` -> current clip name or nil,
  `obj:animation_time()` -> seconds, `obj:set_animation_speed(s)` (multiplies every clip; 0 freezes the pose), `obj:animations()` -> names
- `model.nodes` -> names of all nodes; `spawn("pack.fbx", { node = "Oak_01" })` spawns only that node and its children (the table is
  not changed: it can be used again),
  moved to the origin in X / Z: models that hold a whole kit (a tree pack, a prop sheet) are used one part at a time
- `obj:find(name)` -> first descendant with that name (any depth) or nil
- `obj:paint(material_or_color)` - sets the material of the object and all its descendants that have a mesh
- Without playing anything a model shows the first frame of its first clip.
- `obj:animation_events("walk", { { time = 0.3, name = "footstep" } })` replaces the markers for that clip on the object.
  A marker carries values in `payload`: `{ time = 0.5, name = "grab", payload = { damage = 10, surface = "gravel",
  loud = true, at = vec3(1, 0, 2) } }` - a number, a string, true/false or a vector, and any other kind of value is an
  error that names the marker. Listen with `obj:on("animation_event", function(name, clip, time, payload) ... end)`:
  `payload` is the marker's table of values, empty when it carries none. Markers fire after animation advances and before
  `late_update`, including across loops and reverse playback; a marker at time zero fires at playback start and on loop wraps.
- A model that came from a `.scene` animates too: `find("Hero"):play("walk")` works as long as its nodes kept their names.

State machine (instead of `play`):

```lua
hero:animate({
    initial = "move",
    states = {
        move = { blend = { param = "speed", { 0, "idle" }, { 2, "walk" }, { 5, "run" } } },   -- in step with each other
        jump = { clip = "jump", loop = false },
    },
    transitions = {
        { from = "move", to = "jump", when = "jump" },
        { from = "jump", to = "move", after = 1, fade = 0.3 },      -- when the clip has played to its end
    },
    triggers = { "jump" },                                          -- go back to 0 when used
})
hero:set_param("speed", length(velocity))
if input.action_pressed("jump") then hero:trigger("jump") end
```

- `when`: `"speed > 0.1"`, `"grounded"`, `"!grounded"` or a list (all must hold); a transition without `from` starts anywhere.
  `hero:animation_state()` is the state. `play` and `stop` end the machine.
- For motion controlled by two axes, use `move = { blend2d = { x = "strafe", y = "forward", { 0, 0, "idle" },
  { -1, 0, "left" }, { 1, 0, "right" }, { 0, 1, "walk" } } }` and update both parameters with `set_param`.
  Samples are mixed by inverse squared distance; an exact sample plays that clip alone. Clips remain synchronized.
- `hero:root_motion("hips")`: the bone's horizontal movement moves the object. `hero:root_motion("hips", false)` only reports it:
  `hero:move(hero:root_motion_delta())` moves a character controller. `hero:root_motion(nil)` turns it off.
- After enabling root motion, `hero:motion_warp(point, 0.35)` corrects the clip's horizontal displacement so the
  root meets a world-space point in 0.35 game seconds. It keeps the original vertical animation and continues the clip
  after the window. With `root_motion(node, false)` apply `root_motion_delta()` yourself each frame; a blocked controller
  contributes its actual position to the next correction. Pausing the animation freezes the window. Pass `nil` to cancel.
- IK and foot placement (`obj:ik`, `obj:foot_ik`): see the "IK and foot placement" section.

## Particles

An emitter is the object's `particles` component: it can be authored in a scene file, it is saved and reloaded with the
scene, and a script reaches the saved one with `obj:particles()`.

```lua
local smoke = fire:particles({ rate = 30, life = { 1, 2 }, speed = { 0.5, 1 }, size = { 0.2, 1 },
    color = { "#ffaa33ff", "#33333300" }, gravity = vec3(0, 1, 0), texture = "assets/puff.png" })
smoke.emitting = false
spark:particles({ rate = 0, life = 0.4, speed = { 2, 6 }, spread = math.pi, blend = "additive", size = { 0.08, 0 } }):burst(40)
```

```toml
[[node]]
id = "fire"
name = "Campfire"

[node.transform]
position = [0, 0.2, 0]

[node.particles]
rate = 30.0
life = [1.0, 2.0]
speed = [0.5, 1.0]
spread = 25.0                                    # degrees in the file, like a spot light angle
color = { start = "#ffaa33", end = "#33333300" } # birth, death
shape = { type = "sphere", radius = 0.2 }        # "point", or { type = "box", size = [1, 1, 1] }
texture = "assets/puff.png"                      # a project path
grid = { columns = 2, rows = 2 }                 # the cells play over the life
seed = 7                                         # the same document makes the same particles
```

- `obj:particles(spec)` gives the object an emitter (one per object; the old one is replaced). Ranges are `{ a, b }` (exactly two) or
  one number: `life` (s), `speed` (m/s), `spin` (rad/s) are picked per particle; `size` and `color` go from birth to death.
  `color = { 1, 0.5, 0 }` is one color; a fade is two colors, `{ "red", "#ff000000" }`. With no spec, `obj:particles()` returns
  the emitter the object already has, including one that came from the scene file; an object without one is an error.
- Fields and their defaults: `rate` 20 (particles per second), `life` 1 s, `speed` 1 m/s, `direction` vec3(0, 1, 0) in object
  space, `spread` 0.4 (half angle; radians in Luau, degrees in a file, pi = everywhere), `shape` a radius (sphere) or a vector
  (box size), `gravity` vec3(0, 0, 0) m/s2, `drag` 0 (share of the velocity lost per second), `size` 0.2 m, `color` white
  fading to transparent, `spin` 0 (radians per second, random in the range), `blend` `alpha` / `additive`, `texture` (a path,
  saved as a project path; no texture draws a soft round sprite generated by the engine) with `grid` 1x1 (columns and
  rows, 1 to 64: the cells play over the life),
  `["local"] = true` moves the particles with the object, `max` 1000 (clamped at 20000), `duration` (s; absent = until
  stopped), `seed` 0. Defaults are left out of the file.
- `color` and `grid` are two values either way: Luau takes `color = { from, to }` and `grid = { columns, rows }`, a scene file
  takes the named fields `color = { start = ..., end = ... }` and `grid = { columns = ..., rows = ... }`.
- The emitter is a component, so the scene keeps it: a saved `[node.particles]` starts its particles when the scene loads,
  before any script runs. Its paths (`particles`, `particles.rate`, `particles.color`, `particles.texture`, `particles.seed`, ...)
  are the fields above, so the editor inspector edits them, `spark schema` lists them, and an agent edits them with MCP
  `scene_apply`: `{"op":"set","node":"fire","path":"particles.rate","value":60}`, or `add_component` / `remove_component` with
  `"particles"`. Each edit is undoable, like any other command.
- `seed` seeds the random numbers of that emitter: the same document makes the same particles in every run.
- `p.emitting`, `p.rate` (writes the component field, so the scene keeps the rate), `p.count`, `p:burst(n)`, `p:remove()` (removes
  the component). When the object is destroyed its particles finish. Local particles keep the last world transform,
  including their parents. You can read `p.count` as the effect fades, but not start new bursts or change its rate.
- The default is CPU simulation. Use `p:set_compute(true)` to run a persistent 3D stream: the GPU advances
  live particles and writes their billboards. Use `p:burst(n)` as often as needed, including while `p.rate` is
  positive. Life ranges, drag, gravity, local space, spin and atlas cells work as usual. Alpha keeps a CPU
  sort per emitter, back-to-front along the camera's view direction. Equal depths keep birth order;
  additive avoids sorting. The CPU still generates seeded births,
  counts survivors and keeps the data needed to recover missed frames without a GPU readback.
  `p:set_compute(false)` resumes CPU simulation without restarting the effect. The choice is runtime-only;
  `p.compute` reports the request, not device support. A device below the compute or buffer limits uses CPU
  billboards. The mesh grows in steps as particles need slots, up to 20,000. Raising `max`
  alone does not allocate those slots; a growth step restores the live stream on the new buffer. In
  the offline check kit’s `tests/fixtures/games/graphics/particle-bursts`, press **C** for the stream and **Space** to compare CPU and compute.
- For a single one-shot effect without persistent simulation, use
  `local p = obj:particles({rate = 0, life = 1.5, blend = "additive", max = 8192, speed = {2, 8}, spread = math.pi})`
  and call `p:burst_gpu(8192)` **once**. It emits even when it returns false: do not also call `burst`.
  True means a vertex-shader batch was prepared, not that a headless run displayed a frame.
  The emitter must be empty with zero rate and drag, one lifetime, additive blending and world-space motion.
  Otherwise the same call keeps the current mode (false). It also returns false when no particles are born
  or the shader is unavailable. With compute enabled, use the ordinary `burst` method.
  The usual seed, cap, gravity, spin and atlas apply. Birth records upload once, then the GPU evaluates each
  billboard from elapsed game time and the batch's accumulated gravity. An edit or overlapping burst continues
  on the CPU from the current poses. Counts and lifetimes do not require a GPU readback.

`draw.sprites(entries)` draws sprites in ascending `depth`, keeping input order for equal depths. Each entry supplies
`texture`, `x`, `y`, optional `depth` (default zero) and optional `opts` accepted by `draw.sprite`. This can be used to
sort characters by their feet position when drawing a 2D world.

## Cut-scene timeline

`timeline(cues)` starts a sequence in game time. Mix the four `Cutscene` tracks with direct property moves and
callbacks. Times are seconds from the start. Cues at the same time run in list order, so put the target's move
before its camera shot when tracking a moving object.

```lua
on("gate", function(message) print(message) return nil end)
local scene = timeline({
    Cutscene.camera(0, { position = vec3(0, 2.5, 6), fov = 43, look_at = door }, 1),
    Cutscene.animation(0.1, latch, "unlock"),
    Cutscene.audio(0.22, "assets/latch.wav", { at = latch, volume = 0.65 }, 0.8),
    { at = 1, target = door, to = { position = vec3(0, 6, 0) }, duration = 2 },
    Cutscene.event(3, "gate", "The door is open"),
})
```

- `Cutscene.camera(at, shot, duration?)` cuts immediately or moves from the current camera over `duration`.
  Supply any of `position`, `fov` (1..179), and either `rotation` or `look_at`. A point or live object in `look_at`
  keeps the camera aimed throughout the shot. Stop any active camera rig before taking over the camera.
- `Cutscene.animation(at, actor, clip, opts?, duration?)` plays a model clip. Takes the options of `actor:play`
  but defaults to `loop = false, restart = true`. A later call to `actor:play`, even for the same clip, transfers
  control back to the game.
- `Cutscene.audio(at, path, opts?, duration?)` starts one voice with the same options as `sound.play`, including
  a positional source in `opts.at`. The first argument is the cue time, not the sound position.
- A positive playback `duration` stops that clip or sound at the end of its span and extends the timeline as
  needed. Loops require a duration. Without one, a one-shot only schedules its start and can play past a natural finish.
- `Cutscene.event(at, name, ...)` calls `emit(name, ...)` once. For arbitrary script code use `{ at = 1, action = fn }`.
- `{ at = 1, target = door, to = { y = 6 }, duration = 2 }` moves properties linearly from their values when the
  cue starts. With no duration, it sets them immediately. Conflicting tracks apply in cue order.

The returned handle exposes `active`, `finished`, `paused`, `time`, and `duration`. Use `scene:pause()` and
`scene:resume()` to hold or continue the clock, active clips and individual sounds without pausing a whole mixer bus.
`scene:cancel()` stops owned playback, drops future cues and leaves camera and property values where they are.
Sounds and animations started in an arbitrary callback remain under your control. Try Space in the offline check kit’s `tests/fixtures/games/gameplay/cutscene`.

## Tweens

```lua
tween(door, { rotation = vec3(0, math.rad(90), 0) }, 0.8, "out_back")
tween(camera, { fov = 40 }, 0.3)
tween(lamp, { color = "#ff3010" }, 1, { ease = "in_out_sine", loop = true, yoyo = true })
local t = tween(ui, { alpha = 1 }, 0.5, { delay = 1, done = function() print("shown") end })
t:cancel()
```

- `tween(target, goals, seconds, ease_or_options)` -> handle `{ active, finished, cancel() }`. `target` is an Object, `camera`,
  a light ref or any table; goals are numbers, vectors or colors (fields are read when the tween starts, after `delay`).
- options: `ease` (default `"out_quad"`), `delay`, `loop`, `yoyo` (there and back), `unscaled` (ignores `time.scale`, for pause menus),
  `done` (called when finished, not when cancelled), `owner` (stop when this object is destroyed). Destroyed targets stop the tween.
- eases: `linear in out in_out smooth in_quad out_quad in_out_quad in_cubic out_cubic in_out_cubic in_sine out_sine in_out_sine
  in_expo out_expo in_back out_back out_elastic in_bounce out_bounce`
- `lerp(a, b, t)` works on numbers, vectors and colors.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `Model` (table)

```luau
Model.load(path: string) -> Model
Model.load_async(path: string) -> Loading
```

- `load_async`: reads the file on a worker thread and builds the model on the frame thread, one model per frame

### `Model` (class)

```luau
model.nodes: { string }
model.name: string
model.animations: { string }
model.size: vector
model:duration(clip: string) -> number
model:retarget(source: Model, clip: string, name: string, opts: { map: { [string]: string }?, scale: number? }?)
model:retarget_humanoid(source: Model, clip: string, name: string, map: { [string]: string }?)
model:free()
```

- `retarget_humanoid`: transfer across bind frames and different proportions, optionally overriding source-to-target bone names
- `free`: drops the model with its meshes and textures (a level is left); an error while objects of the scene use it

### `Particles` (class)

```luau
particles.emitting: boolean
particles.rate: number
particles.count: number
particles.compute: boolean
particles:burst(count: number)
particles:set_compute(enabled: boolean)
particles:burst_gpu(count: number) -> boolean
particles:remove() -> boolean
```

- `emitting`: Paused or running; the saved emitter starts running.
- `rate`: Writes the `particles.rate` field of the component, so the scene keeps the new rate.
- `count`: Particles alive right now, including the ones fading after their owner was destroyed.
- `compute`: True when persistent simulation was requested. Does not require a GPU in a headless game.
- `burst`: Requires a live emitter. Bursts and writes to emitting or rate fail after its owner is gone.
- `set_compute`: Switch modes on the next particle update. Preserves live particles, pending bursts and the random stream.
- `burst_gpu`: Emits once. True selects a vertex-simulated burst; false keeps the current mode or means no births.
- `remove`: Removes the component (and its particles); false when the object has none.

### `Tween` (class)

```luau
tween.active: boolean
tween.finished: boolean
tween:cancel()
```

### `Timeline` (class)

```luau
timeline.active: boolean
timeline.finished: boolean
timeline.paused: boolean
timeline.time: number
timeline.duration: number
timeline:pause()
timeline:resume()
timeline:cancel() -> boolean
```

### `Cutscene` (table)

Create cues for timeline(). Times and optional playback lengths are in game seconds.

```luau
Cutscene.camera(at: number, shot: CameraShot, duration: number?) -> TimelineCue
Cutscene.animation(at: number, actor: Object, clip: string, opts: PlayOptions?, duration: number?) -> TimelineCue
Cutscene.audio(at: number, path: string, opts: SoundOptions?, duration: number?) -> TimelineCue
Cutscene.event(at: number, name: string, ...any) -> TimelineCue
```

- `animation`: Starts from the beginning and plays once by default. Supply a duration when looping.
- `audio`: A duration stops this particular sound, not its bus. Required when looping.

### `tween` (function)

```luau
tween(target: any, goals: { [string]: any }, seconds: number, ease: (Ease | TweenOptions)?) -> Tween
```

### `timeline` (function)

```luau
timeline(cues: { TimelineCue }) -> Timeline
```

### `Ease` (type)

```luau
type Ease = "linear" | "in" | "out" | "in_out" | "smooth" | "in_quad" | "out_quad" | "in_out_quad" | "in_cubic" | "out_cubic" | "in_out_cubic" | "in_sine" | "out_sine" | "in_out_sine" | "in_expo" | "out_expo" | "in_back" | "out_back" | "out_elastic" | "in_bounce" | "out_bounce"
```

### `LodLevel` (type)

```luau
type LodLevel = { number | Mesh }
```

`{distance, mesh}`: from `distance` meters away the object draws `mesh`.

### `TweenOptions` (type)

```luau
type TweenOptions = { ease: Ease?, delay: number?, loop: boolean?, yoyo: boolean?, unscaled: boolean?, done: (() -> ())?, owner: Object?, }
```

- `ease`: `Ease?`
- `delay`: `number?`
- `loop`: `boolean?`
- `yoyo`: `boolean?`
- `unscaled`: `boolean?`
- `done`: `(() -> ())?`
- `owner`: `Object?`

### `TimelineCue` (type)

```luau
type TimelineCue = { at: number?, action: (() -> ())?, target: any?, to: { [string]: any }?, duration: number? }
```

- `at`: `number?`
- `action`: `(() -> ())?`
- `target`: `any?`
- `to`: `{ [string]: any }?`
- `duration`: `number?`

### `CameraShot` (type)

```luau
type CameraShot = { position: vector?, rotation: vector?, fov: number?, look_at: (vector | Object)?, }
```

A camera move, or a cut for zero duration. Choose either a rotation or a live point of interest.

- `position`: `vector?`
- `rotation`: `vector?`
- `fov`: `number?`
- `look_at`: `(vector | Object)?`

### `ParticleSpec` (type)

```luau
type ParticleSpec = { rate: number?, life: (number | { number })?, speed: (number | { number })?, direction: vector?, spread: number?, shape: (number | vector)?, gravity: vector?, drag: number?, size: (number | { number })?, color: any?, spin: (number | { number })?, blend: ("alpha" | "additive")?, texture: (Texture | string)?, grid: { number }?, ["local"]: boolean?, max: number?, duration: number?, seed: number?, }
```

- `rate`: `number?` - Particles per second. Default 20.
- `life`: `(number | { number })?` - Seconds a particle lives: one number or `{ min, max }`. Default 1.
- `speed`: `(number | { number })?` - Speed along `direction` (m/s): one number or `{ min, max }`. Unit: m/s. Default 1.
- `direction`: `vector?` - Object space. Default vec3(0, 1, 0).
- `spread`: `number?` - Half angle of the cone around `direction` (pi = everywhere): degrees in a scene file, radians here. Default 0.4.
- `shape`: `(number | vector)?` - Emit shape: a radius (sphere) or a box size, as a vector. Default a point.
- `gravity`: `vector?` - Added to the velocity every second (m/s2). Default vec3(0, 0, 0).
- `drag`: `number?` - Share of the velocity lost per second. Default 0.
- `size`: `(number | { number })?` - Size at birth and at death (m): one number or `{ birth, death }` (they need not be sorted). Default 0.2.
- `color`: `any?` - Color at birth and at death, `{ from, to }`: exactly two colors (a scene file writes `{ start = ..., end = ... }`); one color fades to transparent. Default white, fading to transparent.
- `spin`: `(number | { number })?` - Angular speed in radians per second. A pair gives a random range. Default 0.
- `blend`: `("alpha" | "additive")?` - Blending with the background. Default "alpha".
- `texture`: `(Texture | string)?` - Texture or image path; a scene file saves the project path. No texture = a generated soft round sprite. Default none.
- `grid`: `{ number }?` - Columns and rows of the texture, `{ columns, rows }` (1 to 64; a scene file writes `{ columns = ..., rows = ... }`): the cells play over the life of a particle. Default { 1, 1 }.
- `["local"]`: `boolean?` - Particles move with the object. Default false.
- `max`: `number?` - Most particles alive (clamped at 20000). Default 1000.
- `duration`: `number?` - Seconds the emitter works; absent = until stopped. Default until stopped.
- `seed`: `number?` - Seed of the random numbers: the same seed makes the same particles every run. Default 0.

### `AnimStates` (type)

```luau
type AnimStates = { [string]: string | { clip: string?, blend: any?, blend2d: any?, speed: number?, loop: boolean? } }
```

- `[string]`: `string | { clip: string?, blend: any?, blend2d: any?, speed: number?, loop: boolean? }`

### `AnimTransition` (type)

```luau
type AnimTransition = { from: string?, to: string, when: (string | { string })?, after: number?, fade: number? }
```

- `from`: `string?`
- `to`: `string`
- `when`: `(string | { string })?`
- `after`: `number?`
- `fade`: `number?`

### `AnimSpec` (type)

```luau
type AnimSpec = { initial: string, states: AnimStates, transitions: { AnimTransition }?, triggers: { string }? }
```

- `initial`: `string`
- `states`: `AnimStates`
- `transitions`: `{ AnimTransition }?`
- `triggers`: `{ string }?`


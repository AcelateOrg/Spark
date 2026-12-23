# Objects

> Spawning, grouping, transforms, tags and finding objects (the camera is on the camera page).

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Objects

```lua
local box = spawn(Mesh.cube(), "orange", { name = "box", position = vec3(0, 0.5, 0) })
local pivot = group({ name = "pivot" })     -- empty object to parent things to
```

- `spawn(mesh, material_or_color_or_texture = white, props?)` -> Object
- `group(props?)` -> empty Object
- props: `name, position, rotation (radians), scale (number or vector), visible, parent, body, light` and the material's `color, data,
  blend, double_sided, cast_shadow, pbr, metallic, roughness, emissive, alpha_cutoff, shader, lod, normal_map, orm_map, emissive_map`
- Without a material the props may be the second argument: `spawn(Mesh.cube(), { position = ... })` (white).
- `find(name)` -> first Object with that name or `nil`; `find_all(name)` -> list; `destroy(obj)` (also destroys children)
- `find_all_tagged(tag)` -> list of the Objects that have the tag (see "Tags")
- What the engine adds by itself (the object that draws the particles of an emitter) is not found by these, not hit by
  `pick`, and not listed by `spark inspect` or test snapshots.

Object fields (read/write): `name`, `position`, `x`, `y`, `z`, `rotation` (euler vector), `scale`, `visible`,
`color`, `material`, `mesh`, `parent` (Object or nil). Read-only: `id`.
Positions/rotations are relative to the parent. `parent == nil` does not mean the object is gone: a root-level object
has no parent. Use `obj:exists()` (or `find`) as the liveness test.

Object methods:

| Method | |
|---|---|
| `obj:rotate_x(a)` / `rotate_y` / `rotate_z` | rotate around own axis (radians) |
| `obj:translate(v)` | position += v |
| `obj:look_at(target)` | target = world vector or Object; turns -Z towards it |
| `obj:place_on(other)` | moves obj vertically so its bottom rests on top of `other` |
| `obj:set_parent(p_or_nil)`, `obj:children()` | |
| `obj:world_position()`, `obj:forward()`, `obj:right()`, `obj:up()` | |
| `obj:bounds()` | world min, max vectors (nil, nil without mesh) |
| `obj:size()` | world-space size vector |
| `obj:distance_to(obj_or_vec)` | |
| `obj:exists()`, `obj:destroy()` | using a destroyed object raises an error |
| `a == b`, `tostring(obj)` | |
| `obj.script`, `obj:attach_script(path, props?)`, `obj:detach_script()` | the object's script, see "Object scripts" |
| `obj.tags`, `obj:has_tag(t)`, `obj:add_tag(t)`, `obj:remove_tag(t)` | labels, see "Tags" |

## Tags

Tags are free labels on an object, saved in scenes (`tags = ["enemy", "flying"]` on a `[[node]]`) and prefabs.

```lua
local boss = find("Boss")
boss:add_tag("enemy")
for _, e in ipairs(find_all_tagged("enemy")) do e.color = "red" end
if boss:has_tag("flying") then ... end
boss.tags = { "enemy", "elite" }     -- replaces; reading `boss.tags` gives a new list (changing it changes nothing)
```

- `obj.tags` (list of strings, read/write; `nil` = none), `obj:has_tag(t)`, `obj:add_tag(t)` (already there: nothing happens),
  `obj:remove_tag(t)` -> whether it was there, `find_all_tagged(t)` -> list in scene order.
- A tag is a non-empty string of at most 64 bytes without control characters; case matters; duplicates are dropped.
- In a prefab instance the instance's `tags` replace the prefab root's tags; for another node of the prefab write
  `"leaf/node.tags" = ["a", "b"]` under `[node.overrides]`. `scene.save` writes the difference by itself.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `spawn` (function)

```luau
spawn(what: Mesh | Model | string, material: (Material | Texture | ColorLike | SpawnProps)?, props: SpawnProps?) -> Object
```

### `group` (function)

```luau
group(props: SpawnProps?) -> Object
```

### `light` (function)

```luau
light(spec: LightSpec?) -> Object
```

Creates a standalone light object; `light()` creates a point light with default settings.

### `find` (function)

```luau
find(name: string) -> Object?
```

### `find_all` (function)

```luau
find_all(name: string) -> { Object }
```

### `find_all_tagged` (function)

```luau
find_all_tagged(tag: string) -> { Object }
```

### `destroy` (function)

```luau
destroy(obj: Object)
```

### `dump_scene` (function)

```luau
dump_scene() -> string
```

### `Object` (class)

```luau
object.id: number
object.x: number
object.y: number
object.z: number
object.quat: Quat
object.material: Material?
object.parent: Object?
object.light: LightRef?
object.text: string?
object.script: string?
object.tags: { string }
object.body: BodyType?
object.name: string
object.visible: boolean
object.position: vector
object.rotation: vector
object.scale: vector
object.mesh: Mesh?
object.lod: { LodLevel }
object.color: Color
object.shader: Shader?
object.data: { x: number, y: number, z: number, w: number }
object.blend: BlendMode
object.double_sided: boolean
object.cast_shadow: boolean
object.pbr: boolean
object.metallic: number
object.roughness: number
object.emissive: Color
object.normal_map: Texture?
object.orm_map: Texture?
object.emissive_map: Texture?
object.alpha_cutoff: number
object.render_layers: number
object.mirror: boolean
object.iridescence: number
object.iridescence_thickness: number
object.iridescence_ior: number
object.anisotropy: number
object.anisotropy_rotation: number
object.height_map: Texture?
object.height_scale: number
object.detail_map: Texture?
object.detail_normal_map: Texture?
object.detail_tiling: number
object.detail_strength: number
object.offset: vector
object.billboard: "none" | "full" | "upright"
object.outline_width: number
object.outline_color: Color
object.outline_through: boolean
object.wind: number
object.mass: number?
object.layer: string?
object.sensor: boolean
object.gravity_scale: number?
object.solver_iterations: number
object.surface: string
object.conveyor: vector
object.one_way: boolean
object.climbable: boolean
object.velocity: vector
object.angular_velocity: vector
object.in_water: number
object.bones: { [string]: { x: number, y: number, rotation: number, length: number, tip_x: number, tip_y: number } }
object.body2d: (BodyType | boolean | Body2dSpec)?
object.velocity2d: vector?
object.angular_velocity2d: number?
object:set_label(opts: { [string]: any })
object:rotate_x(angle: number)
object:rotate_y(angle: number)
object:rotate_z(angle: number)
object:translate(delta: vector)
object:look_at(target: vector | Object)
object:place_on(other: Object)
object:set_parent(parent: Object?)
object:children() -> { Object }
object:world_position() -> vector
object:forward() -> vector
object:right() -> vector
object:up() -> vector
object:bounds() -> (vector?, vector?)
object:size() -> vector
object:distance_to(other: Object | vector) -> number
object:exists() -> boolean
object:has_tag(tag: string) -> boolean
object:add_tag(tag: string)
object:remove_tag(tag: string) -> boolean
object:destroy()
object:find(name: string) -> Object?
object:paint(material: Material | ColorLike)
object:attach_script(path: string, props: { [string]: any }?)
object:detach_script()
object:on(name: string, fn: (...any) -> ...any, opts: ListenerOptions?) -> Listener
object:once(name: string, fn: (...any) -> ...any, opts: ListenerOptions?) -> Listener
object:emit(name: string, ...: any) -> boolean
object:emit_later(name: string, ...: any)
object:after(seconds: number, fn: () -> ()) -> Timer
object:every(seconds: number, fn: (n: number) -> (), times: number?) -> Timer
object:play(clip: string, opts: PlayOptions?)
object:play_layer(name: string, clip: string, opts: { speed: number?, loop: boolean?, weight: number?, additive: boolean?, mask: { string }?, fade: number?, order: number? }?)
object:stop_layer(name: string, fade: number?) -> boolean
object:set_layer_weight(name: string, weight: number, fade: number?) -> boolean
object:morph_weights(node: string, weights: { number }?) -> { number }
object:lips(speech: (Sound | number | "mic")?, opts: LipsOptions?)
object:mouth() -> { aa: number, ee: number, ih: number, oh: number, ou: number, ss: number }?
object:stop(fade: number?)
object:is_playing(clip: string?) -> boolean
object:animation() -> string?
object:animation_time() -> number
object:set_animation_speed(speed: number)
object:particles(spec: ParticleSpec?) -> Particles
object:trail(spec: TrailSpec?) -> Trail
object:attach_skeleton2d(skeleton: Skeleton2d)
object:play_skeleton2d(name: string?)
object:stop_skeleton2d()
object:detach_skeleton2d() -> boolean
object:bone(name: string) -> { x: number, y: number, rotation: number, length: number, tip_x: number, tip_y: number }?
object:animate(spec: AnimSpec)
object:set_param(name: string, value: number | boolean)
object:trigger(name: string)
object:animation_state() -> string?
object:in_animation_state(name: string) -> boolean
object:spring_bones(list: { SpringBonesSpec }?)
object:constrain_bones(list: { BoneConstraintSpec }?)
object:sequence(spec: SequenceSpec?) -> SequencePlayer
object:sound(spec: (string | SoundEmitterSpec)?) -> SoundEmitter
object:blocks(spec: (string | BlocksSpec)?) -> BlockLevel
object:solid(spec: (SolidShape | SolidSpec)?) -> SolidPart
object:root_motion(node: string?, apply: boolean?)
object:root_motion_delta() -> vector
object:motion_warp(target: vector?, seconds: number?)
object:ik(name: string, spec: IkSpec?)
object:full_body_ik(spec: FullBodyIkSpec?)
object:foot_ik(spec: FootIkSpec?)
object:motion_matching(spec: MotionMatchingSpec?)
object:motion_target(velocity: vector, facing: vector?)
object:animations() -> { string }
object:animation_events(clip: string, markers: { { time: number, name: string, payload: ({ [string]: number | string | boolean | vector })? } })
object:add_body(spec: (BodyType | true | BodySpec)?)
object:remove_body()
object:impulse(v: vector)
object:force(v: vector)
object:torque(v: vector)
object:move(delta: vector, opts: { up: vector?, step_height: number?, step_width: number?, snap: number?, max_slope: number?, slide_slope: number?, include_dynamic: boolean?, slide: boolean? }?) -> (vector, boolean)
object:destructible(spec: DestructibleSpec?)
object:shatter(point: (vector | Object | number)?, force: number?) -> boolean
object:add_body2d(spec: (BodyType | true | Body2dSpec)?)
object:remove_body2d()
object:impulse2d(v: vector)
object:force2d(v: vector)
object:torque2d(impulse: number)
object:move2d(delta: vector, opts: { up: vector?, step_height: number?, step_width: number?, snap: number?, max_slope: number?, slide_slope: number?, include_dynamic: boolean?, slide: boolean? }?) -> (vector, boolean)
```

- `x`: shortcuts for position.x / .y / .z
- `quat`: The same turn as a Quat, without the jumps of Euler angles; Euler angles are taken too.
- `parent`: The current parent, or nil for a root. Not a liveness test: use `exists()`.
- `text`: text of a label made by `label(...)`; nil for other objects
- `script`: path of the attached object script (nil = none); assigning a path attaches it, nil detaches it
- `tags`: labels for finding objects (see `find_all_tagged`): reading returns a new list, assigning replaces the tags (nil = none)
- `body`: physics (see "Physics"): `nil` / false removes the body; the scalars (mass, velocity, ...) are generated below
- `name`: Name shown in the hierarchy and used by `find(name)`.
- `visible`: Drawn (children inherit it being off). Default true.
- `position`: Position in meters. Unit: m. Default vec3(0, 0, 0).
- `rotation`: Rotation as Euler angles in radians: (pitch, yaw, roll) = rotation around X, Y, Z, applied Y, then X, then Z. Relative to the parent.
- `scale`: Scale per axis (1 = original size). Default vec3(1, 1, 1).
- `mesh`: The mesh drawn (a runtime handle). Default "runtime:mesh/0".
- `lod`: Level of detail: from each distance on the renderer draws that mesh instead of `mesh`.
- `color`: Base color (multiplied with the texture). Default rgba(1, 1, 1, 1).
- `shader`: Custom surface shader (`nil` = the engine default).
- `data`: Up to four numbers for custom shaders (`object.data` in WGSL). Read the values as `x`, `y`, `z`, `w`, not array indices. Returns a copy with four named fields, initially all zero.
- `blend`: Blending with the background (see `BlendMode`). Default "auto".
- `double_sided`: Draw back faces too (leaves, flags, planes seen from below). Default false.
- `cast_shadow`: Casts a shadow from the sun (`RenderSettings::shadows`). Default true.
- `pbr`: Physically based shading. An explicit `pbr` in a spawn table takes priority over `metallic` and `roughness`. Default false.
- `metallic`: 0 = dielectric (plastic, wood, stone), 1 = metal. Assigning this field clamps it to 0..1 and enables PBR. Range 0 to 1. Default 0.
- `roughness`: 0 = mirror-smooth, 1 = fully rough. Assigning this field clamps it to 0..1 and enables PBR. Range 0 to 1. Default 0.5.
- `emissive`: Light the surface emits by itself, added after lighting (black = none). Works in every mode. Default rgba(0, 0, 0, 1).
- `normal_map`: Tangent-space normal map (OpenGL convention: green points along +V). Works with and without `pbr`.
- `orm_map`: Packed surface data (used when `pbr` is on): R = ambient occlusion, G = roughness, B = metallic; each is multiplied with `roughness` / `metallic`. Like the normal map it holds data, not colors.
- `emissive_map`: Where the surface emits light: multiplied with `emissive` (so set `emissive` too, usually white). Colors.
- `alpha_cutoff`: Opaque surfaces: pixels with less alpha are cut out (leaves, fences). Blended surfaces ignore it. Range 0 to 1. Default 0.3.
- `render_layers`: Render layers the object is on, one bit each (`MAX_RENDER_LAYERS` of them): a camera draws, a light lights and a decal marks only objects that share a layer with it. Default 1048575.
- `mirror`: A flat surface that shows the scene exactly: a mirror, a polished floor, still water. The scene is drawn once more for it (see `RenderSettings::mirrors`). Only on flat meshes with a low roughness, when `pbr` is on. Default false.
- `iridescence`: A thin film over the surface whose reflection changes color with the angle: soap bubbles, petrol on water, beetles, tempered steel. 0 = none, 1 = full. Used when `pbr` is on. Range 0 to 1. Default 0.
- `iridescence_thickness`: Thickness of that film in nanometres. It sets the colors: 100 to 300 pale gold and blue, 300 to 600 vivid, above 1000 pink and green bands. Range 0 to 2000. Default 400.
- `iridescence_ior`: Index of refraction of that film (1.33 = water and soap, 1.5 = oil and lacquer). Range 1 to 3. Default 1.33.
- `anisotropy`: Stretches highlights along one direction of the surface: brushed metal, hair, a vinyl record. -1..1, 0 = round highlights; positive stretches them along the texture's U, negative along V. Used when `pbr` is on. Range -1 to 1. Default 0.
- `anisotropy_rotation`: Turns the stretch direction counter-clockwise from the texture's U, radians.
- `height_map`: Relief of the surface (R, 1 = on the surface, 0 = deepest): bricks and cobbles that hide each other when seen from the side, without more triangles. Its depth is `Self::height_scale`.
- `height_scale`: Depth of the height map as a share of one texture repeat (0.05 = a 5 cm deep joint on a 1 m tile). Range 0 to 0.5. Default 0.05.
- `detail_map`: Fine color repeated `Self::detail_tiling` times over the surface, for what the base texture is too coarse to show up close. Middle gray changes nothing, darker darkens, brighter brightens.
- `detail_normal_map`: Fine relief (a tangent-space normal map) at the same scale, added to the normal map.
- `detail_tiling`: Repeats of the detail maps over one repeat of the base texture. Range 0.01 to 1000. Default 8.
- `detail_strength`: Strength of both detail maps, 0..1. Range 0 to 1. Default 1.
- `offset`: Shifts the texture, in repeats: scrolling water, a frame of a sprite sheet. Only the part after the point counts. Default vec3(0, 0, 0).
- `billboard`: The object turns to the camera by itself. Default "none".
- `outline_width`: Width of the line around the object, in pixels of a 1080 pixels high screen (0 = no outline). Range 0 to 32. Default 0.
- `outline_color`: Color of the outline. Default rgba(1, 0.8, 0.2, 1).
- `outline_through`: The outline shows through whatever stands in front of the object. Default false.
- `wind`: How much the wind of the scene bends the object: 0 = not at all, 1 = like grass. It bends more towards the top. Range 0 to 4. Default 0.
- `mass`: Explicit mass in kg. Assigning `nil` lets the physics engine compute it from the volume (density 1). Greater than 0. Reads `nil` without a 3D body or when mass is automatic.
- `layer`: Collision layer: any name (`"player"`, `"debris"`), empty = `"default"`. Layers collide unless `Physics::set_layers_collide` says otherwise; queries can look at some layers only. At most 32 names. Reads `nil` without a 3D body.
- `sensor`: Sensors detect overlaps (collision events) but don't push anything. Default false.
- `gravity_scale`: Multiplier of the world gravity for this body (0 = floats, negative = rises). Default 1. Reads `nil` without a 3D body.
- `solver_iterations`: Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the bottom of a tall stack stays firm without making the whole world more expensive. Range 0 to 64. Default 0.
- `surface`: What it is made of: a name from `surfaces.toml`. Its friction, bounce and density replace the ones here.
- `conveyor`: Speed of the surface, in the space of the object: a conveyor belt or an escalator. The body itself stays. Unit: m/s. Default vec3(0, 0, 0).
- `one_way`: Things pass through from below and land on top (along the object's up). Default false.
- `climbable`: Characters climb it: a ladder, a net, ivy. It may be a sensor. Default false.
- `velocity`: World-space velocity (m/s). Written back by the simulation; set it to change it. Unit: m/s. Default vec3(0, 0, 0).
- `angular_velocity`: World-space angular velocity (rad/s). Unit: rad/s. Default vec3(0, 0, 0).
- `in_water`: Share of the collider below a water surface (0 = dry, 1 = fully under). Written by the simulation. Range 0 to 1. Default 0.
- `bones`: World-space bones of the attached 2D skeleton, by bone name (`{}` when none is attached).
- `body2d`: Reads the XY body type or nil. Assign a spec to replace it, false/nil to remove it.
- `velocity2d`: World XY velocity; only dynamic bodies accept writes.
- `set_label`: changes how a label looks: any key of LabelOptions, and `text`
- `add_tag`: Adds a tag (nothing happens when it is already there). Tags are non-empty strings of at most 64 bytes.
- `remove_tag`: Returns whether the object had the tag.
- `attach_script`: object scripts (see "Object scripts"): `props` override the defaults the script declares
- `on`: events and timers owned by the object
- `play`: animation (glTF models)
- `stop_layer`: fade = seconds to fade out before the layer is removed (default 0, at once)
- `set_layer_weight`: moves a playing layer's weight (0..1) over `fade` seconds; false when the object has no such layer
- `lips`: The mouth follows a sound, the voice of a player (0 = one's own with `voice.echo`) or the microphone ("mic"); nil closes it. An error when the model has neither morph targets with known names nor a `jaw`.
- `mouth`: How much of each shape the mouth has now, 0..1; nil when it does not speak.
- `particles`: With a spec: gives the object an emitter, or replaces the one it has; the emitter is a component, so it is saved with the scene and `particles.rate` and the other paths edit it. Without a spec: the emitter the object already has, including a saved one (an error when it has none).
- `trail`: With a spec: gives the object a trail, or replaces the one it has; the trail is a component and its look is saved with the scene. Without a spec: the trail the object already has (an error when it has none).
- `attach_skeleton2d`: Attaches a 2D skeleton (Skeleton2d.load) to this object; it follows the object's x, y and Z rotation.
- `play_skeleton2d`: Plays an animation by name from the start; nil returns to the rest pose.
- `stop_skeleton2d`: Stops the animation and holds the rest pose; the skeleton stays attached.
- `detach_skeleton2d`: Removes the skeleton from the object; true when it had one.
- `bone`: One bone by name (same fields as `obj.bones[name]`), or nil.
- `animation_state`: The innermost state that plays.
- `in_animation_state`: True for the state that plays and for every group it is in.
- `spring_bones`: Bones that swing after the body; replaces the list, nil removes it.
- `constrain_bones`: Bones that follow other bones or objects, solved in the order of the list; nil removes them.
- `sequence`: With a spec: gives the object a sequence, or replaces it; it is a component, so the scene keeps it. Without one: the player of the sequence it has (an error when it has none). `obj:on("sequence_finished", fn)` tells when it ends.
- `sound`: With a path, the name of a sound or a table: gives the object a sound, or replaces it. Without: the one it has.
- `blocks`: With the path of a palette or a table: gives the object a level of pieces, or replaces it. Without: the one it has.
- `solid`: With a shape or a table: makes the object a solid, or replaces it. Without: the one it has.
- `motion_warp`: guide horizontal root motion to a world-space target over a positive duration; nil cancels
- `full_body_ik`: solve several world-space goals on one skeleton after limb IK; nil releases them
- `foot_ik`: plants the feet on uneven ground every frame after the clips; nil removes it
- `motion_matching`: builds a motion matching database from clips (nil stops matching); obj:motion_target steers it every frame
- `motion_target`: desired world-space velocity (m/s) and the direction to face at the end of the trajectory (nil keeps it)
- `animation_events`: Events are delivered to obj:on("animation_event", fn) after animation advances, as fn(name: string, clip: string, time: number, payload: { [string]: number | string | boolean | vector }). A marker may carry values in its payload: the listener gets them by name, and an empty table when the marker carries none.
- `add_body`: physics Omit the spec or pass `true` for a dynamic body. To remove a body, call `remove_body()`.
- `move`: Distances are world units, slopes are radians; step_height = 0 or snap = 0 disables that behavior.
- `destructible`: Pre-fractures the object from its current local bounds; the chunks are a deterministic Voronoi split.
- `shatter`: Breaks the object when `force` is above its strength and returns whether it broke now. `point` is the world-space hit point (default: the object's position), or pass the force alone as `obj:shatter(force)`. Delivered to `obj:on("broken", fn)` as a table `{ point = vector, force = number }`.
- `torque2d`: Angular impulse about Z.
- `move2d`: Moves a solid kinematic XY body and returns the actual world delta and grounded state. Call in fixed_update.

### `SpawnProps` (type)

```luau
type SpawnProps = { name: string?, visible: boolean?, position: vector?, rotation: vector?, scale: (number | vector)?, color: ColorLike?, data: (number | vector | { number } | { x: number, y: number, z: number, w: number })?, blend: BlendMode?, double_sided: boolean?, cast_shadow: boolean?, pbr: boolean?, metallic: number?, roughness: number?, emissive: ColorLike?, alpha_cutoff: number?, render_layers: number?, mirror: boolean?, iridescence: number?, iridescence_thickness: number?, iridescence_ior: number?, anisotropy: number?, anisotropy_rotation: number?, height_scale: number?, detail_tiling: number?, detail_strength: number?, offset: vector?, billboard: ("none" | "full" | "upright")?, outline_width: number?, outline_color: ColorLike?, outline_through: boolean?, wind: number?, parent: Object?, body: (BodyType | true | BodySpec)?, body2d: (BodyType | true | Body2dSpec)?, light: (true | "point" | "spot" | "rect" | LightOptions)?, shader: Shader?, normal_map: (Texture | string | false)?, orm_map: (Texture | string | false)?, emissive_map: (Texture | string | false)?, height_map: (Texture | string | false)?, detail_map: (Texture | string | false)?, detail_normal_map: (Texture | string | false)?, node: string?, lod: { LodLevel }?, }
```

- `name`: `string?` - Name shown in the hierarchy and used by `find(name)`.
- `visible`: `boolean?` - Drawn (children inherit it being off). Default true.
- `position`: `vector?` - Position in meters. Unit: m. Default vec3(0, 0, 0).
- `rotation`: `vector?` - Rotation as Euler angles in radians: (pitch, yaw, roll) = rotation around X, Y, Z, applied Y, then X, then Z. Relative to the parent.
- `scale`: `(number | vector)?` - Scale per axis (1 = original size). Default vec3(1, 1, 1).
- `color`: `ColorLike?` - Base color (multiplied with the texture). Default rgba(1, 1, 1, 1).
- `data`: `(number | vector | { number } | { x: number, y: number, z: number, w: number })?` - Up to four numbers for custom shaders (`object.data` in WGSL). Read the values as `x`, `y`, `z`, `w`, not array indices. Default {0, 0, 0, 0}.
- `blend`: `BlendMode?` - Blending with the background (see `BlendMode`). Default "auto".
- `double_sided`: `boolean?` - Draw back faces too (leaves, flags, planes seen from below). Default false.
- `cast_shadow`: `boolean?` - Casts a shadow from the sun (`RenderSettings::shadows`). Default true.
- `pbr`: `boolean?` - Physically based shading. An explicit `pbr` in a spawn table takes priority over `metallic` and `roughness`. Default false.
- `metallic`: `number?` - 0 = dielectric (plastic, wood, stone), 1 = metal. Assigning this field clamps it to 0..1 and enables PBR. Range 0 to 1. Default 0.
- `roughness`: `number?` - 0 = mirror-smooth, 1 = fully rough. Assigning this field clamps it to 0..1 and enables PBR. Range 0 to 1. Default 0.5.
- `emissive`: `ColorLike?` - Light the surface emits by itself, added after lighting (black = none). Works in every mode. Default rgba(0, 0, 0, 1).
- `alpha_cutoff`: `number?` - Opaque surfaces: pixels with less alpha are cut out (leaves, fences). Blended surfaces ignore it. Range 0 to 1. Default 0.3.
- `render_layers`: `number?` - Render layers the object is on, one bit each (`MAX_RENDER_LAYERS` of them): a camera draws, a light lights and a decal marks only objects that share a layer with it. Default 1048575.
- `mirror`: `boolean?` - A flat surface that shows the scene exactly: a mirror, a polished floor, still water. The scene is drawn once more for it (see `RenderSettings::mirrors`). Only on flat meshes with a low roughness, when `pbr` is on. Default false.
- `iridescence`: `number?` - A thin film over the surface whose reflection changes color with the angle: soap bubbles, petrol on water, beetles, tempered steel. 0 = none, 1 = full. Used when `pbr` is on. Range 0 to 1. Default 0.
- `iridescence_thickness`: `number?` - Thickness of that film in nanometres. It sets the colors: 100 to 300 pale gold and blue, 300 to 600 vivid, above 1000 pink and green bands. Range 0 to 2000. Default 400.
- `iridescence_ior`: `number?` - Index of refraction of that film (1.33 = water and soap, 1.5 = oil and lacquer). Range 1 to 3. Default 1.33.
- `anisotropy`: `number?` - Stretches highlights along one direction of the surface: brushed metal, hair, a vinyl record. -1..1, 0 = round highlights; positive stretches them along the texture's U, negative along V. Used when `pbr` is on. Range -1 to 1. Default 0.
- `anisotropy_rotation`: `number?` - Turns the stretch direction counter-clockwise from the texture's U, radians.
- `height_scale`: `number?` - Depth of the height map as a share of one texture repeat (0.05 = a 5 cm deep joint on a 1 m tile). Range 0 to 0.5. Default 0.05.
- `detail_tiling`: `number?` - Repeats of the detail maps over one repeat of the base texture. Range 0.01 to 1000. Default 8.
- `detail_strength`: `number?` - Strength of both detail maps, 0..1. Range 0 to 1. Default 1.
- `offset`: `vector?` - Shifts the texture, in repeats: scrolling water, a frame of a sprite sheet. Only the part after the point counts. Default vec3(0, 0, 0).
- `billboard`: `("none" | "full" | "upright")?` - The object turns to the camera by itself. Default "none".
- `outline_width`: `number?` - Width of the line around the object, in pixels of a 1080 pixels high screen (0 = no outline). Range 0 to 32. Default 0.
- `outline_color`: `ColorLike?` - Color of the outline. Default rgba(1, 0.8, 0.2, 1).
- `outline_through`: `boolean?` - The outline shows through whatever stands in front of the object. Default false.
- `wind`: `number?` - How much the wind of the scene bends the object: 0 = not at all, 1 = like grass. It bends more towards the top. Range 0 to 4. Default 0.
- `parent`: `Object?` - Parent object; position, rotation and scale are then relative to it.
- `body`: `(BodyType | true | BodySpec)?` - Adds a rigid body: a type name, `true` (dynamic) or a spec table.
- `body2d`: `(BodyType | true | Body2dSpec)?` - Adds an XY rigid body. Cannot be used together with `body`.
- `light`: `(true | "point" | "spot" | "rect" | LightOptions)?` - Adds a point (`true`), spot or rect light. Set position, rotation, parent and name on the object, not inside `light`.
- `shader`: `Shader?` - Custom surface shader.
- `normal_map`: `(Texture | string | false)?` - Normal map: a texture or an image path; `false` removes it.
- `orm_map`: `(Texture | string | false)?` - Occlusion / roughness / metallic map: a texture or an image path; `false` removes it.
- `emissive_map`: `(Texture | string | false)?` - Where the surface glows (times `emissive`): a texture or an image path; `false` removes it.
- `height_map`: `(Texture | string | false)?` - Relief (parallax): a grey image, white = high; `false` removes it.
- `detail_map`: `(Texture | string | false)?` - Fine color for close-ups, repeated `detail_tiling` times; `false` removes it.
- `detail_normal_map`: `(Texture | string | false)?` - Fine relief for close-ups, repeated `detail_tiling` times; `false` removes it.
- `node`: `string?` - spawn(model, { node = "name" }): only that node of a model (and its children), moved to the origin in X / Z
- `lod`: `{ LodLevel }?` - Level-of-detail meshes: `{ distance, mesh }` pairs.


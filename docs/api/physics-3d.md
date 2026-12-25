# 3D physics

> Rigid bodies, colliders, joints, raycasts, queries and layers.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Physics

rapier 3D, stepped in `fixed_update` (1/60). Y up, meters, default gravity `(0, -9.81, 0)`.

```lua
local ground = spawn(Mesh.plane(40), "gray", { body = "static" })
local box = spawn(Mesh.cube(), "orange", { position = vec3(0, 4, 0), body = "dynamic" })
box:on("collision", function(other, info) if info.speed > 3 then sound.play("sounds/thud.wav") end end)
```

**Mass.** Without `mass`, a body weighs its collider volume × density 1 (1 kg/m³): a 1 m cube is 1 kg, a sphere of
radius 0.5 m about 0.5 kg and radius 0.25 m about 0.07 kg. Everything is light: a fast body mostly bounces off a bigger
one. A ball needs several times the mass of what it should move: `mass = 8` on a 0.5 m-radius ball shoves a 1 m box
(1 kg), while the default 0.5 kg barely moves it. Set `mass` explicitly whenever a collision has to transfer momentum.

- `body = "dynamic" | "static" | "kinematic" | true` (dynamic), or a table:
  `{ type, shape, size, radius, height, colliders, mass, friction, bounciness, layer, sensor, lock_rotation, gravity_scale, damping, angular_damping, ccd, solver_iterations, surface, conveyor, one_way, climbable, zone, velocity, angular_velocity }`
- `shape`: `auto` (default, fitted to the mesh), `box` (`size`), `sphere` (`radius`), `capsule` (`radius`, `height`), `cylinder`,
  `convex` (the mesh cut into at most `pieces = 16` convex parts: a dynamic bowl holds things, a table has room below it).
  `auto` on a dynamic custom mesh, model or solid is one hull around everything, without holes
- dynamic = simulated; static = never moves; kinematic = moved by your code (`obj.position`, `obj.y += ...`), pushes dynamic bodies
- Object fields: `body` (type name or nil; set to a type/table/nil), `velocity`, `angular_velocity`, `mass`, `gravity_scale`, `sensor`, `layer`
  Without a 3D body, `obj.mass`, `obj.gravity_scale` and `obj.layer` are `nil`. Even with a body, `obj.mass` reads as
  `nil` when mass is computed automatically; it reports the explicit override, not the simulated mass.
- Object methods: `obj:add_body(spec?)`, `obj:remove_body()`, `obj:impulse(v)` (instant), `obj:force(v)` (this step), `obj:torque(v)`
  Omit the spec or pass `true` for a dynamic body. Use `obj:remove_body()` to remove it, not `obj:add_body(false)`.
- Setting `obj.position` on a body teleports it.
- Character controller: `local moved, grounded = obj:move(delta, opts)` moves an object with a kinematic body by `delta`
  (world space, this frame - multiply by `dt`), sliding along walls, climbing steps up to 0.35 m and slopes up to 50 degrees,
  snapping down to the ground. `grounded` = standing on something afterwards. Gravity is up to you:
  `opts` accepts `up` (vector), `step_height`, `step_width`, `snap` (world units), `max_slope` and `slide_slope` (radians),
  and `slide` / `include_dynamic` (booleans). Set `step_height` or `snap` to 0 to disable that behavior.
  ```lua
  hero:add_body({ type = "kinematic", shape = "capsule", radius = 0.3, height = 1.8 })
  function update(dt)
      vy = if grounded then (input.pressed("space") and 5 or -1) else vy - 9.81 * dt
      _, grounded = hero:move((wish * 4 + vec3(0, vy, 0)) * dt)
  end
  ```
- Events: `obj:on("collision", fn(other, info))`, `obj:on("collision_end", fn(other, info))`, global `on("collision", fn(a, b, info))`.
  `info.speed` is the magnitude of the relative linear velocity (m/s) before the contact solver, including this
  step's impulses and kinematic motion. It is zero on `collision_end`. `info.sensor` is true for sensors, which
  detect overlap without pushing.
- `raycast(origin, dir, max=1000, opts?)` (`max`: a finite number, 0 or more) -> `nil` or `{ object, point, normal, distance, surface }` (hits physics colliders only)
- Query options (`raycast`, `physics.raycast_all`, `physics.overlap`, `physics.sweep`): `ignore = obj`,
  `layers = "enemy"` or a list (only those), `sensors = true` (sensors too; skipped otherwise), `one_way = false` (without
  the platforms that are open from below)
- `physics.raycast_all(origin, dir, max=1000, opts?)` -> every hit, nearest first
- `physics.overlap(shape, position, opts?)` -> the objects touching a shape; `physics.sweep(shape, position, dir, max=1000, opts?)`
  -> the first hit of a moving shape (or nil). `shape`: a number (sphere radius), a vector (box size) or
  `{ shape = "capsule", radius = 0.3, height = 1.8 }`; `opts.rotation` = Euler angles (radians).
- Layers: `body = { layer = "player" }` / `obj.layer` (default `"default"`, at most 32 names). Everything collides until
  `physics.layers_collide("player", "debris", false)`; without the third argument it returns whether they collide.
- Queries synchronize colliders with the scene so they see new and destroyed bodies immediately. Existing kinematic
  bodies reach their target transforms during the physics step.
- Joints: `physics.joint(a, b, { type, anchor, axis, ... })` connects two objects with bodies:
  `fixed` (default), `ball`, `hinge` / `slider` (`axis` in world space, default up; `limits = { min, max }` in radians / meters,
  the older positional `{ -1, 1 }` still parses and any other key is an error;
  `motor = { speed, force = 100 }`), `rope` (`length`), `spring` (`length`, `stiffness` 50, `damping` 2). `anchor` (world point
  or object) defaults to `b`; `rope` / `spring` connect the centers and default to the present distance. `collide = true` lets the
  two still touch. `multibody = true` solves the pair as one articulation, so a chain stays together under load; `softness` (0..1,
  0 rigid) makes the constraint springy. An option of another type is an error (`limits` on a ball, `length` on a hinge). Returns a Joint: `j:set_motor(speed, force?)` (nil = off), `j:remove()`, `j.alive`. A joint goes
  away with either object; `j.alive` is false once one is destroyed. Joints are made by code, not saved in scenes.
- Ragdolls: `physics.ragdoll(model, opts?)` turns a skinned model's bones into bodies joined by cone joints and freezes
  its clips. `model` must be a skinned model file, not a code-made mesh. `opts` also takes `limits = { spine = { swing = 0.4, twist = 0.2 } }` (radians; bones you do not name use
  defaults chosen by their name). Bodies start with the last two poses' velocity. The returned Ragdoll
  has `root`, `bodies`, `joints` and `settled`. `rag:drive(strength)` powers the joints back to rest (`0` limp, `1` full):
  the doll stiffens toward the pose but does not stand up by itself. `rag:recover(seconds)` removes the bodies and
  joints (so `rag.bodies` and `rag.joints` become empty; the bone objects stay under the model) and blends the bones
  back to the animation pose, then the clips resume. Both error once recovery starts.
- `pick(origin, dir, max=1000, { ignore = obj })` -> same result, but tests the **rendered triangles**
  of every visible mesh object - no bodies needed. Use it for interaction and mouse picking:
  `pick(camera.position, camera:forward(), 2.5)`. `ignore` skips an object and all its
  children. `hit.object` is the exact mesh hit - walk `obj.parent` up to find your interactive root.
- `physics.gravity` (vector, read/write), `physics.enabled` (pause simulation)
- Errors on unknown body types, shapes or keys, and on `impulse`/`velocity` for objects without a body.
- Kinematic bodies reject writes to `velocity` and `angular_velocity`; change the transform or use `obj:move`. A
  dynamic body moved by position on consecutive frames warns once: use velocity or forces to let contacts affect motion.
- Querying an unknown layer is an error that lists the known layers.

### Belts, platforms, surfaces

```lua
spawn(Mesh.box(8, 0.3, 2), "gray", { body = { type = "static", conveyor = vec3(2, 0, 0) } })   -- carries things along x
spawn(Mesh.box(4, 0.2, 4), "gray", { body = { type = "static", one_way = true } })              -- jump up through it
spawn(Mesh.box(9, 0.2, 9), "white", { body = { type = "static", surface = "ice" } })

physics.surface("mud", { friction = 1.4, step = "sounds/mud.ogg" })
local hit = raycast(camera.position, camera:forward(), 100)
if hit and hit.surface then sound.play(physics.surface(hit.surface).hit) end
```

- `conveyor` is the speed of the surface in the space of the object; the body itself stays. Characters ride it too.
- `one_way` lets things through from below, along the up of the object. A character falls through after `walker:drop()`.
- `surface` names what a body is made of. Surfaces are tables of `surfaces.toml` in the folder of the game, or made with
  `physics.surface(name, spec)`. `friction`, `bounciness` and `density` (kg per cubic metre, for bodies without a `mass`)
  replace those of the body; all other keys are yours. Layers of a terrain have a `surface` as well, and a hit tells the
  one of the strongest layer at its point.

```toml
# surfaces.toml
[ice]
friction = 0.02
density = 900
hit = "sounds/ice.ogg"
```

### Gravity and wind zones

A `zone` changes how bodies move inside the collider, which is usually a sensor:

```lua
local planet = { type = "static", shape = "sphere", radius = 60, sensor = true, zone = { gravity = { type = "point", strength = 9 } } }
local lift = { type = "static", shape = "box", size = vec3(3, 12, 3), sensor = true, zone = { gravity = vec3(0, 4, 0), damping = 0.5 } }
local gale = { type = "static", shape = "box", size = vec3(40, 10, 40), sensor = true, zone = { wind = vec3(12, 0, 0), grip = 0.8 } }
```

- `gravity`: a vector in the space of the object, or `{ type = "point", strength, radius }` towards its middle; beyond
  `radius` it falls with the square of the distance. Without it the gravity of the world stays. Where zones overlap, the
  one with the highest `priority` decides.
- `wind` in m/s with `grip` per second (1 = bodies reach most of its speed in a second); the winds of zones add up.
  `damping` slows bodies down, per second.
- `physics.gravity_at(point)` tells the gravity somewhere. Character controllers follow it; `obj:move` does not.

### Joints that break, and joints axis by axis

```lua
local rope = physics.joint(hook, crate, { type = "ball", break_force = 5000 })
crate:on("joint_broken", function(other, force) sound.play("sounds/snap.wav") end)

local suspension = physics.joint(car, wheel, { type = "axes", axes = {
    y = { limits = { -0.2, 0.2 }, position = 0, stiffness = 30000, damping = 2500 },
    rx = "free",
} })
suspension:set_axis("y", { limits = { -0.2, 0.2 }, position = 0.1, stiffness = 30000, damping = 2500 })
```

- `break_force` (N) and `break_torque` (N m) tear a joint that has to hold more. Both objects get `joint_broken` with the
  other one and the force; the global event gets both objects and the force. Such a joint is never a `multibody`.
- `type = "axes"` describes a joint by its six axes, in the directions of the world when it is made (`axis` turns x):
  `"free"`, `"locked"` (what is left out), limits `{ min, max }`, or a table with `limits` and a drive. A drive needs
  `stiffness` to reach a `position` and `damping` to keep a `speed`; `force` is the most it can do.

### Compound colliders

Give one body a list of primitives to leave gaps or offset the collision shape from its origin:

```lua
local arch = group({ body = { type = "static", colliders = {
    { shape = "box", size = vec3(0.5, 3, 1), position = vec3(-1, 1.5, 0) },
    { shape = "box", size = vec3(0.5, 3, 1), position = vec3(1, 1.5, 0) },
    { shape = "box", size = vec3(2.5, 0.5, 1), position = vec3(0, 3.25, 0) },
} } })
```

- `colliders` is a dense array. An empty list uses the single body `shape`. In a part, the default shape is a unit
  box; `auto` means a ball of radius 0.5, without looking at the object's mesh.
- Each part accepts the dimensions of its shape, an optional local `position` in meters, and local `rotation` in
  radians (pitch, yaw, roll). An object's full hierarchy transforms the parts, including nonuniform and mirrored
  scale. Curved shapes that cannot use a rigid primitive under that transform are approximated by convex hulls.
- All parts have one layer, friction, bounciness and sensor flag. `mass` applies to the whole body; without it the
  parts contribute mass by volume, counting any overlap in each part. Queries and collision events identify the
  body object once, not the individual parts. Reassign the body spec to change the list.
- Compound bodies work with `obj:move`, joints and [scene files](../SCENE_FORMAT.md#compound-bodies).

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `physics` (table)

```luau
physics.gravity: vector
physics.enabled: boolean
physics.gravity_at(point: vector | Object) -> vector
physics.surface(name: string, spec: SurfaceSpec?) -> SurfaceSpec?
physics.layers_collide(a: string, b: string, collide: boolean?) -> boolean
physics.raycast_all(origin: vector | Object, dir: vector, max: number?, opts: QueryOptions?) -> { Hit }
physics.overlap(shape: QueryShape, position: vector | Object, opts: ShapeQueryOptions?) -> { Object }
physics.sweep(shape: QueryShape, position: vector | Object, dir: vector, max: number?, opts: ShapeQueryOptions?) -> Hit?
physics.joint(a: Object, b: Object, opts: JointOptions?) -> Joint
physics.rope(a: vector | Object, b: vector | Object, opts: RopeOptions?) -> Rope
physics.ragdoll(model: Object, opts: RagdollOptions?) -> Ragdoll
physics.character(obj: Object, opts: CharacterOptions?) -> Character
physics.water(spec: WaterSpec) -> Water
```

- `gravity_at`: Gravity at a point, with the zones there.
- `surface`: Reads a surface (nil when there is none), or makes or changes it.

### `raycast` (function)

```luau
raycast(origin: vector, dir: vector, max: number?, opts: QueryOptions?) -> Hit?
```

### `pick` (function)

```luau
pick(origin: vector, dir: vector, max: number?, opts: { ignore: Object? }?) -> Hit?
```

### `BodyType` (type)

```luau
type BodyType = "dynamic" | "static" | "kinematic"
```

### `ColliderPart` (type)

```luau
type ColliderPart = { shape: ("auto" | "box" | "sphere" | "capsule" | "cylinder" | "convex")?, size: (number | vector)?, radius: number?, height: number?, pieces: number?, position: vector?, rotation: vector?, }
```

- `shape`: `("auto" | "box" | "sphere" | "capsule" | "cylinder" | "convex")?` - Primitive shape of this part. `auto` and `convex` are a ball of radius 0.5, independent of the object's mesh. Default "box".
- `size`: `(number | vector)?` - Full size (width, height, depth). Default vec3(1, 1, 1). Used by "box".
- `radius`: `number?` - Radius. Greater than 0. Default 0.5. Used by "sphere", "capsule", "cylinder".
- `height`: `number?` - "capsule": Total height including the caps. Greater than 0. Default 2. "cylinder": Height. Greater than 0. Default 1.
- `pieces`: `number?` - Most pieces; 1 = one hull around everything. Range 1 to 64. Default 16. Used by "convex".
- `position`: `vector?` - Offset from the body origin before the object's scale is applied. Unit: m. Default vec3(0, 0, 0).
- `rotation`: `vector?` - Local pitch, yaw and roll relative to the body. Scene files use degrees; Luau uses radians.

### `BodySpec` (type)

```luau
type BodySpec = { type: BodyType?, shape: ("auto" | "box" | "sphere" | "capsule" | "cylinder" | "convex")?, size: (number | vector)?, radius: number?, height: number?, pieces: number?, colliders: { ColliderPart }?, mass: number?, friction: number?, bounciness: number?, layer: string?, sensor: boolean?, lock_rotation: boolean?, gravity_scale: number?, damping: number?, angular_damping: number?, ccd: boolean?, solver_iterations: number?, surface: string?, conveyor: vector?, one_way: boolean?, climbable: boolean?, zone: ForceZone?, velocity: vector?, angular_velocity: vector?, }
```

- `type`: `BodyType?` - How the body moves. Default "dynamic".
- `shape`: `("auto" | "box" | "sphere" | "capsule" | "cylinder" | "convex")?` - Collision shape in the object's local space. Default "auto".
- `size`: `(number | vector)?` - Full size (width, height, depth). Default vec3(1, 1, 1). Used by "box".
- `radius`: `number?` - Radius. Greater than 0. Default 0.5. Used by "sphere", "capsule", "cylinder".
- `height`: `number?` - "capsule": Total height including the caps. Greater than 0. Default 2. "cylinder": Height. Greater than 0. Default 1.
- `pieces`: `number?` - Most pieces; 1 = one hull around everything. Range 1 to 64. Default 16. Used by "convex".
- `colliders`: `{ ColliderPart }?` - A nonempty list replaces `shape` with one compound collider. Parts share the body's material, layer and sensor flag.
- `mass`: `number?` - Explicit mass in kg. Assigning `nil` lets the physics engine compute it from the volume (density 1). Greater than 0.
- `friction`: `number?` - Surface friction (0 = ice). At least 0. Default 0.5.
- `bounciness`: `number?` - 0 = no bounce, 1 = perfectly elastic. Default 0.
- `layer`: `string?` - Collision layer: any name (`"player"`, `"debris"`), empty = `"default"`. Layers collide unless `Physics::set_layers_collide` says otherwise; queries can look at some layers only. At most 32 names.
- `sensor`: `boolean?` - Sensors detect overlaps (collision events) but don't push anything. Default false.
- `lock_rotation`: `boolean?` - Keeps the body upright (characters). Default false.
- `gravity_scale`: `number?` - Multiplier of the world gravity for this body (0 = floats, negative = rises). Default 1.
- `damping`: `number?` - Slows the linear velocity down over time. Default 0.
- `angular_damping`: `number?` - Slows the rotation down over time. Default 0.05.
- `ccd`: `boolean?` - Continuous collision detection for fast objects (bullets). Default false.
- `solver_iterations`: `number?` - Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the bottom of a tall stack stays firm without making the whole world more expensive. Range 0 to 64. Default 0.
- `surface`: `string?` - What it is made of: a name from `surfaces.toml`. Its friction, bounce and density replace the ones here.
- `conveyor`: `vector?` - Speed of the surface, in the space of the object: a conveyor belt or an escalator. The body itself stays. Unit: m/s. Default vec3(0, 0, 0).
- `one_way`: `boolean?` - Things pass through from below and land on top (along the object's up). Default false.
- `climbable`: `boolean?` - Characters climb it: a ladder, a net, ivy. It may be a sensor. Default false.
- `zone`: `ForceZone?` - Gravity and wind inside the collider.
- `velocity`: `vector?` - World-space velocity (m/s). Written back by the simulation; set it to change it. Unit: m/s. Default vec3(0, 0, 0).
- `angular_velocity`: `vector?` - World-space angular velocity (rad/s). Unit: rad/s. Default vec3(0, 0, 0).

### `Hit` (type)

```luau
type Hit = { object: Object, point: vector, normal: vector, distance: number, surface: string? }
```

`surface` = what it is made of there: the name on the body, or the layer of the terrain.

- `object`: `Object`
- `point`: `vector`
- `normal`: `vector`
- `distance`: `number`
- `surface`: `string?`

### `CollisionInfo` (type)

```luau
type CollisionInfo = { speed: number, sensor: boolean }
```

- `speed`: `number`
- `sensor`: `boolean`

### `SurfaceSpec` (type)

```luau
type SurfaceSpec = { friction: number?, bounciness: number?, density: number?, [string]: any, }
```

What things are made of. Keys the engine does not know are kept for the game.

- `friction`: `number?` - Instead of the friction of the body.
- `bounciness`: `number?` - Instead of the bounciness of the body.
- `density`: `number?` - kg per cubic metre, for bodies without a mass.
- `[string]`: `any`

### `JointAxis` (type)

```luau
type JointAxis = "locked" | "free" | { number } | { limits: ("free" | { number })?, position: number?, speed: number?, stiffness: number?, damping: number?, force: number?, }
```

One axis of a joint: held, free, between two limits, or driven. `x`, `y`, `z` are in metres, `rx`, `ry`, `rz` in radians.

### `QueryOptions` (type)

```luau
type QueryOptions = { ignore: Object?, layers: (string | { string })?, sensors: boolean?, one_way: boolean? }
```

What a physics query looks at: `layers` = only these, `sensors` = sensors too, `one_way = false` = without the
platforms that are open from below.

- `ignore`: `Object?`
- `layers`: `(string | { string })?`
- `sensors`: `boolean?`
- `one_way`: `boolean?`

### `ShapeQueryOptions` (type)

```luau
type ShapeQueryOptions = { ignore: Object?, layers: (string | { string })?, sensors: boolean?, one_way: boolean?, rotation: vector? }
```

- `ignore`: `Object?`
- `layers`: `(string | { string })?`
- `sensors`: `boolean?`
- `one_way`: `boolean?`
- `rotation`: `vector?`

### `QueryShape` (type)

```luau
type QueryShape = number | vector | { shape: string, size: vector?, radius: number?, height: number? }
```

A sphere radius, a box size or a shape with its keys.

### `RagdollOptions` (type)

```luau
type RagdollOptions = { layer: string?, friction: number?, bounciness: number?, radius: number?, collide: boolean?, limits: { [string]: { swing: number?, twist: number? } }?, }
```

- `layer`: `string?`
- `friction`: `number?`
- `bounciness`: `number?`
- `radius`: `number?`
- `collide`: `boolean?`
- `limits`: `{ [string]: { swing: number?, twist: number? } }?` - Per-bone cone limits in radians: swing away from the parent and twist around the bone. Bones not named use defaults chosen by their name (spine, upper_arm, thigh, shin, head, ...).

### `Ragdoll` (class)

A dynamic body per skin joint and a cone joint between each bone and its parent bone.

```luau
ragdoll.root: Object
ragdoll.bodies: { Object }
ragdoll.joints: { Joint }
ragdoll.settled: boolean
ragdoll:drive(strength: number)
ragdoll:recover(seconds: number)
```

- `bodies`: The bodies still simulated, in skin order; empty after recover() (the bones return to the animation).
- `joints`: The joints still holding the bones; empty after recover().
- `drive`: 0 = limp, 1 = full torque; drives bones toward the animation pose (stiffens a fall; it cannot stand the doll up).
- `recover`: Removes the bodies and blends to the pose over `seconds`; clips resume afterwards.


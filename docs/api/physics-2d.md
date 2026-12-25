# 2D physics

> The XY solver: Y-down gravity, bodies, joints and queries.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## 2D physics (physics2d)

An independent XY solver uses the same fixed ticks as 3D. Positive Y points down by default, matching Canvas.
The default gravity is `vec3(0, 9.81, 0)`; set `physics2d.gravity` to match the scale of your game. Set
`physics2d.enabled = false` to pause simulation without losing queries. Positions are in world units, rotation is
about Z, and shape dimensions are explicit (visual scale does not resize them). 2D input ignores Z and query
results set Z to zero. A scene object can have `body2d` or `body`, not both; the solvers never collide with each other.

```luau
local floor = group({ position = vec3(300, 120, 0), body2d = { type = "static", size = vec3(600, 16, 0) } })
local player = group({ position = vec3(50, 15, 0), body2d = { type = "kinematic", size = vec3(20, 28, 0) } })
function fixed_update(dt)
    local delta, grounded = player:move2d(vec3(60 * dt, 200 * dt, 0), { snap = 2 })
end
```

- Set `body2d` at spawn with `"dynamic"`, `"static"`, `"kinematic"`, `true` (dynamic), or a spec table. Read
  `obj.body2d` for the type or `nil`; assign a new spec to replace it or `false`/`nil` to remove it. Methods:
  `add_body2d(spec?)`, `remove_body2d()`. Specs accept `type`, `shape`, `size`, `radius`, `height`, `points`, `colliders`,
  `mass`, `friction`, `bounciness`, `layer`, `sensor`, `lock_rotation`, `gravity_scale`, `damping`, `angular_damping`,
  `ccd`, `solver_iterations`, and initial `velocity` and `angular_velocity` for dynamic bodies.
- Shapes: `box` (the default, full `size`), `circle` (`radius`), `capsule` (`radius`, full `height` along Y,
  including both caps), and `polygon` (`points`, 3 to 8 corners of a convex outline). A nonempty `colliders` list replaces `shape`. Each part accepts the shape keys plus XY
  `position` and Z `rotation` in radians; mass, material and collision settings apply to the entire body.
- Dynamic bodies accept `velocity2d` and `angular_velocity2d` writes, `impulse2d(vec)`, `force2d(vec)` (one fixed
  step), and `torque2d(number)` (angular impulse). Kinematic bodies use position/rotation or `move2d`. The latter needs
  a solid kinematic body (not dynamic, not a sensor): it tests the body's real collider and layer and returns the
  corrected world delta and grounded.
  It defaults to `up = vec3(0, -1, 0)`, sliding on, no step/snap; `step_height`, `step_width`, `snap`, `max_slope`,
  `slide_slope`, `include_dynamic` (for steps), and `slide` work like their 3D counterparts.
- `obj:on("collision2d", function(other, info) ... end)` and `collision2d_end`; global listeners receive `(a, b, info)`.
  `info.sensor` is true if either body is a sensor. `info.speed` is the magnitude of the difference between the
  bodies' linear velocities at their centres of mass before contact resolution, not the speed at the contact point.
  It is zero on `collision2d_end`. `physics2d.layers_collide(a, b, on?)` reads or sets an independent pair.
- `physics2d.raycast(origin, dir, max?, opts?)`, `raycast_all`, `overlap(shape, position, opts?)`, and
  `sweep(shape, position, dir, max?, opts?)` see current positions, even before the first tick. Query filters:
  `ignore` (object), `layers` (name or list), `sensors = true`; overlap/sweep also take scalar `rotation` in radians.
  Query shapes can be a circle radius, box-size vector, or shape spec. Ray and sweep hits have `object`, `point`,
  `normal`, `distance`; `raycast_all` is sorted by distance. Overlap returns the objects, once each.
- `physics2d.joint(a, b, opts?)`: two 2D bodies, with `type = "fixed" | "hinge" | "slider" | "rope" | "spring"`.
  `anchor` is a world point (defaults to the second body's origin; for rope/spring both body origins are used if
  omitted). For sliders, set `axis` (default +X). Hinges/sliders accept `limits = { min, max }` and a velocity
  `motor = { speed, force? }`. Rope/spring accept `length`; springs also take `stiffness` and `damping`. `collide`
  defaults to false. The handle has `alive`, `remove()`, and `set_motor(speed?, force?)`.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `physics2d` (table)

Independent XY solver with +Y down by default. Returned vectors have Z = 0.

```luau
physics2d.gravity: vector
physics2d.enabled: boolean
physics2d.layers_collide(a: string, b: string, collide: boolean?) -> boolean
physics2d.raycast(origin: vector | Object, dir: vector, max: number?, opts: QueryOptions?) -> Hit?
physics2d.raycast_all(origin: vector | Object, dir: vector, max: number?, opts: QueryOptions?) -> { Hit }
physics2d.overlap(shape: QueryShape2d, position: vector | Object, opts: ShapeQueryOptions2d?) -> { Object }
physics2d.sweep(shape: QueryShape2d, position: vector | Object, dir: vector, max: number?, opts: ShapeQueryOptions2d?) -> Hit?
physics2d.joint(a: Object, b: Object, opts: JointOptions2d?) -> Joint2d
```

### `Joint2d` (class)

```luau
joint2d.alive: boolean
joint2d:remove() -> boolean
joint2d:set_motor(speed: number?, force: number?)
```

- `alive`: false as soon as either object is destroyed, without waiting for the next step

### `ColliderPart2d` (type)

```luau
type ColliderPart2d = { shape: ("box" | "circle" | "capsule" | "polygon")?, size: vector?, radius: number?, height: number?, points: { vector }?, position: vector?, rotation: number?, }
```

- `shape`: `("box" | "circle" | "capsule" | "polygon")?` - Default "box".
- `size`: `vector?` - Full width and height. At least 0.0001. Default vec3(1, 1, 0). Used by "box".
- `radius`: `number?` - At least 0.0001. Default 0.5. Used by "circle", "capsule".
- `height`: `number?` - Total height including the caps (at least the diameter). At least 0.0001. Default 2. Used by "capsule".
- `points`: `{ vector }?` - Three to eight corners in any order, relative to the center of the body. Used by "polygon".
- `position`: `vector?` - Offset in the body's rigid frame. Default vec3(0, 0, 0).
- `rotation`: `number?` - Turn from the body axes, in radians.

### `Body2dSpec` (type)

```luau
type Body2dSpec = { type: BodyType?, shape: ("box" | "circle" | "capsule" | "polygon")?, size: vector?, radius: number?, height: number?, points: { vector }?, colliders: { ColliderPart2d }?, mass: number?, friction: number?, bounciness: number?, layer: string?, sensor: boolean?, lock_rotation: boolean?, gravity_scale: number?, damping: number?, angular_damping: number?, ccd: boolean?, solver_iterations: number?, velocity: vector?, angular_velocity: number?, }
```

- `type`: `BodyType?` - Static, kinematic or dynamic body. Default "dynamic".
- `shape`: `("box" | "circle" | "capsule" | "polygon")?` - Shape used when no compound collider parts are present. Default "box".
- `size`: `vector?` - Full width and height. At least 0.0001. Default vec3(1, 1, 0). Used by "box".
- `radius`: `number?` - At least 0.0001. Default 0.5. Used by "circle", "capsule".
- `height`: `number?` - Total height including the caps (at least the diameter). At least 0.0001. Default 2. Used by "capsule".
- `points`: `{ vector }?` - Three to eight corners in any order, relative to the center of the body. Used by "polygon".
- `colliders`: `{ ColliderPart2d }?` - If nonempty, replaces `shape`. Parts share the body's sensor, mass, layer and material.
- `mass`: `number?` - Total mass in kg, or density 1 across the collider if absent. Greater than 0.
- `friction`: `number?` - Friction coefficient shared by the collider parts. At least 0. Default 0.5.
- `bounciness`: `number?` - Restitution coefficient between zero and one. Range 0 to 1. Default 0.
- `layer`: `string?` - Collision layer name.
- `sensor`: `boolean?` - Reports overlaps without applying contact forces. Default false.
- `lock_rotation`: `boolean?` - Prevents rotation around the Z axis. Default false.
- `gravity_scale`: `number?` - Multiplier applied to the 2D world's gravity. Default 1.
- `damping`: `number?` - Rate at which linear movement slows down. At least 0. Default 0.
- `angular_damping`: `number?` - Rate at which angular movement slows down. At least 0. Default 0.05.
- `ccd`: `boolean?` - Enables continuous collision detection for fast bodies. Default false.
- `solver_iterations`: `number?` - Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the bottom of a tall stack stays firm without making the whole world more expensive. Range 0 to 64. Default 0.
- `velocity`: `vector?` - Current linear velocity in world XY coordinates. Default vec3(0, 0, 0).
- `angular_velocity`: `number?` - Current angular velocity around Z. Unit: rad/s. Default 0.

### `ShapeQueryOptions2d` (type)

```luau
type ShapeQueryOptions2d = { ignore: Object?, layers: (string | { string })?, sensors: boolean?, rotation: number? }
```

- `ignore`: `Object?`
- `layers`: `(string | { string })?`
- `sensors`: `boolean?`
- `rotation`: `number?`

### `QueryShape2d` (type)

```luau
type QueryShape2d = number | vector | { shape: ("box" | "circle" | "capsule" | "polygon")?, size: vector?, radius: number?, height: number?, points: { vector | { number } }? }
```

### `JointOptions2d` (type)

```luau
type JointOptions2d = { type: ("fixed" | "hinge" | "slider" | "rope" | "spring")?, anchor: (vector | Object)?, axis: vector?, limits: { number }?, motor: { speed: number, force: number? }?, length: number?, stiffness: number?, damping: number?, collide: boolean?, }
```

- `type`: `("fixed" | "hinge" | "slider" | "rope" | "spring")?`
- `anchor`: `(vector | Object)?`
- `axis`: `vector?`
- `limits`: `{ number }?`
- `motor`: `{ speed: number, force: number? }?`
- `length`: `number?`
- `stiffness`: `number?`
- `damping`: `number?`
- `collide`: `boolean?`


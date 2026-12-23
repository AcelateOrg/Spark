# Water and buoyancy

> Water volumes with buoyancy, drag, flow, waves, `in_water` and enter/exit events.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Water

A water volume is a box from `min` to `max` whose top surface is `level`. Make as many as a level needs (a pool, a lake,
a fountain). A volume made by code is not saved in scenes; a `water` component is.

```lua
local sea = physics.water({
    min = vec3(-40, -5, -40), max = vec3(40, 5, 40), level = 0,
    waves = { amplitude = 0.35, length = 6, speed = 1.5, direction = vec3(1, 0, 0.3) },
})
local hull = spawn(Mesh.box(2, 0.6, 4), "#8a5a3a", { position = vec3(0, 1, 0) })
hull:add_body({ type = "dynamic", mass = 900, colliders = {
    { shape = "box", size = vec3(2, 0.6, 4) },
    { shape = "box", size = vec3(0.3, 1, 3.6), position = vec3(0, -0.7, 0) },
} })
```

- `physics.water({ min, max, level, density = 1000, drag = 2, angular_drag = 0.5, flow, waves })` returns a Water
  handle. `density` is kg per cubic meter, `drag` and `angular_drag` are 1/s, and `flow` is the water's own velocity in
  m/s. `min` must be below `max` on every axis and `level` must lie between their Y (a volume with no size, or a
  surface outside the box, is an error rather than a volume nothing can touch).
- Every fixed step, a dynamic body whose collider overlaps the volume gets buoyancy from its submerged part (8-27
  samples of the body's box, or of each compound part). The force acts where the submerged volume is, so a boat with a
  low keel rolls back upright. `in_water` is the share (0..1) below the surface.
- A body floats only when it displaces its own mass: with water density 1000, a 1 m cube needs less than 1000 kg and
  500 kg puts half of it under the surface. Without `mass` a body weighs 1 kg per cubic meter and rides almost on top.
- `drag` pulls the body towards `flow`; `angular_drag` slows its spin. `obj.in_water` (0..1, read-only) is the share
  under the surface after the last step.
- `obj:on("water_enter", function(water) ... end)` and `obj:on("water_exit", function(water) ... end)` fire when the
  share crosses zero; global listeners receive `(obj, water)`.
- `w.level` and `w.flow` are writable, `w:height(x, z)` returns the surface height including waves at the current fixed
  step (move a water mesh with it), and `w:remove()` drops the volume. Waves are a deterministic sum of three sine
  waves driven by the fixed-step clock, so a replay shows the same surface.
- `look = true` draws the surface: waves and ripples, reflections, the color of the depth, foam at the shore, moving light
  on the floor and the view from below. `look = { color, clarity, foam, ripples, caustics, mirror }` changes it, also later with
  `w.look = {...}`. `clarity` is how many metres one can see through the water. `w.camera_inside` tells when the camera is
  under the surface.
- In a scene, add a `water` component. Its surface is at the object, `size` is width, depth and length, and the waves run
  along the object's X axis:

  ```toml
  [node.water]
  size = [90, 12, 90]
  clarity = 8
  wave_height = 0.2
  ```

- Overlapping volumes use the highest surface at each point. A body below a volume's `min.y` is dry.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `Water` (class)

A water volume returned by `physics.water`. It pushes and drags dynamic bodies that overlap it and carries them with
its flow.

```luau
water.level: number
water.flow: vector
water.alive: boolean
water.look: (boolean | WaterLook)?
water.camera_inside: boolean
water:height(x: number, z: number) -> number
water:remove() -> boolean
```

- `level`: Height of the base surface in metres, without waves. Writing moves the water.
- `flow`: Velocity of the water itself in m/s; writing changes it for the next step.
- `alive`: False after `remove()` or a world reset.
- `look`: Changes how the surface is drawn; false or nil hides it. Write only.
- `camera_inside`: The camera is below the surface: a moment for a muffled sound or a breath meter. Read-only.
- `height`: Top surface height at (x, z) with waves, at the current fixed step.
- `remove`: Removes the volume. A later read or write through this handle is a stale-handle error.

### `WaterSpec` (type)

```luau
type WaterSpec = { min: vector, max: vector, level: number, density: number?, drag: number?, angular_drag: number?, flow: vector?, waves: WaveSpec?, look: (boolean | WaterLook)?, }
```

- `min`: `vector` - Lower corner of the volume in world space.
- `max`: `vector` - Upper corner of the volume in world space. The top surface is `level`, not `max.y`.
- `level`: `number` - Height of the top surface in world space, in metres.
- `density`: `number?` - Mass of a cubic metre of the liquid, in kg/m³. Fresh water is 1000. Greater than 0. Default 1000.
- `drag`: `number?` - How quickly a body is pulled towards the volume's flow, in 1/s. At least 0. Default 2.
- `angular_drag`: `number?` - How quickly a spinning body slows down in the water, in 1/s. At least 0. Default 0.5.
- `flow`: `vector?` - Velocity of the water itself, in m/s; floating bodies are carried along by it. Default vec3(0, 0, 0).
- `waves`: `WaveSpec?` - Waves on top of `level`; the surface is flat when this is absent.
- `look`: `(boolean | WaterLook)?` - Draws the surface: true for the usual look, or a table. Without it the volume is invisible. Default none.

### `WaterLook` (type)

```luau
type WaterLook = { color: ColorLike?, clarity: number?, foam: number?, ripples: number?, caustics: number?, mirror: boolean?, }
```

How a water volume is drawn: reflections, depth color, shore foam, light on the floor and the view from below.

- `color`: `ColorLike?` - Color of deep water.
- `clarity`: `number?` - How many metres one can see through it.
- `foam`: `number?` - Foam at the shore and on steep waves, 0..1.
- `ripples`: `number?` - Strength of the small ripples; 0 is a mirror.
- `caustics`: `number?` - Strength of the moving light on the floor.
- `mirror`: `boolean?` - Reflect the shore and what floats exactly: the scene is drawn once more for it (see graphics.mirrors). Default false.

### `WaveSpec` (type)

```luau
type WaveSpec = { amplitude: number?, length: number?, speed: number?, direction: vector?, }
```

- `amplitude`: `number?` - Peak height of the wave sum, in metres. At least 0. Default 0.25.
- `length`: `number?` - Wavelength of the main wave, in metres. Greater than 0. Default 8.
- `speed`: `number?` - Phase speed of the main wave, in metres per second; negative moves backwards. Default 1.
- `direction`: `vector?` - Horizontal direction the main wave travels in; Y is ignored. Default vec3(1, 0, 0).


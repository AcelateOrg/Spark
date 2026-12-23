# Soft bodies

> Jelly, rubber, clay and balloons: meshes that bend, squash and spring back, with pins, pushes and pressure.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Soft bodies

`soft.attach` makes a mesh bend, squash and spring back. It is a real body: it lies on the ground, rolls, is pushed by
others and pushes them, floats in water and is found by raycasts.

```luau
local jelly = spawn(Mesh.sphere(0.6), "#e05070", { position = vec3(0, 3, 0) })
local wobble = soft.attach(jelly, { mass = 20, stiffness = 4, damping = 0.15 })

local balloon = spawn(Mesh.sphere(0.4), "yellow", { position = vec3(2, 2, 0) })
soft.attach(balloon, { kind = "shell", mass = 0.05, pressure = 1.2, gravity_scale = -0.1, drag = 1 })

wobble:push(vec3(60, 0, 0), jelly:world_position() + vec3(0, 0.5, 0), 0.5)
```

- A `"solid"` is filled with cells, `detail` of them along its longest side, and the drawn mesh hangs in them, so a detailed
  model costs no more than a plain one. Its mesh has to be closed. A `"shell"` is the mesh itself with air inside: every
  corner is simulated, so keep it simple; `pressure` changes while it runs.
- `stiffness` is how often per second it swings back, whatever the mass: about 2 for jelly, 8 for foam, 30 for a tyre.
  `plastic` makes it keep dents: 0.05 is clay.
- `h:pin(point, radius, object)` hangs a part of it on an object: a bone, a car, a hand. A dynamic body feels the pull.
  `h:unpin()` lets go. `pins` in the spec are there from the start and hang on the body above the object.
- `h.volume` tells how far it is squeezed, `h.velocity` how fast it moves; `obj:on("collision", ...)` works as for any body.
- The object follows its body, so children and `obj.position` do too; setting the position moves the whole body as it is.
  `body`, joints and forces of the object do not apply to it: use the handle.
- Cost is about the number of cells: 2 to 3 ms of a step for one body of `detail` 6, a third of that at 3. Nothing while it
  lies still.
- The mesh of a character that bones move cannot be soft. A scene file writes `[node.soft_body]` with the same keys.
- A saved game or a rewind keeps where a soft body is, not how it is bent.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `soft` (table)

Meshes that bend, squash and spring back: jelly, rubber, clay, balloons.

```luau
soft.attach(obj: Object, spec: SoftSpec?) -> SoftBody
soft.of(obj: Object) -> SoftBody
```

- `attach`: Makes `obj` soft and returns its handle. It takes the place of a `body`. Unknown keys are errors.
- `of`: The handle of an object that is soft already: authored as [node.soft_body] or attached earlier. Errors if it is not.

### `SoftBody` (class)

Handle of a soft body. What it does reaches the body at the next fixed step.

```luau
softBody.stiffness: number
softBody.damping: number
softBody.pressure: number
softBody.plastic: number
softBody.friction: number
softBody.bounciness: number
softBody.velocity: vector
softBody.read volume: number
softBody.read resting: boolean
softBody:push(impulse: vector, point: vector?, radius: number?)
softBody:pin(point: vector, radius: number?, to: Object?)
softBody:unpin()
softBody:reset()
softBody:detach()
```

- `velocity`: Mean velocity of its points.
- `read volume`: Its volume next to the one it was made with: 0.7 = squeezed by a third. 1 for an open mesh.
- `read resting`: Whether it lies still.
- `push`: An impulse in N·s on the points within `radius` (default 0.25) of a point of the world; without a point on all of it.
- `pin`: Holds the points within `radius` (default 0.25) of a point of the world, at `to` or where they are. A dynamic body is pulled by what hangs on it. The nearest point is held in any case.
- `unpin`: Lets go of everything that is held.
- `reset`: Back to the shape it was made with, where the object is.
- `detach`: Makes the object rigid again, with its own mesh and no body.

### `SoftSpec` (type)

```luau
type SoftSpec = { kind: ("solid" | "shell")?, detail: number?, mass: number?, stiffness: number?, damping: number?, pressure: number?, plastic: number?, friction: number?, bounciness: number?, gravity_scale: number?, drag: number?, self_collide: boolean?, layer: string?, pins: { SoftPin }?, }
```

Options of `soft.attach`.

- `kind`: `("solid" | "shell")?` - "solid": full of the same stuff (jelly, rubber, clay); the mesh has to be closed. "shell": a skin with air in it (a balloon, a ball); at most 8000 triangles. Default "solid".
- `detail`: `number?` - Cells along the longest side, 1..32: how fine it bends. Longer edges of the mesh are split. The cost of a solid grows with the cube of it. Default 5.
- `mass`: `number?` - Kilograms. Default 10.
- `stiffness`: `number?` - How quickly it springs back, in Hz: 2 is a jelly, 8 rubber foam, 30 a tyre. Default 8.
- `damping`: `number?` - 0 wobbles on, 1 comes back once. Default 0.3.
- `pressure`: `number?` - Air in a shell: 1 is as much as it was made with, 0 an empty bag, 1.5 a balloon about to burst. Default 1.
- `plastic`: `number?` - Stretch beyond which it stays bent, as a share of the length: 0.05 is clay. Default 0 (always comes back).
- `friction`: `number?` - Default 0.6.
- `bounciness`: `number?` - 0..1, default 0.
- `gravity_scale`: `number?` - Default 1.
- `drag`: `number?` - Share of the speed that the air takes per second. Default 0.
- `self_collide`: `boolean?` - Whether its folds stop at one another. Costs more. Default false.
- `layer`: `string?` - Collision layer.
- `pins`: `{ SoftPin }?` - Held by the nearest object above it that has a body, or by the world.

### `SoftPin` (type)

```luau
type SoftPin = { point: vector, radius: number? }
```

Points of a soft body that are held in place from the start: those within `radius` of `point`, in the object's space.

- `point`: `vector`
- `radius`: `number?`


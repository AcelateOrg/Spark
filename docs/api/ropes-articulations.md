# Ropes and articulated joints

> `physics.rope` winches and cables, and the `multibody` / `softness` joint options.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Ropes and articulations

`physics.rope(a, b, opts?)` builds a physical rope between two objects or world points: a chain of capsule segments
joined by ball joints and drawn as one smooth tube. Winches, hanging cables, chains and grappling lines are the same
call with different numbers.

```luau
local hook = spawn(Mesh.cube(), { position = vec3(0, 6, 0), body = "static" })
local crate = spawn(Mesh.cube(), { position = vec3(0, 2, 0), body = { mass = 20 } })
local rope = physics.rope(hook, crate, { segments = 16, length = 4 })
print(rope.length, rope.tension)   -- 4, the force in the chain
rope.length = 3                    -- winch: the crate comes up
-- rope:cut()                      -- drop the crate; the rope hangs from the hook
```

- `a` and `b` are objects with bodies or world points (a point becomes a hidden fixed anchor). An object end is tied
  at its surface facing the other end, so a rope on a crate starts at the crate, not its centre; `anchor_a` /
  `anchor_b` give a local point instead. The rope spans the distance between the two tie points. `length` defaults to
  that distance; a shorter rope is taut and pulls `b`, a longer one sags into a deterministic V. `segments` is 2..128
  (default 16), `radius` 0.03 m, `density` 0.25 kg/m, `friction` 0.5, `bounciness` 0, `stiffness` 0..1 (default 1,
  rigid); unknown keys are errors.
- The capsule bodies are engine-owned transient objects: `spawn` never returns them, they carry no scripts and are not
  saved. Ropes are made by code only. They live on `layer` (default `"rope"`, which does not collide with itself).
- `length` is writable: reeling it in moves the chain and the load up (a winch), paying it out leaves the load to
  fall. Only a dynamic `b` can be winched in; a fixed far end refuses it. `tension` is the force the chain
  exerts on its dynamic parts in the last fixed step, in newtons: the load plus the rope's own links. A rope that
  hangs slack still carries its own weight, so it is not 0; `tension` reads 0 only before the first fixed step.
  `alive` is false once the rope is gone.
- `rope:cut(index?)` severs the joint at `index` (0..=`segments`) and destroys everything past it; the default index is
  the load joint, so `b` drops and the rope hangs from `a`. `index = 0` removes the whole rope, as does
  `rope:remove()` (it returns false when the handle is already gone). A cut rope cannot be winched.
- At `stiffness = 1` the rope keeps its length under a load thousands of times heavier than its links, also when it
  swings or lies over a beam: besides the joint between neighbours, points 2, 4, 8... links apart are held no further
  apart than the rope between them. A hard jerk opens the joints by a few centimetres for a moment. Links do not
  collide with each other, but the rope hits the rest of the world. Only the rope and what hangs on it cost extra
  solver steps, not the rest of the world.
- `physics.joint(..., { multibody = true })` opts a single joint into an articulation. A fixed or kinematic second
  body, coupled rope/spring limits and softened locked axes use the impulse solver instead. An articulation suits
  doors, arms and short chains; while one exists, the whole world is solved as one group. For a heavy load on a long
  chain take `physics.rope`.
- With `stiffness < 1` the cable stretches along each link under load, then contracts on unloading. The links bend
  freely but cannot slide sideways at a joint. Extension is limited to 50% of rest length at stiffness 0, scaled by
  `1 - stiffness`. The material stiffness is scaled by segment length, so increasing `segments` refines the curve
  rather than making it softer. The `length` property still reports the unstretched length. Winching updates both
  capsule sizes and the mass corresponding to the new length. A springy cable with a light load is an articulation
  (see above) for exact springs, so it also has the whole world solved as one group. A swinging load of about 13 kg
  stretches any springy cable to its limit; from there on the limit holds it, and the cable costs the world nothing.
  The mass at the moment of `physics.rope` decides which of the two it is.
- The rope is deterministic: anchors, length and fixed steps alone decide its shape; nothing reads a clock or a random
  source. The tube is rebuilt from the simulated centres every fixed step, so the drawing matches the physics.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `RopeOptions` (type)

```luau
type RopeOptions = { segments: number?, radius: number?, length: number?, layer: string?, friction: number?, bounciness: number?, density: number?, stiffness: number?, anchor_a: vector?, anchor_b: vector?, }
```

How `physics.rope` builds a rope.

- `segments`: `number?` - Capsule segments from 2 to 128. Default 16.
- `radius`: `number?` - Capsule radius in metres. Default 0.03 m.
- `length`: `number?` - Total rest length in metres between the tie points; default their distance (taut).
- `layer`: `string?` - Collision layer of the segments; it never collides with itself. Default "rope".
- `friction`: `number?` - Surface friction of the capsules. Default 0.5.
- `bounciness`: `number?` - 0 = no bounce, 1 = perfectly elastic. Default 0.
- `density`: `number?` - Mass per metre in kg. Default 0.25 kg/m.
- `stiffness`: `number?` - 0 = a springy cable, 1 = a rigid chain. Default 1.
- `anchor_a`: `vector?` - Local point on the first object where the rope is tied; default the surface facing the other end.
- `anchor_b`: `vector?` - Local point on the second object where the rope is tied; default the surface facing the other end.

### `Rope` (class)

A chain of capsule bodies joined by ball joints, drawn as one smooth tube.

```luau
rope.length: number
rope.tension: number
rope.alive: boolean
rope:cut(index: number?)
rope:remove() -> boolean
```

- `length`: Rest length in metres; write it to winch the rope in or let it out.
- `tension`: Force the chain transmitted in the last fixed step, in newtons.
- `cut`: Severs the joint at `index` (0..=segments); everything past it falls. Default: the load joint.
- `remove`: Destroys the whole rope; false when the handle is already gone.

### `JointOptions` (type)

```luau
type JointOptions = { type: ("fixed" | "hinge" | "slider" | "ball" | "rope" | "spring" | "axes")?, anchor: (vector | Object)?, axis: vector?, limits: { number }?, motor: { speed: number, force: number? }?, length: number?, stiffness: number?, damping: number?, collide: boolean?, axes: { x: JointAxis?, y: JointAxis?, z: JointAxis?, rx: JointAxis?, ry: JointAxis?, rz: JointAxis? }?, break_force: number?, break_torque: number?, multibody: boolean?, softness: number?, }
```

- `type`: `("fixed" | "hinge" | "slider" | "ball" | "rope" | "spring" | "axes")?`
- `anchor`: `(vector | Object)?`
- `axis`: `vector?`
- `limits`: `{ number }?`
- `motor`: `{ speed: number, force: number? }?`
- `length`: `number?`
- `stiffness`: `number?`
- `damping`: `number?`
- `collide`: `boolean?`
- `axes`: `{ x: JointAxis?, y: JointAxis?, z: JointAxis?, rx: JointAxis?, ry: JointAxis?, rz: JointAxis? }?` - For `type = "axes"`: how each axis moves. The ones left out are locked.
- `break_force`: `number?` - Force (N) that tears the joint: event "joint_broken". Default none.
- `break_torque`: `number?` - Torque (N m) that twists it off. Default none.
- `multibody`: `boolean?` - Solve the pair as one articulation with its neighbours, so a long chain stays together under load. Default false.
- `softness`: `number?` - Constraint softness: 0 = rigid, 1 = springy. Default 0.

### `Joint` (class)

```luau
joint.alive: boolean
joint:remove() -> boolean
joint:set_motor(speed: number?, force: number?)
joint:set_axis(axis: "x" | "y" | "z" | "rx" | "ry" | "rz", rule: JointAxis)
```

- `set_axis`: Changes one axis of a joint with `type = "axes"`.


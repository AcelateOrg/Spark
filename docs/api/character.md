# Character controller

> Move a kinematic capsule like Unreal CharacterMovement: steps, slopes, platforms, pushing, jumping, crouching.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Character controller

`physics.character(obj, opts)` puts a stateful controller on an object with a kinematic capsule body and returns a
`Character` handle. It keeps the movement state that `obj:move` leaves to your script: velocity, ground state, coyote
time, jump buffer and the platform the character rides. Call `move` once per `fixed_update` with the same fixed `dt`.

```lua
local hero = group({ name = "Hero", position = vec3(0, 0.9, 4), body = {
    type = "kinematic", shape = "capsule", radius = 0.35, height = 1.8,
} })
local walker = physics.character(hero, { speed = 6, jump_speed = 6.5, max_step = 0.45 })

function fixed_update(dt)
    local wish = input.vector("left", "right", "back", "forward")
    if input.action_pressed("jump") then walker:jump() end
    if input.down("ctrl") then walker:crouch(true) else walker:crouch(false) end
    walker:move(wish, dt)
    if walker.grounded then hero:look_at(hero.position + wish) end
end
```

- `move(direction, dt)` treats `direction` as the wish (length 0..1, 1 = full `speed`), applies gravity and air
  control, jumps when a press is buffered, and returns the actual world movement and `grounded`.
- Stairs up to `max_step` are climbed; the controller snaps down up to `snap`; slopes up to `max_slope` are walkable and
  the character slides down anything steeper than `slide_slope`.
- Standing on a kinematic or dynamic body carries the character with it, including its turn. The character pushes
  dynamic bodies at or below `push_mass` with `push_force`; a heavier body blocks it.
- `jump()` remembers the press for `jump_buffer` seconds and still works for `coyote_time` after walking off a ledge.
  `gravity_scale` and `terminal_velocity` tune the fall; `air_control` (0..1) is the share of `air_acceleration` used in
  the air.
- `crouch(on)` shrinks the capsule to `crouch_height` and keeps the feet on the floor. Standing up needs headroom:
  `crouch(false)` returns `false` under a ceiling and the character stays crouched.
- Fields: `object`, `grounded`, `ground_normal`, `velocity` (m/s), `on_platform` (or nil), `crouching`, `height`.
  `set_velocity(v)` replaces the velocity for a teleport or an external impulse. The object needs one capsule body (not
  a compound one); defaults come from the collider when `radius` / `height` are omitted.

### Ladders, swimming, planets, steps

```lua
local ladder = group({ position = vec3(0, 2, -1), body = {
    type = "static", shape = "box", size = vec3(1, 4, 0.2), sensor = true, climbable = true,
} })

function fixed_update(dt)
    walker.up = -vector.normalize(physics.gravity_at(hero))   -- only for a game with planets
    walker:move(wish, dt)
    if walker:footstep(0.8) then
        local ground = walker.surface and physics.surface(walker.surface)
        sound.play(if ground then ground.step else "sounds/step.ogg")
    end
end
```

- `moving` is `"walking"`, `"climbing"` or `"swimming"`; `move` takes the same wish in all three.
- **Ladders.** Walking into a body with `climbable = true` (a sensor or not) catches it. The wish towards it climbs up,
  away from it down, aside along it; at the top the character steps over the edge. `jump()` pushes off, `let_go()` lets
  go. It keeps to a ladder that moves. `climb_speed` is the speed, 0 turns climbing off.
- **Swimming** starts when more than `swim_depth` of the capsule is under a water surface. There is no gravity; the wish
  may point up and down (use the direction of the camera), the flow of the water carries along, and without a wish the
  character floats up. `jump()` near the surface leaps out onto a shore. `in_water` is the share under water.
- **Gravity** comes from the zones at the place. `up` can be written: the capsule turns with it.
- **Steps.** `footstep(length)` is true once for every `length` metres walked on the ground, however fast. `ground` is the
  object below, `surface` the name of what it is made of there.
- `drop()` falls through a `one_way` platform.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `Character` (class)

A stateful character controller on a kinematic capsule: gravity, steps, slopes, moving platforms, jump timing
(coyote time and buffering), air control and crouching.

```luau
character.object: Object
character.grounded: boolean
character.ground_normal: vector
character.velocity: vector
character.on_platform: Object?
character.crouching: boolean
character.height: number
character.moving: "walking" | "climbing" | "swimming"
character.in_water: number
character.ground: Object?
character.surface: string?
character.ladder: Object?
character.up: vector
character:move(direction: vector, dt: number) -> (vector, boolean)
character:jump()
character:crouch(on: boolean?) -> boolean
character:set_velocity(v: vector)
character:footstep(length: number) -> boolean
character:drop()
character:let_go()
```

- `grounded`: Standing on something after the last move.
- `ground_normal`: Normal of the ground (world up while airborne).
- `velocity`: World velocity in m/s.
- `on_platform`: The kinematic or dynamic body the character stands on (moves and turns with it).
- `height`: Capsule height currently used, in meters (the standing or crouching height).
- `moving`: How it moves now.
- `in_water`: Share of the capsule under water, 0..1.
- `ground`: What it stands on, whatever its body type.
- `surface`: What the ground is made of (see `physics.surface`).
- `ladder`: The object it climbs.
- `up`: Its up axis. Writing turns the character: set it to the opposite of the gravity to walk around a planet.
- `move`: Moves with `direction` (length 0..1, 1 = full speed) for `dt` seconds. Returns the actual world movement and whether the character is grounded afterwards. Call once per fixed_update with the fixed step.
- `jump`: Remembers a jump for `jump_buffer` seconds; it fires on the next grounded (or coyote-time) move.
- `crouch`: Crouches (default) or stands up. Returns whether the state was reached: standing up is refused under a ceiling.
- `set_velocity`: Replaces the velocity (a teleport, an external impulse); the terminal velocity still caps the fall.
- `footstep`: True once for every `length` metres walked on the ground: the moment to play a step.
- `drop`: Falls through the `one_way` platform it stands on.
- `let_go`: Lets go of a ladder.

### `CharacterOptions` (type)

```luau
type CharacterOptions = { radius: number?, height: number?, crouch_height: number?, max_step: number?, step_width: number?, snap: number?, max_slope: number?, slide_slope: number?, speed: number?, acceleration: number?, air_acceleration: number?, air_control: number?, jump_speed: number?, gravity_scale: number?, terminal_velocity: number?, coyote_time: number?, jump_buffer: number?, push_mass: number?, push_force: number?, up: vector?, climb_speed: number?, swim_speed: number?, swim_depth: number?, }
```

- `radius`: `number?` - Capsule radius in meters. Default: the radius of the object's capsule collider.
- `height`: `number?` - Standing capsule height in meters. Default: the height of the object's capsule collider.
- `crouch_height`: `number?` - Capsule height while crouching. Default: 0.55 * height.
- `max_step`: `number?` - Tallest step the character climbs, in meters. Default: 0.45.
- `step_width`: `number?` - Width of the ledge a step may land on, in meters. Default: 0.2.
- `snap`: `number?` - How far down the character snaps to the ground, in meters. Default: 0.3.
- `max_slope`: `number?` - Steepest walkable slope in radians. Default: 50 degrees.
- `slide_slope`: `number?` - Slope in radians where the character starts sliding down. Default: 45 degrees.
- `speed`: `number?` - Top horizontal speed in m/s. Default: 6.
- `acceleration`: `number?` - How fast the horizontal velocity approaches the input on the ground, 1/s. Default: 60.
- `air_acceleration`: `number?` - The same in the air, 1/s. Default: 12.
- `air_control`: `number?` - Fraction (0..1) of `air_acceleration` that air input may use. Default: 0.35.
- `jump_speed`: `number?` - Upward speed of a jump in m/s. Default: 6.
- `gravity_scale`: `number?` - Multiplier of world gravity. Default: 1.
- `terminal_velocity`: `number?` - Largest downward speed in m/s. Default: 40.
- `coyote_time`: `number?` - How long after leaving the ground a jump still works, in seconds. Default: 0.12.
- `jump_buffer`: `number?` - How long before landing a jump press is remembered, in seconds. Default: 0.12.
- `push_mass`: `number?` - Dynamic bodies at or below this mass are pushed, kg. Default: 80.
- `push_force`: `number?` - Force applied to a pushed body, in newtons. Default: 120.
- `up`: `vector?` - Up axis of the character. Default: (0, 1, 0).
- `climb_speed`: `number?` - Speed on ladders in m/s; 0 = does not climb. Default: 3.
- `swim_speed`: `number?` - Speed in water in m/s. Default: 3.5.
- `swim_depth`: `number?` - Share of the capsule under water at which it swims; above 1 = never. Default: 0.7.


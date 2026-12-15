# Vehicles

> Raycast-wheel cars: wheels and springs, engine and gearbox, tyres, grip and per-wheel telemetry.

Spark 1.0.0. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Vehicles

A raycast-wheel car is a component on an object with a dynamic body: describe the wheels, say which ones steer,
drive and brake, then set the input fields. `vehicle.attach` builds it in one call and returns the handle. A level can
also author it as a `[node.vehicle]` table (see [scene files](../SCENE_FORMAT.md#vehicles)); then `vehicle.of(car)` returns
the handle for the car the file made.

```luau
local car = spawn(Mesh.box(1.8, 0.5, 4), { position = vec3(0, 1, 0) })
car:add_body({ type = "dynamic", mass = 1200, colliders = { ... } })
local v = vehicle.attach(car, {
    wheels = {
        { position = vec3(-0.8, 0, -1.4), steer = true, drive = true }, -- front left
        { position = vec3(0.8, 0, -1.4), steer = true, drive = true },  -- front right
        { position = vec3(-0.8, 0, 1.4), brake = true },                -- rear left
        { position = vec3(0.8, 0, 1.4), brake = true },                 -- rear right
    },
})
v.throttle = 1
v.steer = -1
```

- Every fixed step casts one ray from each wheel's local `position` down the body's -Y, `suspension_rest + radius` long,
  and ignores the car's own collider. A hit applies a spring-damper force along its normal at the contact point, so the
  car rests at `suspension_rest - weight / (4 * stiffness)`.
- `drive` wheels get `throttle * engine_force` along the wheel forward; `brake` wheels (and every wheel while
  `handbrake` is on) get `brake * brake_force` against the wheel's forward speed. `steer` wheels turn by
  `steer * max_steer`. Forces are split between the wheels of each kind.
- Sideways slip is cancelled in one step but never by more than `grip * suspension load`, so a low `grip` slides like
  ice. The car's own body needs real colliders: the wheels only look for ground, they do not collide for it.
- Inputs `throttle` (-1..1), `steer` (-1..1), `brake` (0..1) and `handbrake` are clamped on write. Read `speed` (m/s
  along the body's local -Z, negative when reversing) and `wheels`: one
  `{ contact, compression, position, spin, slip_ratio, slip_angle }` per wheel, in attach order. `v:detach()` removes the
  vehicle; the handle then raises a stale-handle error.
- `vehicle.of(obj)` returns the handle of the vehicle `obj` already has (an authored component, or one from
  `vehicle.attach`) and is an error when it has none; unlike most `*.of` lookups, test it with `pcall` rather than
  `== nil`. Inputs and per-wheel state are runtime state: a scene file saves the wheels and the tuning, never the
  driving.
- Defaults: `radius` 0.35 m, `suspension_rest` 0.3 m, `stiffness` 25000 N/m, `damping` 3000 N·s/m, `engine_force` 8000 N,
  `brake_force` 12000 N, `max_steer` 30 degrees, `grip` 1. Attaching to an object without a dynamic body is an error.

Add a `drivetrain` table for a full car: an engine torque curve, gearbox with reverse and automatic or manual shifting,
a clutch, an open or limited-slip differential, one Pacejka tyre per axle, wheel inertia (wheels spin up and lock),
anti-roll bars, downforce, ABS and traction control. With the throttle closed a car in gear engine-brakes (about 30% of
the engine torque at that speed, fading out below 2 m/s), so it slows instead of coasting forever. Without the table the
simple force model above runs unchanged, so existing cars keep their handling.

```luau
local v = vehicle.attach(car, {
    wheels = { ... }, -- the four wheels above
    drivetrain = {
        torque = { { rpm = 1000, torque = 220 }, { rpm = 6000, torque = 330 } },
        gears = { 3.8, 2.4, 1.7, 1.3 },
        final_drive = 3.4,
        rear_tire = { d = 0.7 }, -- less rear grip: the tail slides
        differential = "limited_slip",
        abs = true,
        traction_control = true,
        anti_roll_front = 8000,
        downforce = 4,
    },
})
v.throttle = 1
-- Telemetry: engine speed, engaged gear and slip at each wheel.
print(v.rpm, v.gear, v.wheels[3].slip_angle)
v:shift(2) -- an explicit shift makes the gearbox manual
```

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `vehicle` (table)

Raycast-wheel vehicle on an object with a dynamic body: one suspension ray per wheel, spring-damper suspension,
engine/brake force along the (steered) wheel forward and lateral friction clamped by `grip`. A `drivetrain` table adds
an engine torque curve, gearbox, differential, Pacejka tyres, wheel spin, anti-roll bars, downforce, ABS and traction
control; rpm, gear and per-wheel slip are then readable.

```luau
vehicle.attach(obj: Object, spec: VehicleSpec) -> Vehicle
vehicle.of(obj: Object) -> Vehicle
```

- `attach`: Puts a vehicle on `obj` (a dynamic body) and returns its handle. Unknown keys are errors.
- `of`: The vehicle `obj` already has (from a scene's `[node.vehicle]` or `vehicle.attach`); an error when it has none.

### `Vehicle` (class)

A vehicle returned by `vehicle.attach` or `vehicle.of`. Set the input fields; the physics step applies the forces and
fills the read-only state. Inputs are clamped on write; `detach` makes this handle raise a stale-handle error.

```luau
vehicle.throttle: number
vehicle.steer: number
vehicle.brake: number
vehicle.handbrake: boolean
vehicle.speed: number
vehicle.rpm: number
vehicle.gear: number
vehicle.wheels: { WheelState }
vehicle:shift(gear: number)
vehicle:detach()
```

- `throttle`: -1 reverse .. 1 forward; clamped on write.
- `steer`: -1 left .. 1 right; clamped on write.
- `brake`: 0 no brake .. 1 full brake; clamped on write.
- `handbrake`: Full brake on every wheel; throttle is ignored while true.
- `speed`: Forward speed in m/s from the simulated body (negative when reversing). Read-only.
- `rpm`: Engine speed of the last step in rpm (0 without a drivetrain). Read-only.
- `gear`: Engaged gear: -1 reverse, 0 neutral, 1.. forward (0 without a drivetrain). Read-only.
- `wheels`: Per-wheel state of the last fixed step, in attach order. Read-only.
- `shift`: Engages gear n and switches the gearbox to manual; out of range clamps to the gearbox.
- `detach`: Removes the vehicle from its object; a later read or write through this handle is a stale-handle error.

### `VehicleSpec` (type)

```luau
type VehicleSpec = { wheels: { WheelSpec }, engine_force: number?, brake_force: number?, max_steer: number?, grip: number?, drivetrain: DrivetrainSpec?, }
```

Options of `vehicle.attach`. Omitted keys use the defaults below.

- `wheels`: `{ WheelSpec }` - The wheels, at least one; each needs a `position`. Their order is the order of `Vehicle.wheels`.
- `engine_force`: `number?` - Engine force in N, split between the drive wheels. Default 8000.
- `brake_force`: `number?` - Brake force in N, split between the braked wheels. Default 12000.
- `max_steer`: `number?` - Largest steering angle in radians. Default 0.5236 (30 degrees).
- `grip`: `number?` - Lateral grip coefficient: the sideways force never exceeds grip * load. Default 1.
- `drivetrain`: `DrivetrainSpec?` - Engine, gearbox, differential, tyres and aero. No table = the simple force model.

### `WheelSpec` (type)

```luau
type WheelSpec = { position: vector, radius: number?, suspension_rest: number?, stiffness: number?, damping: number?, steer: boolean?, drive: boolean?, brake: boolean?, }
```

One wheel of a raycast car: where it is mounted, how it is sprung and what it does.

- `position`: `vector` - Mount point in the body's local space in metres. Required.
- `radius`: `number?` - Wheel radius in metres. Default 0.35.
- `suspension_rest`: `number?` - Suspension length at rest in metres. Default 0.3.
- `stiffness`: `number?` - Spring stiffness in N/m. Default 25000.
- `damping`: `number?` - Damper strength in N*s/m. Default 3000.
- `steer`: `boolean?` - This wheel turns with `steer`. Default false.
- `drive`: `boolean?` - This wheel gets engine force from `throttle`. Default false.
- `brake`: `boolean?` - This wheel brakes with `brake` (and with `handbrake`). Default false.

### `WheelState` (type)

```luau
type WheelState = { contact: boolean, compression: number, position: vector, spin: number, slip_ratio: number, slip_angle: number, }
```

What one wheel found in the last fixed step (read through `Vehicle.wheels`).

- `contact`: `boolean` - The suspension ray hit something.
- `compression`: `number` - Compression 0..1 (0 = fully extended, 1 = bottomed out).
- `position`: `vector` - World-space contact point in metres (the mount point while airborne).
- `spin`: `number` - Visual spin angle in radians, accumulated from the wheel's angular velocity.
- `slip_ratio`: `number` - Longitudinal slip ratio: positive spins, negative locks under braking. Read-only.
- `slip_angle`: `number` - Slip angle in radians: the angle between the wheel's heading and its velocity. Read-only.

### `DrivetrainSpec` (type)

```luau
type DrivetrainSpec = { torque: { TorquePointSpec }?, idle_rpm: number?, redline_rpm: number?, gears: { number }?, reverse: number?, final_drive: number?, up_rpm: number?, down_rpm: number?, manual: boolean?, clutch: number?, differential: ("open" | "limited_slip")?, limited_slip_bias: number?, wheel_inertia: number?, front_tire: TireSpec?, rear_tire: TireSpec?, anti_roll_front: number?, anti_roll_rear: number?, downforce: number?, abs: boolean?, traction_control: boolean?, }
```

Engine, gearbox, differential, tyres and aero. A vehicle without this table keeps the simple force model.

- `torque`: `{ TorquePointSpec }?` - Engine torque curve, sorted by rpm. Default: 220 N*m at 1000 rpm up to 220 at 7000 rpm.
- `idle_rpm`: `number?` - Idle engine speed in rpm. Default 850.
- `redline_rpm`: `number?` - The rev limiter cuts fuel above this engine speed in rpm. Default 7000.
- `gears`: `{ number }?` - Forward gear ratios, first (shortest) first. Default { 3.8, 2.4, 1.7, 1.3, 1.05, 0.85 }.
- `reverse`: `number?` - Reverse gear ratio. Default 3.5.
- `final_drive`: `number?` - Final-drive ratio between the gearbox and the wheels. Default 3.4.
- `up_rpm`: `number?` - An automatic upshifts above this engine speed. Default 6200.
- `down_rpm`: `number?` - An automatic downshifts below this engine speed. Default 2400.
- `manual`: `boolean?` - `Vehicle:shift` is the only way to change gear. Default false (automatic).
- `clutch`: `number?` - How much engine torque reaches the gearbox, 0..1. Default 1.
- `differential`: `("open" | "limited_slip")?` - `"open"` splits axle torque equally; `"limited_slip"` sends more to the slower wheel. Default "open".
- `limited_slip_bias`: `number?` - Share of the axle torque a limited slip may move to the slower wheel, 0..0.5. Default 0.4.
- `wheel_inertia`: `number?` - Wheel moment of inertia in kg*m^2: a heavier wheel spins up and locks slower. Default 2.5.
- `front_tire`: `TireSpec?` - Tyre of the front axle. Omitted keys keep the default tyre.
- `rear_tire`: `TireSpec?` - Tyre of the rear axle: a low `d` here makes the car drift. Omitted keys keep the default tyre.
- `anti_roll_front`: `number?` - Anti-roll bar stiffness of the front axle in N per unit compression difference. Default 0.
- `anti_roll_rear`: `number?` - Anti-roll bar stiffness of the rear axle in N per unit compression difference. Default 0.
- `downforce`: `number?` - Downforce in N per (m/s)^2 of forward speed, applied down the body's -Y. Default 0.
- `abs`: `boolean?` - ABS keeps a braking wheel at its peak-grip slip instead of locking. Default false.
- `traction_control`: `boolean?` - Traction control cuts engine torque when a driven wheel spins. Default false.

### `TireSpec` (type)

```luau
type TireSpec = { b: number?, c: number?, d: number?, e: number?, longitudinal_b: number?, load_sensitivity: number?, }
```

A simplified Pacejka tyre for one axle. Peak grip is `d` times the wheel load; the shape is `b`, `c`, `e`.

- `b`: `number?` - Lateral stiffness: how fast side force builds with slip angle. Default 10.
- `c`: `number?` - Shape factor: the force peaks near 15 degrees and keeps most grip past it. Default 1.3.
- `d`: `number?` - Peak friction coefficient (times the load gives peak force). Lower on the rear drifts. Default 1.
- `e`: `number?` - Curvature: 1 keeps the curve flat past the peak, lower falls off faster. Default 0.97.
- `longitudinal_b`: `number?` - Longitudinal stiffness: how fast drive/brake force builds with slip ratio. Default 12.
- `load_sensitivity`: `number?` - Peak grip lost per unit of load above the wheel's nominal load. Default 0.12.

### `TorquePointSpec` (type)

```luau
type TorquePointSpec = { rpm: number?, torque: number?, }
```

One engine torque curve point: torque in N*m at an engine speed.

- `rpm`: `number?` - Engine speed in rpm. Default 1000.
- `torque`: `number?` - Crank torque at that speed in N*m. Default 220.


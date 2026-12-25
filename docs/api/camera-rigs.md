# Camera and camera rigs

> The camera, camera objects, and follow / orbit rigs with damping, collision, transitions and shake.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## The camera and camera objects

`camera` is the scene's one render camera. A scene file can also hold an object with a `camera` component
(`[node.camera]`: `fov`, `near`, `far`, `ortho`, `active`; the position and rotation are the object's transform). When there
is one, the `camera` global and the object stay in step: loading the scene moves `camera` to the object, and
`camera.position = ...`, `camera.fov = ...`, `camera:look_at(...)` change the object, so `scene.save` writes them. Moving the
object itself (`find("Cam").position = ...`) moves `camera` at the end of `update` and of `late_update`. With several camera
objects the first **active** one (in the order they were created / loaded) is used; `active = false` hands over to the next.
A scene with no camera object behaves exactly as before. There is no `obj.fov`: scripts use the `camera` global.

## Camera rigs

`camera.rig(opts)` makes an authorable rig that drives the camera until it is stopped:

```lua
local rig = camera.rig({
    mode = "follow", target = player, offset = vec3(0, 2, 6),
    damping = 0.15, look_damping = 0.08, look_ahead = 0.2,
    collision = true, transition = 1,
})
rig:shake(0.6)                         -- a hit: deterministic trauma shake
rig:set({ mode = "orbit", distance = 7, yaw = 30, pitch = 25 })
rig:stop()                             -- the camera stays where it is
```

`follow` sits at `target + offset` and looks at the target (ahead by `look_ahead` seconds of its velocity). `orbit`
circles it at `distance`, `yaw` and `pitch` (degrees; limits clamp them). `follow` damps with `1 - exp(-dt / tau)`
(`damping`, `look_damping`), so it behaves the same at any frame rate; `orbit` has no damping: it turns with its target
every frame. `collision` raycasts from the target against physics bodies and pulls the camera short of a wall (a mesh
without a `body` does not block it; give walls `body = "static"`);
`transition` eases from the camera that was showing over the given seconds with smoothstep; `shake` adds a
trauma-based offset whose noise is seeded per rig (`seed`), so the same seed and inputs give the same camera.
A new `camera.rig` replaces the old rig and makes its handle stale. The rig runs after `late_update`, so it follows
the final position of the frame, and it wins over an active camera object. `rig:set` takes the same keys.

## Several cameras

`cameras.add({...})` draws the scene once more, into a texture or over a part of the screen.

```lua
local monitor = Texture.target(512, 288)
cameras.add({ position = vec3(6, 5, 6), rotation = vec3(-0.5, 0.8, 0), target = monitor, every = 2 })
spawn(Mesh.quad(3.2, 1.8), Material.texture(monitor):with_unlit(), { position = vec3(0, 2, -3) })

camera.rect = { 0, 0, 0.5, 1 }                                          -- split screen: the main camera on the left
local second = cameras.add({ rect = { 0.5, 0, 0.5, 1 }, object = player2, position = vec3(0, 3, 6), effects = true })
second:look_at(player2)
```

With `object` the camera moves with that object and `position` / `rotation` are relative to it. `every = n` draws every n-th
frame. Every camera costs about as much as drawing the scene again at its size, so small targets are cheap and a second full screen
is not. The 2D canvas (`draw`, `ui`) goes over all cameras. `graphics.taa`, GPU culling and the refresh of light and
reflection probes stay with the main camera; a camera with `effects` uses FXAA in place of TAA. Flat mirrors
(`mat:with_mirror()`) work for every camera, each with pictures of its own; `mirrors = false` saves them where nobody looks
closely. Extra cameras are not part of the scene file and are removed on restart.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `Camera` (class)

```luau
camera.rect: { number }?
camera.layers: Layers
camera.position: vector
camera.x: number
camera.y: number
camera.z: number
camera.rotation: vector
camera.quat: Quat
camera.fov: number
camera.near: number
camera.far: number
camera.ortho: number?
camera:look_at(target: vector | Object)
camera:world_to_screen(pos: vector | Object) -> (number?, number?, number?)
camera:screen_to_ray(x: number?, y: number?) -> (vector, vector)
camera:translate(delta: vector)
camera:forward() -> vector
camera:right() -> vector
camera:up() -> vector
camera:rig(opts: CameraRigSpec) -> CameraRig
```

- `rect`: part of the screen the main camera draws to, `{ x, y, width, height }` as shares of it; nil = all of it (split screen)
- `layers`: render layers this camera shows: numbers 1 to 32, "all" or "none"
- `quat`: The same turn as a Quat, without the jumps of Euler angles; Euler angles are taken too.
- `rig`: Makes a camera rig the one that drives the camera and returns its handle. A new call replaces the old rig.

### `camera` (value)

```luau
camera: Camera
```

The scene's camera. A loaded scene can contain an object with a `camera` component (`[node.camera]`); then this camera
follows the first active one and writing to it (`camera.position = ...`, `camera.fov = ...`) moves/changes that object,
so `scene.save` writes the new values. Without a camera object it is the free camera it always was.

### `CameraRig` (class)

A camera rig returned by `camera.rig`. It updates once per frame after `late_update`, then writes the scene camera.

```luau
cameraRig:set(opts: CameraRigSpec)
cameraRig:shake(trauma: number)
cameraRig:stop()
```

- `set`: Changes the rig; the same keys as CameraRigSpec (`mode` and `target` optional). Unknown keys are errors.
- `shake`: Adds 0..1 trauma: the rig shakes deterministically and the trauma decays every frame.
- `stop`: Stops the rig; the camera stays where it is and this handle becomes stale.

### `CameraRigSpec` (type)

```luau
type CameraRigSpec = { mode: ("follow" | "orbit")?, target: Object?, offset: vector?, damping: number?, look_damping: number?, look_ahead: number?, distance: number?, yaw: number?, pitch: number?, min_pitch: number?, max_pitch: number?, min_distance: number?, max_distance: number?, collision: boolean?, collision_radius: number?, transition: number?, shake_amplitude: number?, shake_rotation: number?, shake_decay: number?, shake_frequency: number?, seed: number?, }
```

Options of `camera.rig` and `rig:set`. Omitted keys keep the current value (and the defaults below on a new rig).

- `mode`: `("follow" | "orbit")?` - "follow" (default) keeps the camera at target + offset; "orbit" circles the target.
- `target`: `Object?` - Object to follow. Required on the first call; `rig:set` keeps it when omitted.
- `offset`: `vector?` - Follow: world offset from the target. Default vec3(0, 0, 0).
- `damping`: `number?` - Follow: position smoothing time constant in seconds; 0 = instant. Default 0.15.
- `look_damping`: `number?` - Follow: smoothing of the look point in seconds; 0 = instant. Default 0.
- `look_ahead`: `number?` - Follow: how many seconds of the target's velocity the look point leads by. Default 0.
- `distance`: `number?` - Orbit: distance from the target in metres. Default 6.
- `yaw`: `number?` - Orbit: horizontal angle in degrees; 0 = behind the target on +Z. Default 0.
- `pitch`: `number?` - Orbit: pitch above the target in degrees. Default 20.
- `min_pitch`: `number?` - Orbit: lowest pitch in degrees. Default -85.
- `max_pitch`: `number?` - Orbit: highest pitch in degrees. Default 85.
- `min_distance`: `number?` - Orbit: closest distance in metres. Default 0.5.
- `max_distance`: `number?` - Orbit: farthest distance in metres. Default 100.
- `collision`: `boolean?` - Pull the camera toward the target when geometry sits between them. Default false.
- `collision_radius`: `number?` - Space kept from that geometry in metres. Default 0.2.
- `transition`: `number?` - Blend from the camera that was showing over this many seconds (smoothstep). Default 0 = instant.
- `shake_amplitude`: `number?` - Shake at full trauma: offset in metres (default 0.12) and rotation in degrees (default 2).
- `shake_rotation`: `number?`
- `shake_decay`: `number?` - Trauma lost per second (default 1.5) and noise samples per second (default 10).
- `shake_frequency`: `number?`
- `seed`: `number?` - Noise seed: the same seed and inputs shake identically. Default 0.

### `cameras` (table)

More cameras: a security monitor, a mirror, a map, split screen. Each draws the scene once more. Removed on restart.

```luau
cameras.add(opts: CameraOptions) -> ExtraCamera
cameras.clear()
cameras.count() -> number
```

### `ExtraCamera` (class)

A camera besides the main one. Its fields are those of CameraOptions and can be read and changed at any time.

```luau
extraCamera.alive: boolean
extraCamera.position: vector
extraCamera.rotation: vector
extraCamera.fov: number
extraCamera.near: number
extraCamera.far: number
extraCamera.ortho: number?
extraCamera.layers: Layers
extraCamera.object: Object?
extraCamera.target: Texture?
extraCamera.rect: { number }?
extraCamera.enabled: boolean
extraCamera.every: number
extraCamera.effects: boolean
extraCamera.mirrors: boolean
extraCamera.background: ColorLike?
extraCamera.order: number
extraCamera:look_at(target: vector | Object)
extraCamera:world_to_screen(pos: vector | Object) -> (number?, number?, number?)
extraCamera:screen_to_ray(x: number?, y: number?) -> (vector?, vector?)
extraCamera:remove() -> boolean
```

- `world_to_screen`: pixels of the screen, or of the texture the camera draws into; nothing behind the camera
- `remove`: false when it was already gone

### `CameraOptions` (type)

```luau
type CameraOptions = { position: vector?, rotation: vector?, fov: number?, near: number?, far: number?, ortho: (number | false)?, layers: Layers?, object: Object?, target: Texture?, rect: { number }?, enabled: boolean?, every: number?, effects: boolean?, mirrors: boolean?, background: ColorLike?, order: number?, }
```

- `position`: `vector?` - pose in the world, or relative to `object`; rotation in radians like `object.rotation`
- `rotation`: `vector?`
- `fov`: `number?` - degrees, vertical field of view
- `near`: `number?`
- `far`: `number?`
- `ortho`: `(number | false)?`
- `layers`: `Layers?`
- `object`: `Object?` - the camera moves with this object
- `target`: `Texture?` - draw into this `Texture.target(width, height)`
- `rect`: `{ number }?` - or over a part of the screen, `{ x, y, width, height }` as shares of it (default all of it)
- `enabled`: `boolean?`
- `every`: `number?` - draw every n-th frame only (default 1)
- `effects`: `boolean?` - run the post effects of `graphics` on this picture too (default false)
- `mirrors`: `boolean?` - flat mirrors show what this camera sees in them (default true); each of them draws the scene once more
- `background`: `ColorLike?` - color behind the scene instead of the sky; a transparent one leaves a texture empty there
- `order`: `number?` - views over the screen are drawn from the lowest to the highest


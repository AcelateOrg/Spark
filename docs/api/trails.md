# Trails, lines and splines

> Camera-facing and ground ribbons, standalone polylines, smooth splines, path following and extruded meshes.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Trails, lines and splines

A trail samples an object's world position every frame and draws the recent samples as one ribbon that narrows and
fades towards its tail. It is a component (`obj:trail(spec)` or `trail.attach(obj, spec)`), so `[node.trail]` in a
scene starts one with no script. Camera-facing trails suit sword swings and sparks; ground-aligned ones suit skid
marks and footprints.

```luau
local sword = spawn(Mesh.cube(0.1), "#c0c0c8")
sword:trail({ length_seconds = 0.35, width = 0.25, color = "cyan" })

local car = spawn(Mesh.box(2, 0.5, 4), "red")
car:trail({
    length_seconds = 2, width = 0.35, width_end = 0.3, min_distance = 0.1,
    color = "black", color_end = Color.rgba(0, 0, 0, 0), align = "up",
})
```

- `length_seconds` is how long a sample stays (default 0.5); `width` and `width_end` are the widths in metres at the
  head and the tail (defaults 0.2 and 0). `color` and `color_end` fade the ribbon, `texture` maps U across it and V
  along it, and `min_distance` (default 0.05 m) drops samples that would not add shape.
- `align = "view"` turns the ribbon towards the camera (the default); `align = "up"` lays it flat on the ground.
- The handle writes the component, so the scene saves the look: `t.length_seconds`, `t.width`, `t.width_end`,
  `t.min_distance`, `t.color`, `t.color_end`, `t.texture`, `t.align` and `t.emitting` are writable, while `t.count` is
  the number of samples right now. `t.emitting = false` stops new samples and lets the rest fade; `t:remove()` drops the
  trail. `trail.of(obj)` returns the handle of a trail an object already has.
- The samples and the drawn ribbon are runtime state: a saved trail starts empty and fills as the object moves.

`line.create(points, spec)` draws a standalone polyline in world space (`2` to `1024` points, one fewer for a loop);
`line:set_points` replaces them. `width` (default 0.1), `color` (white), `loop` (false; needs three points) and
`texture` describe the ribbon,
and `camera_facing = false` lays it on the ground. Debug paths, roads and map routes use it when nothing follows an
object.

A spline is a smooth curve through points; both `"catmull"` and `"bezier"` kinds pass through every authored point.
`Spline.new(points, { closed = false, kind = "catmull" })` returns a handle; editing its `points`, `closed` or `kind`
never changes a path that is already running.

```luau
local curve = Spline.new({
    vec3(-6, 0, 0), vec3(-2, 3, 0), vec3(2, 3, 0), vec3(6, 0, 0),
}, { kind = "catmull" })

local ball = spawn(Mesh.sphere(0.3), "orange", { position = curve:point(0) })
path.follow(ball, curve, { speed = 3, loop = true })

local near = curve:closest(ball.position)
local ribbon = spawn(Mesh.extrude(curve, { vec3(-1, 0), vec3(1, 0) }), "gray")
```

- `s:point(t)` and `s:tangent(t)` sample a normalized parameter (`0..1`; a closed curve wraps). `s:length()` is the arc
  length in metres, and `s:at_distance(d)` is the point `d` metres along the curve, which is what constant-speed motion
  needs. `s:closest(p)` returns `{ t, point, distance }`; `t` is the normalized curve parameter, not a distance.
- `path.follow(obj, spline, { speed = 1, loop = false, orient = true })` moves an object at `speed` m/s in the fixed
  simulation step. `orient` turns the object's -Z along the tangent. An open path stops at its end (`finished` holds
  the last pose); `loop` wraps. The follower keeps its own copy of the spline, and its writable `distance` / `speed`
  and `remove()` steer it.
- `Mesh.extrude(spline, profile)` sweeps a 2D cross-section along the curve and returns a static mesh. Two profile points
  make a flat strip (a road; use `{ vec3(-w/2, 0), vec3(w/2, 0) }`); three or more make a closed cross-section (a pipe).
  Profile X is the curve's side, Y its up, and the UV `u` runs around the profile while `v` runs along the curve.
- A scene file authors a spline as `[node.spline]` (see SCENE_FORMAT.md); `Spline.of(obj)` returns it in world space
  (the node transform applied) for `path.follow` and `Mesh.extrude`.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `trail` (table)

Trails: `obj:trail(spec)` or `trail.attach(obj, spec)` makes a ribbon from an object's recent positions.

```luau
trail.attach(obj: Object, spec: TrailSpec) -> Trail
trail.of(obj: Object) -> Trail
```

- `attach`: Gives `obj` a trail (replacing the one it has) and returns its handle. Unknown keys are errors.
- `of`: The trail an object already has, including one authored as [node.trail]; an error when it has none.

### `Trail` (class)

A trail returned by `obj:trail` or `trail.attach`. Its samples are runtime state; the fields edit the component.

```luau
trail.emitting: boolean
trail.count: number
trail.length_seconds: number
trail.width: number
trail.width_end: number
trail.min_distance: number
trail.color: Color
trail.color_end: Color
trail.texture: Texture?
trail.align: TrailAlign
trail:remove() -> boolean
```

- `emitting`: Samples are taken while on; off keeps the remaining ribbon fading out.
- `count`: Samples in the ribbon right now. Read-only.
- `length_seconds`: Seconds a sample stays in the ribbon. Greater than 0.
- `width`: Width at the head and at the tail, in metres.
- `min_distance`: Smallest world distance between two samples, in metres.
- `color`: Color at the head and at the tail.
- `texture`: Texture, or nil for plain white.
- `align`: "view" or "up"; assigning another string is an error.
- `remove`: Removes the trail from its object; false when it was already gone.

### `line` (table)

Standalone polylines: debug paths, roads and markers that do not follow an object.

```luau
line.create(points: { vector }, spec: LineSpec?) -> Line
```

- `create`: Makes a polyline through `points` (2 to 1024 world-space points) and returns its handle.

### `Line` (class)

A standalone polyline returned by `line.create`. The engine rebuilds it when a field changes.

```luau
line.points: { vector }
line.width: number
line.color: Color
line.texture: Texture?
line.loop: boolean
line.camera_facing: boolean
line:set_points(points: { vector })
line:remove() -> boolean
```

- `points`: Points of the polyline, in world space.
- `width`: Width, color, texture and the closed / camera-facing flags.
- `set_points`: Replaces every point; it needs at least 2 and at most 1024 points.
- `remove`: Removes the line; false when it was already gone. A later read or write through this handle is a stale-handle error.

### `Spline` (table)

Splines: smooth curves through points, for paths and extruded meshes.

```luau
Spline.new(points: { vector }, opts: { closed: boolean?, kind: SplineKind? }?) -> Spline
Spline.of(obj: Object) -> Spline
```

- `new`: A curve through `points` (at least 2). `opts.closed` joins the ends; `opts.kind` is "catmull" or "bezier".
- `of`: The spline an object has in world space (its transform applied), including one authored as [node.spline]; an error when it has none.

### `Spline` (class)

A smooth curve through `points`. The handle owns its copy, so editing it never changes a running path follower.

```luau
spline.points: { vector }
spline.closed: boolean
spline.kind: SplineKind
spline:point(t: number) -> vector
spline:tangent(t: number) -> vector
spline:length() -> number
spline:at_distance(distance: number) -> vector
spline:closest(point: vector) -> { t: number, point: vector, distance: number }
spline:set_points(points: { vector })
```

- `points`: Points the curve passes through.
- `closed`: Joins the last point back to the first.
- `kind`: "catmull" or "bezier"; both pass through every point.
- `point`: The point at normalized parameter `t` (0..1; a closed curve wraps).
- `tangent`: The (unnormalized) direction of the curve at `t`.
- `length`: Total arc length, in metres.
- `at_distance`: The point `distance` metres along the curve; a closed curve wraps and an open one clamps to its ends.
- `closest`: The closest point on the curve: `{ t, point, distance }`, where `t` is the normalized curve parameter.
- `set_points`: Replaces every point (at least 2).

### `path` (table)

Paths: move objects along a spline at a constant speed in the fixed simulation step.

```luau
path.follow(obj: Object, spline: Spline, opts: { speed: number?, loop: boolean?, orient: boolean? }?) -> PathFollow
```

- `follow`: Moves `obj` along `spline`. `speed` is m/s (default 1), `loop` restarts at the end, and `orient` (default true) turns the object's -Z along the curve.

### `PathFollow` (class)

A running `path.follow`. `distance` and `speed` are writable; an open path sets `finished` at its end.

```luau
pathFollow.distance: number
pathFollow.speed: number
pathFollow.finished: boolean
pathFollow:remove() -> boolean
```

- `distance`: Meters travelled so far. Assigning a value moves the object there on the next fixed step.
- `speed`: Speed in m/s; NaN and infinity are errors.
- `finished`: An open path reached its end and holds its last pose. Read-only.
- `remove`: Stops the follower; false when it was already gone. A later read or write through this handle is a stale-handle error.

### `TrailSpec` (type)

```luau
type TrailSpec = { length_seconds: number?, width: number?, width_end: number?, color: any?, color_end: any?, texture: (Texture | string)?, min_distance: number?, align: TrailAlign?, }
```

Options of `obj:trail(spec)`, `trail.attach` and `[node.trail]`. Omitted keys use the defaults below.

- `length_seconds`: `number?` - Seconds a sample stays in the ribbon. Greater than 0. Default 0.5.
- `width`: `number?` - Width at the head, in metres. At least 0. Default 0.2.
- `width_end`: `number?` - Width at the tail, in metres (0 = a point). At least 0. Default 0.
- `color`: `any?` - Color at the head. Default white.
- `color_end`: `any?` - Color at the tail: usually the same color with alpha 0. Default transparent white.
- `texture`: `(Texture | string)?` - Texture (U across the ribbon, V along it) or an image path; no texture = plain white. Default none.
- `min_distance`: `number?` - Smallest world distance between two samples, in metres. Larger values use fewer points. At least 0. Default 0.05.
- `align`: `TrailAlign?` - "view" turns the ribbon towards the camera; "up" lays it flat on the ground (skid marks, footprints). Default "view".

### `LineSpec` (type)

```luau
type LineSpec = { width: number?, color: any?, loop: boolean?, texture: (Texture | string)?, camera_facing: boolean?, }
```

Options of `line.create`. Omitted keys use the defaults below.

- `width`: `number?` - Width of the ribbon, in metres. At least 0. Default 0.1.
- `color`: `any?` - Color of the ribbon. Default white.
- `loop`: `boolean?` - Joins the last point back to the first (needs three or more points). Default false.
- `texture`: `(Texture | string)?` - Texture (U across the ribbon, V along it) or an image path; no texture = plain white. Default none.
- `camera_facing`: `boolean?` - The ribbon faces the camera; false lays it flat on the ground. Default true.

### `TrailAlign` (type)

```luau
type TrailAlign = "view" | "up"
```

How a ribbon faces the camera.

### `SplineKind` (type)

```luau
type SplineKind = "catmull" | "bezier"
```

How the spans of a spline are interpolated. Both kinds pass through every point.


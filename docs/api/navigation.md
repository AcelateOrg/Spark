# Navigation and agents

> Bake grids and meshes, find paths, steer walkers, mark areas and cross runtime links.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Navigation (nav)

```lua
nav.bake({ min = vec3(-30, -1, -30), max = vec3(30, 10, 30), cell = 0.5, radius = 0.4, height = 1.8, layers = "level" })
nav.go(enemy, player, { speed = 3 })
```

- `nav.bake(opts)` -> number of walkable places: rays and the agent's capsule are tested against the physics bodies inside
  `min`..`max` (defaults: 20 m around the origin), several floors included. `cell` 0.5 m, `step` 0.4 m, `slope` 50 degrees (in radians).
  `layers` / `ignore` as in physics queries: leave characters and things that move out. Bodies spawned, moved or
  destroyed in the same frame count. Bake again when the level changes.
- `nav.world(opts)` is `nav.bake` for a large world, up to 400 million cells. It returns at once and bakes tiles of 64 x 64
  cells while the game runs, near the camera and the agents first; `speed` is the number of tiles per fixed step (2).
  `wait = true` bakes everything before it returns, for a loading screen: 4 million cells take about a second. `nav.ready()`
  is the baked share, 0 to 1; places in tiles that are not baked cannot be reached yet. Long ways are searched over
  tiles first and walked out in detail as the agent goes, so they may be a little longer than the shortest. Trees and other
  solid instances count even far from the camera. Sculpted terrain is baked again by itself; after other
  changes call `nav.refresh(min, max)`.
- **Units of several sizes** need a surface each: `nav.bake({ ..., radius = 1.5, height = 3.5, name = "big" })` (also
  `nav.bake_mesh` and `nav.world`) makes one beside the main one. Its name is the `mode` of `nav.path` and `nav.nearest` and
  the `surface` of `nav.go`; a `nav_agent` component has it as `surface`. Links, prices and carving obstacles count for all
  of them; an obstacle keeps more room for wider units. At most 15.
- `nav.path(from, to)` -> corners (points) or nil; `nav.nearest(point, reach=5)` -> walkable point or nil
- `nav.go(obj, target, { speed = 3, radius = 0.4, stop = 0.1, turn = true, avoidance_priority = 0.5 })` -> false when
  there is no way. `max_speed` is another name for `speed`. The object walks in `fixed_update`, keeps away from other
  walkers; 0 gives way, 1 keeps its line. With a (kinematic) body it moves like `obj:move`. `nav.walking(obj)`,
  `nav.arrived(obj)`, `nav.stop(obj)`. Call `nav.go` again for a target that moves (a few times per second).
  If a new obstacle or removed link blocks the only path, both `walking` and `arrived` are false. The saved
  goal is retried when the route reopens. Call `nav.stop(obj)` to abandon it.
  For objects with `[node.nav_agent]` or `[node.nav_obstacle]`, `nav.go` and `nav.obstacle` use the component for
  omitted options (`priority` maps to `avoidance_priority`). An explicit option, even false or zero, overrides only
  that call. Adding a component alone does not start walking or register an obstacle.

`nav.bake_mesh(opts)` uses the same bounds, clearance, slope, layers and vertical step settings, but returns a
polygon count. It merges equal-height walkable samples and tests clearance between cells before connecting them.
Routes search those connected polygons, then take corners through the actual shared edges. Bake at a resolution
fine enough to capture the narrow passages and slopes in the level; this is a heightfield bake, not arbitrary
surface traversal. Re-bake if the static level changes. The previous mesh remains usable if a bake fails.

- `areas = { { name = "mud", min = vec3(...), max = vec3(...), cost = 4 } }` paints volumes in world space. The
  default distance cost is 1; later volumes win. Cost multipliers (0.01 to 1000) affect route selection, not speed.
- `links = { { from = vec3(...), to = vec3(...), bidirectional = false, cost = 1 } }` adds authored connections.
  Anchors must be near baked polygons. The agent travels a straight 3D segment without ground snap on a link, so
  place links only where that motion is allowed. Moving platforms and other custom link behavior are game logic.
- The last successful bake is the default. Both surfaces remain available: pass `"mesh"` or `"grid"` as the last
  argument to `nav.nearest`/`nav.path` or set `mode` in `nav.go`. Re-baking a surface stops only its old agents.
  Mesh agents use an empty/visual object or a kinematic body, not a dynamic or 2D body. Local avoidance works for
  both surface types. Give groups separate goals instead of ordering them all to stand at one point.
- `nav.polygons(first?, count?)` gives polygon vertices and area labels for debug overlays; `nav.route(obj)`
  gives the corners still ahead. See the enemies recipe for agents that follow a moving target.
- `nav.obstacle(obj, { carve = false, radius = 0 })` makes a dynamic obstacle: other agents steer around its current
  bounds. `carve` also cuts the baked surface where it stands, so a crate or a closing door removes walkable places
  without a rebake; moving the object moves the cut. `nav.unobstacle(obj)` restores the surface. This is local repair,
  not a bake: bake again when the static level changes.
- `nav.link(from, to, { bidirectional = true, cost = 1, on_traverse })` adds a runtime connection between two points,
  for example a gap, a ladder or a lift. It joins the grid or mesh search and returns a handle; `nav.unlink(handle)`
  removes it. The agent crosses the straight 3D segment without a ground snap, so only link places where that motion is
  allowed. `on_traverse(object, link)` runs once per crossing, on the next fixed step, after the object has left the
  link's exit corner. Handles survive a rebake of the same surface.
- `nav.mark(name, min, max)` paints a world-space volume; `nav.area(name, cost)` sets its distance multiplier (0.01 to
  1000, 1 is the default road). Paths avoid expensive areas and prefer cheap ones; later volumes win overlaps. Both
  surfaces use the mark; call `nav.mark` again after a rebake.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `nav` (table)

Walkable places of the level (made from its physics bodies), paths and walking objects.

```luau
nav.bake(opts: { min: vector?, max: vector?, cell: number?, radius: number?, height: number?, step: number?, slope: number?, ignore: Object?, layers: (string | { string })?, name: string?, }) -> number
nav.world(opts: { min: vector?, max: vector?, cell: number?, radius: number?, height: number?, step: number?, slope: number?, ignore: Object?, layers: (string | { string })?, name: string?, wait: boolean?, speed: number?, }) -> number
nav.ready() -> number
nav.refresh(min: vector | Object, max: vector | Object) -> number
nav.bake_mesh(opts: { min: vector?, max: vector?, cell: number?, radius: number?, height: number?, step: number?, slope: number?, ignore: Object?, layers: (string | { string })?, name: string?, areas: { NavArea }?, links: { NavLink }?, }) -> number
nav.polygons(first: number?, count: number?) -> { { vertices: { vector }, area: string } }
nav.path(from: vector | Object, to: vector | Object, mode: NavMode?) -> { vector }?
nav.nearest(point: vector | Object, reach: number?, mode: NavMode?) -> vector?
nav.go(object: Object, target: vector | Object, opts: { speed: number?, max_speed: number?, radius: number?, stop: number?, turn: boolean?, avoidance_priority: number?, mode: NavMode?, surface: NavMode?, }?) -> boolean
nav.route(object: Object) -> { vector }?
nav.stop(object: Object) -> boolean
nav.arrived(object: Object) -> boolean
nav.walking(object: Object) -> boolean
nav.obstacle(object: Object, opts: { carve: boolean?, radius: number?, pad: number? }?) -> boolean
nav.unobstacle(object: Object) -> boolean
nav.link(from: vector | Object, to: vector | Object, opts: { bidirectional: boolean?, cost: number?, on_traverse: ((object: Object, link: number) -> ())?, }?) -> number
nav.unlink(id: number) -> boolean
nav.area(name: string, cost: number) -> boolean
nav.mark(name: string, min: vector, max: vector) -> boolean
```

- `world`: A grid for a large world, up to 400 million cells, baked tile by tile: near the camera and the agents first, `speed` tiles per fixed step (default 2), or everything now with `wait`. Returns the number of tiles.
- `ready`: Share of the surface that is baked, 0..1.
- `refresh`: Bakes the tiles of `nav.world` that touch a box again. Returns their number. Sculpted terrain is noticed by itself.
- `bake_mesh`: Bake merged polygons, clearance-tested portals and authored traversals. Does not overwrite the grid.
- `polygons`: Inspect up to 4096 baked polygons by 1-based index, for debug drawing.
- `route`: Remaining world-space waypoints of the object's trip; nil if it has no agent.
- `obstacle`: A dynamic obstacle: agents steer around it; `carve` also cuts the baked surface where it stands (moving the object moves the cut). `radius`/`pad` add clearance around its bounds (m).
- `unobstacle`: Stops treating the object as an obstacle; a carved surface is restored. False when it was not one.
- `link`: A runtime link between two points; works on both surfaces and joins islands. `on_traverse(object, link)` runs once per crossing, on the next fixed step. Returns the handle, or errors when a point is off the surface.
- `unlink`: Removes a runtime link by handle; false when it was already gone.
- `area`: Sets the distance multiplier (0.01 to 1000) of a painted area name; false when no painted area has that name yet.
- `mark`: Paints a world-space volume with an area name: paths pay its price inside it. Later volumes win overlaps.

### `NavMode` (type)

```luau
type NavMode = "grid" | "mesh" | string
```

The kind of the main surface, or the name another one was baked with.

### `NavArea` (type)

```luau
type NavArea = { name: string, min: vector, max: vector, cost: number? }
```

- `name`: `string`
- `min`: `vector`
- `max`: `vector`
- `cost`: `number?`

### `NavLink` (type)

```luau
type NavLink = { from: vector, to: vector, bidirectional: boolean?, cost: number? }
```

- `from`: `vector`
- `to`: `vector`
- `bidirectional`: `boolean?`
- `cost`: `number?`


# Streamed worlds

> A folder of `.scene` cells loaded around the camera: split a level, budget loading, cell events, stats and a moving origin for huge maps.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Streamed worlds

A big level can be a folder of square cells instead of one scene. `world.stream({ folder = "world", radius = 2 })`
keeps the cells within two cells of the camera loaded, instantiates at most one cell per frame (unless `budget` says
more) and unloads a cell only once it is more than one cell beyond the radius. Every node of a cell is a child of one
cell root, so unloading a cell is one subtree.

`world/world.toml` holds the cell size:

```toml
[world]
cell_size = 64
```

`world/persistent.scene` is loaded once and always stays (the environment and anything that must never unload).
`world/cell_X_Z.scene` holds the nodes whose **world** position is in that cell: `floor(x / cell_size)` on X and
`floor(z / cell_size)` on Z.

Split a big scene into these files with the CLI (deterministic, node ids are kept):

```sh
spark world split levels/big.scene --cell 64 --out world
```

A node whose parent lands in another cell becomes a root of its cell file and its world transform is baked into its
`transform`; sibling nodes in one cell keep their parent. The split writes `world.toml`, `persistent.scene` and one
`cell_X_Z.scene` per non-empty cell, and removes stale cells of an older split.

```lua
world.stream({ folder = "world", radius = 2, budget = 1 })
world.on("cell_loaded", function(cell) print("loaded", cell.file) end)
world.on("cell_unloaded", function(cell) print("unloaded", cell.file) end)
for _, cell in world.cells() do print(cell.x, cell.z, cell.file) end
local stats = world.stats()   -- same numbers as the `stream` member of spark bench/report --json
```

- `world.stream(opts?)` loads cells around the camera, or around `opts.target` (an object). `radius` 0..64 (default 2),
  `budget` 1..64 cells per frame (default 1).
- Reading, parsing, prefab expansion and decoding of plain textures and model files happen on a background thread;
  the frame thread attempts at most `budget` installations and checks at most 64 new paths per frame. Jumping to
  another area cancels irrelevant work. Returning to a cell never installs a late result from an earlier visit.
  A `guid:` asset reference is resolved when
  the cell is instantiated.
- `world.on("cell_loaded" | "cell_unloaded", fn, opts?)` gives the handler `{ x, z, file }`. Both are ordinary events,
  so priorities, `owner` and `once` work like every other `on`.
- `world.cells()` lists the loaded cells in X then Z order; `world.stats()` returns the counters
  (`cells_loaded`, `cells_loading`, `cells_pending`, `loads`, `unloads`, `errors`, `max_cells_per_frame`).
- Far from the origin positions lose precision: at 10 km they move in steps of 1 mm, at 100 km of 8 mm, and things shake.
  `world.auto_shift(4096)` moves the origin to the camera whenever it is farther away than that; `world.shift(offset)` does it
  at a moment the game picks. The origin moves in whole steps of 1024 m at the start of the next frame, and everything the
  engine knows moves with it: objects, bodies and joints, particles, water, navigation, sounds, tweens. Nothing jumps on screen.
- What a script remembers is its own business: `world.on("origin_shifted", function(by) spawn_point += by end)`.
  `world.origin()` is where the origin is now, so `position + world.origin()` is the place on the map. Scene files, saves of
  a scene and `net.replicate` use places on the map; positions in your own messages and saves need `world.origin()` added.
  `world.offset(obj)` is the same for the `position` of one object: zero when a parent carries it.
- `world.stop()` unloads every cell (objects of `persistent.scene` stay) and clears the stream.
- Desktop players can stream directly from a packed executable. Include the world folder in the build. Missing
  cells, the optional manifest and the persistent scene are not borrowed from loose files beside the executable.
  Web players cannot run the background cell loader.
- A cell that is missing is empty; a cell that fails to parse or instantiate is logged, counted in `errors` and not
  retried while the stream lives. Assets only a cell added are freed when it unloads (pinned and still-used ones stay).

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `world` (table)

A world of `cell_X_Z.scene` files around the camera. The folder also has `world.toml` (cell size) and
`persistent.scene` (always loaded). Split a big scene with `spark world split big.scene --cell 64`.

```luau
world.stream(options: WorldStreamOptions?)
world.stop()
world.cells() -> { WorldCell }
world.stats() -> WorldStreamStats
world.shift(to: vector) -> vector
world.auto_shift(distance: number?)
world.origin() -> vector
world.offset(obj: Object | Camera) -> vector
world.on(event: string, fn: ((cell: WorldCell) -> ()) | ((by: vector) -> ()), opts: ListenerOptions?) -> Listener
```

- `stream`: Loads cells within `radius` of the camera (or `target`) and unloads them beyond radius + 1. Loading happens on a background thread; a frame instantiates at most `budget` cells. Calling it again with the same folder and cell size only changes the options. Desktop players read cells directly from the packed game; Web has no cell worker.
- `stop`: Stops the stream, unloads every cell and clears the stats. Objects of `persistent.scene` stay.
- `cells`: The loaded cells, in X then Z order.
- `stats`: The counters of the stream now.
- `shift`: Asks to move the origin of the world to `to` (a position of today). It moves at the start of the next frame, in whole steps of 1024 m; the answer is how far it will move.
- `auto_shift`: Moves the origin to the camera whenever it is farther away than `distance` metres (at least 1024). nil or 0 = off.
- `origin`: Where the origin is on the map: add it to a position to get a place that never changes.
- `offset`: What to add to `obj.position` to get its place on the map; zero for an object that its parent carries.
- `on`: Listens for "cell_loaded" / "cell_unloaded" (the handler gets a WorldCell) or "origin_shifted" (it gets the vector to add to every position the script remembers). Other names are an error.

### `WorldCell` (type)

```luau
type WorldCell = { x: number, z: number, file: string, }
```

One loaded cell of a streamed world.

- `x`: `number` - Cell X index: the cell covers [x * cell_size, (x + 1) * cell_size).
- `z`: `number` - Cell Z index.
- `file`: `string` - Game-relative file of the cell, e.g. "world/cell_1_-2.scene".

### `WorldStreamOptions` (type)

```luau
type WorldStreamOptions = { folder: string?, radius: number?, budget: number?, target: Object?, }
```

- `folder`: `string?` - Folder with `world.toml`, `persistent.scene` and `cell_X_Z.scene` files. Default "world".
- `radius`: `number?` - Cells around the center to keep loaded (Chebyshev); 2 loads a 5x5 square. 0..64, default 2.
- `budget`: `number?` - Cells instantiated per frame at most. 1..64, default 1.
- `target`: `Object?` - Follow this object instead of the camera.

### `WorldStreamStats` (type)

```luau
type WorldStreamStats = { active: boolean, folder: string, cell_size: number, radius: number, budget: number, cells_loaded: number, cells_loading: number, cells_pending: number, loads: number, unloads: number, errors: number, max_cells_per_frame: number, }
```

What a streamed world is doing now; also the `stream` member of `spark bench --json` / `spark report --json`.

- `active`: `boolean`
- `folder`: `string`
- `cell_size`: `number` - Cell size in meters.
- `radius`: `number`
- `budget`: `number`
- `cells_loaded`: `number` - Cells whose objects are in the scene.
- `cells_loading`: `number` - Cells being read and decoded on the background thread.
- `cells_pending`: `number` - Cells that are needed but not requested yet.
- `loads`: `number` - Cells that finished loading since the stream started.
- `unloads`: `number` - Cells unloaded since the stream started.
- `errors`: `number` - Cell files that could not be read, parsed or instantiated.
- `max_cells_per_frame`: `number` - The most cells one frame instantiated (never more than `budget`).


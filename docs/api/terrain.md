# Terrain

> Scene heightmaps and `terrain.create`: chunked LOD, height sampling, sculpting and collision.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Terrain

### A heightmap in a scene

Use a `terrain` component for a surface owned by a scene. This is a node excerpt inside
a `.scene` file (project-relative path, not relative to the scene file):

```toml
[[node]]
id = "ridge"
name = "Ridge"
[node.terrain]
width = 64
depth = 48
height_scale = 12.75
chunk_size = 16
heightmap = "assets/terrain/ridge.png"
```

Load the scene normally with `scene.load("scenes/main.scene")`. The engine builds the
visible chunks and static ground together; do not spawn a second collider or a second
`terrain.create` at that location. A physics hit belongs to the authored node, not to an
internal mesh. Prefer a square grayscale PNG, 2–8193 samples per side, with 16 bits per sample: 8 bits show steps on
gentle slopes. Raw `.r16` files work too. The grid is centered on
the node: columns run from local X=`-width/2` to `+width/2`, rows from local Z=`-depth/2`
to `+depth/2`. Black is at the node's local Y=0, white at Y=`height_scale`; the red channel
is linear data. An empty heightmap means flat ground. Width and depth are 1–10,000 m,
height scale 0–2,000 m, and chunk size 16–512 cells.

`layer1` to `layer4` name the textures of the ground, `tiling` the metres one repeat of each covers. `splat` is a picture
whose red, green, blue and alpha say how much of each layer is where; without it steepness and height decide. Without
any layer the surface is white. In the editor, select the terrain and use the brushes at the bottom of the scene view:
they shape the relief, paint the layers and save new pictures in the `terrain` folder.
When the image changes outside the editor, reapply the property or reopen the scene.
Use `scene.snapshot()` or a scene document for authored properties, not for rewinding
simulation state. In Rust, `Snapshot` and `SnapshotRing` store a terrain node and its
current sculpted grid, so restoring a checkpoint does not reread the source PNG.
Authored terrain requires at least checkpoint v2. Animation layers and fabric materials can require a newer format.
Script-created `terrain.create` surfaces keep their current state in the receiving world.
They are not serialized or rewound.

### Creating a layered terrain in Luau

`terrain.create` builds a height grid centred on the origin, draws it as chunks with distance LOD and gives it a
matching rapier heightfield collider. The four layers share one texture atlas per terrain and are blended per pixel by
the surface shader, so terrain is lit, shadowed and picked like any other mesh.

```luau
local ground = terrain.create({
    size = vec3(256, 0, 256),
    resolution = 257,
    height = function(x, z) return math.sin(x * 0.05) * 4 + math.cos(z * 0.04) * 3 end,
    max_height = 40,
    layers = {
        { texture = Texture.checker("#5b8c3e", "#47702f", 8), tiling = 12 },
        { texture = Texture.checker("#8a7a63", "#6f6150", 6), tiling = 6 },
    },
})
local y = ground:height(10, -4)
ground:set_height(10, -4, 6, 2)   -- raise a 6 m radius bump by 2 m
```

- `size` is the full extent in metres (x, z); the terrain is centred on the origin and spans `±size/2`. `resolution`
  samples per side (2..8193, default 129). Above 513 the ground is drawn from a tree of pieces, fine near the camera
  and coarse far away, and gets a collider in tiles, so 4 x 4 km with a sample per half metre is fine.  `height` is a function `(x, z) -> metres`, a greyscale image path (red
  channel, 8 or 16 bit, maps to 0..`max_height`), a raw `.r16` path or nil for a flat grid. `hills = { height, scale,
  ridges, seed, ... }` makes rolling land or mountains without a source. Heights are clamped to `±max_height` (default 50).
- `layers` takes 1..4 layer tables, each with a `texture` (a `Texture` or an image path), an optional `normal_map` and
  `tiling` (metres per repeat, default 8, must be positive). Layer 1 is the base.
- Without `splat` the layers are chosen by slope (layer 2 on steep faces) and height (layer 3 on high ground, layer 4
  in a lake bed below sea level). The chosen layer covers the base there instead of tinting it, so a four-layer terrain
  reads as grass, rock, pale tops and a dark basin. A `splat` image (RGBA, an image path or a `Texture`) sets the four
  layer weights directly.
- Every layer is sampled triplanar on steep faces, so the texture keeps its scale instead of stretching. The four
  layer textures are packed into one atlas (with per-tile mips, so a repeat has no visible seam) shared by every chunk;
  a sculpt rebuilds meshes and the collider, never the atlas.
- The terrain is drawn as chunks of 32 cells with three LOD levels (96 m and 224 m switch distance) and skirts, each
  frustum culled on its own. The physics collider is a rapier `HeightField` built from the same heights, so bodies rest
  on the drawn surface.
- `ground:height(x, z)` and `ground:normal(x, z)` sample the surface in world metres; outside the extent they use the
  nearest edge sample. `ground:set_height(x, z, radius, delta)` raises (or lowers) the surface with a smooth falloff and
  rebuilds the touched chunk meshes and the collider in the same frame.
- `ground:smooth(x, z, radius, strength)` evens out bumps, `ground:flatten(x, z, radius, height, strength)` makes a flat
  place, `ground:paint(x, z, radius, layer, strength)` paints a layer over the others and `ground:layers_at(x, z)` tells what
  covers a spot: the sound of a step, the dust of a wheel.
- `size`, `resolution` and `max_height` are read-only. A ground built by `terrain.create` is a runtime object:
  recreate it in `start`. To author the surface in a scene, use the heightmap component above.

## Instances and foliage

```lua
local stones = instances.create(Mesh.sphere(0.4), { distance = 200, solid = true })
stones:add(vec3(3, 0, 5), { scale = 1.4 })
stones:add({ vec3(1, 0, 1), { position = vec3(4, 0, 2), rotation = 0.7, color = "#998" } })

foliage.create("grass", { terrain = ground, density = 6, layers = 1 })
local trees = foliage.create("tree", { terrain = ground, density = 0.01, slope = 25, solid = true, impostor = true })
trees:remove(house.position, 12)
graphics.wind = vec3(0.4, 0, 0.1)
```

- A set is one object for the engine and thousands of copies on the screen. Copies have a place, a turn, a size and a
  color, but no scripts and no handles. Use objects for what lives and instances for what only stands there.
- The pattern is a `Mesh`, a model, an object of the scene (it becomes the pattern and disappears as an object) or a
  built-in plant: `"grass"`, `"flowers"`, `"bush"`, `"tree"`, `"pine"`. `Mesh.plant(kind, opts)` gives just the mesh.
- `foliage.create` grows copies by a rule around the camera: `density` per square metre, `slope`, `altitude`, `layers` of the
  terrain, `patches`, a painted `mask`. The same rule and `seed` always give the same plants, so nothing has to be stored
  for a forest of a million trees. Sculpting or painting the terrain changes them where it happens.
- Far copies thin out from `thin_from` on and end at `distance`. LODs of the pattern are used; `impostor` adds pictures of the
  object for the far distance. Levels are cross-faded over `graphics.lod_fade` (0 to 1).
- `solid` gives the copies near the camera a body. `remove(at, radius)` clears a place, also in foliage.
- `graphics.wind` (direction and strength; the length is at most 2) bends plants and everything with `material:with_wind(amount)`.
- In a scene, put an object with a `foliage` component under the terrain. In the editor its brush paints the `mask`:

  ```toml
  [node.foliage]
  plant = "pine"          # or the path of a model
  density = 0.02
  distance = 600
  solid = true
  mask = "terrain/pines.png"
  ```

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `terrain` (table)

CPU height grid drawn as chunked LOD meshes with per-pixel layers and a rapier heightfield collider.

```luau
terrain.create(spec: TerrainSpec) -> Terrain
```

- `create`: Creates a terrain centred on the origin and returns its handle. Unknown keys are errors.

### `Terrain` (class)

A terrain returned by `terrain.create`. Positions are world XZ metres.

```luau
terrain.size: vector
terrain.resolution: number
terrain.max_height: number
terrain:height(x: number, z: number) -> number
terrain:normal(x: number, z: number) -> vector
terrain:set_height(x: number, z: number, radius: number, delta: number)
terrain:smooth(x: number, z: number, radius: number, strength: number?)
terrain:flatten(x: number, z: number, radius: number, height: number, strength: number?)
terrain:paint(x: number, z: number, radius: number, layer: number, strength: number?)
terrain:layers_at(x: number, z: number) -> { number }
```

- `size`: Full size in metres (x, 0, z). Read-only.
- `resolution`: Height samples per side. Read-only.
- `max_height`: Heights are clamped to -max_height..max_height. Read-only.
- `height`: Height in metres at a world XZ point; outside the terrain the nearest edge sample is used.
- `normal`: Smooth surface normal at a world XZ point.
- `set_height`: Raises the surface by `delta` metres inside `radius` (smooth falloff) and rebuilds the touched chunks and the collider.
- `smooth`: Evens out bumps inside `radius`; strength 0..1 per call (default 0.5).
- `flatten`: Pulls the ground to one height: a place for a house or a road. Strength 0..1 (default 1).
- `paint`: Paints layer 1..4 over the others, softly towards the edge; strength 0..1 per call (default 1).
- `layers_at`: Share of every layer at a point, in the order of `layers`; the shares add up to 1.

### `TerrainSpec` (type)

```luau
type TerrainSpec = { size: vector?, resolution: number?, height: TerrainHeight?, hills: TerrainHills?, max_height: number?, layers: { TerrainLayer }, splat: (Texture | string)?, }
```

Options of `terrain.create`. Omitted keys use the defaults below.

- `size`: `vector?` - Full size in metres (x, z); the grid is centred on the origin. Default vec3(128, 0, 128).
- `resolution`: `number?` - Height samples per side, 2..8193. Above 513 the terrain is drawn from a tree of pieces and stays cheap at any size. Default: the size of the height image, else 129.
- `height`: `TerrainHeight?` - Height source: a function (x, z) -> metres, a greyscale image path (red channel: 0 = 0 m, 255 = max_height), or nil for a flat grid. Default nil.
- `hills`: `TerrainHills?` - Hills made of noise instead of `height`.
- `max_height`: `number?` - Heights are clamped to -max_height..max_height; the slope and height layer rules use it too. Default 50.
- `layers`: `{ TerrainLayer }` - 1..4 material layers; layer 1 is the base. Required.
- `splat`: `(Texture | string)?` - Optional RGBA splat (image path or Texture): R, G, B and A weight layers 1..4. Without it slope and height rules pick the layers.

### `TerrainLayer` (type)

```luau
type TerrainLayer = { texture: Texture | string, normal_map: (Texture | string)?, tiling: number?, surface: string?, }
```

One material layer of a terrain.

- `texture`: `Texture | string` - Base colour texture: a Texture or an image path. Required.
- `normal_map`: `(Texture | string)?` - Tangent-space normal map (OpenGL convention): a Texture or an image path. Default none.
- `tiling`: `number?` - Metres covered by one texture repeat; must be positive. Default 8.
- `surface`: `string?` - What it is made of: a name from `surfaces.toml`. Hits and steps tell it.

### `TerrainHeight` (type)

```luau
type TerrainHeight = ((x: number, z: number) -> number) | string
```

A height source for `terrain.create`: a function (x, z) -> metres, a greyscale image (8 or 16 bit PNG) or raw `.r16` path, or nil for flat.

### `TerrainHills` (type)

```luau
type TerrainHills = { height: number?, scale: number?, octaves: number?, gain: number?, ridges: number?, warp: number?, power: number?, seed: number?, }
```

Rolling land for `terrain.create`. The same numbers always give the same land.

- `height`: `number?` - Highest point in metres. Default 40.
- `scale`: `number?` - Width of the largest hills in metres. Default 300.
- `octaves`: `number?` - Layers of ever smaller detail, 1..12. Default 7.
- `gain`: `number?` - Strength of each layer relative to the one before. Default 0.5.
- `ridges`: `number?` - 0 = round hills, 1 = sharp ridges. Default 0.
- `warp`: `number?` - Bends the shapes, 0..1. Default 0.3.
- `power`: `number?` - Above 1 flattens the valleys. Default 1.5.
- `seed`: `number?` - Default 1.

### `instances` (table)

Copies placed by hand: fences, stones, lamps, crowds of props.

```luau
instances.create(what: Mesh | Model | Object | PlantKind | string, opts: InstanceOptions?) -> Instances
```

### `foliage` (table)

Plants that grow by a rule around the camera, in any number, always the same in the same place.

```luau
foliage.create(what: PlantKind | Mesh | Model | Object | string, opts: FoliageOptions) -> Instances
```

### `Instances` (class)

Many copies of one object in a few draw calls. They are not objects: no scripts, no names, no single handles.

```luau
instances.count: number
instances.object: Object
instances.distance: number
instances:add(at: vector | { vector | InstanceItem }, opts: { rotation: (number | vector)?, scale: number?, color: ColorLike? }?)
instances:remove(at: vector, radius: number) -> number
instances:near(at: vector, radius: number) -> { { position: vector, rotation: vector, scale: number, color: Color } }
instances:clear()
instances:regrow(rule: FoliageRule)
instances:destroy()
```

- `count`: Copies that exist now. Read-only.
- `object`: The object that carries the set: move, hide or parent it. Read-only.
- `add`: Adds one copy at a point, or a list of points and items.
- `remove`: Takes the copies around a point away and returns their number. In foliage nothing grows there again.
- `near`: The copies around a point, nearest first.
- `regrow`: Gives foliage new rules; it changes around the camera cell by cell.

### `InstanceOptions` (type)

```luau
type InstanceOptions = { material: (Material | Texture | ColorLike)?, distance: number?, thin_from: number?, shadow_distance: number?, cell: number?, solid: (boolean | { radius: number, height: number })?, impostor: (boolean | number)?, height: number?, seed: number?, color: ColorLike?, accent: ColorLike?, wind: number?, }
```

- `material`: `(Material | Texture | ColorLike)?` - For a Mesh pattern.
- `distance`: `number?` - Metres at which the last copies vanish. Default 600.
- `thin_from`: `number?` - Copies thin out from this share of the distance on, 0..1 (1 = never).
- `shadow_distance`: `number?` - Metres up to which copies cast shadows.
- `cell`: `number?` - Size of the squares the copies are kept and culled in, in metres.
- `solid`: `(boolean | { radius: number, height: number })?` - Bodies run into the copies: true takes the size of the mesh or trunk.
- `impostor`: `(boolean | number)?`
- `height`: `number?`
- `seed`: `number?` - Far copies become pictures of the object: true, or the number of views (1..32). The next five are for the built-in plants only.
- `color`: `ColorLike?`
- `accent`: `ColorLike?`
- `wind`: `number?` - How far the plant bends in `graphics.wind`, 0..4.

### `InstanceItem` (type)

```luau
type InstanceItem = { position: vector, rotation: (number | vector)?, scale: number?, color: ColorLike?, }
```

One copy for `instances:add`.

- `position`: `vector`
- `rotation`: `(number | vector)?` - Euler angles, or a turn around the vertical axis.
- `scale`: `number?`
- `color`: `ColorLike?` - Multiplies the color of the material.

### `FoliageRule` (type)

```luau
type FoliageRule = { terrain: Terrain?, density: number?, seed: number?, size: (number | { number })?, slope: (number | { number })?, altitude: { number }?, layers: (number | { number })?, align: number?, sink: number?, tint: (ColorLike | { ColorLike })?, patches: { size: number?, strength: number? }?, area: { number }?, mask: (Texture | string)?, }
```

- `terrain`: `Terrain?` - The ground. Without it the plants stand on the plane y = 0.
- `density`: `number?` - Plants per square metre, 0..400. Default 1.
- `seed`: `number?`
- `size`: `(number | { number })?` - Smallest and largest scale. Default { 0.8, 1.2 }.
- `slope`: `(number | { number })?` - Steepest ground in degrees, or { from, to }. Default 45.
- `altitude`: `{ number }?` - Lowest and highest ground in metres.
- `layers`: `(number | { number })?` - Terrain layers they grow on, 1..4. Default all.
- `align`: `number?` - Leans them with the ground: 0 upright, 1 along its normal. Default 0.
- `sink`: `number?` - Metres every plant is lowered into the ground.
- `tint`: `(ColorLike | { ColorLike })?` - Colors are picked between two.
- `patches`: `{ size: number?, strength: number? }?` - Groups of this size with bare ground between them; strength 0..1.
- `area`: `{ number }?` - Only inside this rectangle of the ground: { x, z, width, depth }.
- `mask`: `(Texture | string)?` - Picture over the terrain: white grows everywhere, black nowhere.

### `FoliageOptions` (type)

```luau
type FoliageOptions = InstanceOptions & FoliageRule
```

### `PlantKind` (type)

```luau
type PlantKind = "grass" | "flowers" | "bush" | "tree" | "pine"
```

### `PlantOptions` (type)

```luau
type PlantOptions = { height: number?, seed: number?, detail: number?, color: ColorLike?, accent: ColorLike?, }
```

- `height`: `number?` - Height in metres; default depends on the plant.
- `seed`: `number?` - Another number, another plant.
- `detail`: `number?` - 1 = all triangles, 0 = the coarsest shape. Default 1.
- `color`: `ColorLike?`
- `accent`: `ColorLike?` - Trunk of trees, blossoms of flowers.


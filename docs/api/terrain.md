# Terrain

> Scene heightmaps and `terrain.create`: chunked LOD, height sampling, sculpting and collision.

Spark 1.0.1. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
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
internal mesh. Prefer a square grayscale PNG, 2–513 samples per side. The grid is centered on
the node: columns run from local X=`-width/2` to `+width/2`, rows from local Z=`-depth/2`
to `+depth/2`. Black is at the node's local Y=0, white at Y=`height_scale`; the red channel
is linear data. An empty heightmap means flat ground. Width and depth are 1–10,000 m,
height scale 0–2,000 m, and chunk size 16–512 cells.

This component has a neutral surface. Use the script API below for a layered material.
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
  samples per side (2..513, default 129). `height` is a function `(x, z) -> metres`, a greyscale image path (red
  channel 0..255 maps to 0..`max_height`) or nil for a flat grid. Heights are clamped to `±max_height` (default 50).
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
- `size`, `resolution` and `max_height` are read-only. A ground built by `terrain.create` is a runtime object:
  recreate it in `start`. To author the surface in a scene, use the heightmap component above.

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
```

- `size`: Full size in metres (x, 0, z). Read-only.
- `resolution`: Height samples per side. Read-only.
- `max_height`: Heights are clamped to -max_height..max_height. Read-only.
- `height`: Height in metres at a world XZ point; outside the terrain the nearest edge sample is used.
- `normal`: Smooth surface normal at a world XZ point.
- `set_height`: Raises the surface by `delta` metres inside `radius` (smooth falloff) and rebuilds the touched chunks and the collider.

### `TerrainSpec` (type)

```luau
type TerrainSpec = { size: vector?, resolution: number?, height: TerrainHeight?, max_height: number?, layers: { TerrainLayer }, splat: (Texture | string)?, }
```

Options of `terrain.create`. Omitted keys use the defaults below.

- `size`: `vector?` - Full size in metres (x, z); the grid is centred on the origin. Default vec3(128, 0, 128).
- `resolution`: `number?` - Height samples per side, 2..513. Default 129.
- `height`: `TerrainHeight?` - Height source: a function (x, z) -> metres, a greyscale image path (red channel: 0 = 0 m, 255 = max_height), or nil for a flat grid. Default nil.
- `max_height`: `number?` - Heights are clamped to -max_height..max_height; the slope and height layer rules use it too. Default 50.
- `layers`: `{ TerrainLayer }` - 1..4 material layers; layer 1 is the base. Required.
- `splat`: `(Texture | string)?` - Optional RGBA splat (image path or Texture): R, G, B and A weight layers 1..4. Without it slope and height rules pick the layers.

### `TerrainLayer` (type)

```luau
type TerrainLayer = { texture: Texture | string, normal_map: (Texture | string)?, tiling: number?, }
```

One material layer of a terrain.

- `texture`: `Texture | string` - Base colour texture: a Texture or an image path. Required.
- `normal_map`: `(Texture | string)?` - Tangent-space normal map (OpenGL convention): a Texture or an image path. Default none.
- `tiling`: `number?` - Metres covered by one texture repeat; must be positive. Default 8.

### `TerrainHeight` (type)

```luau
type TerrainHeight = ((x: number, z: number) -> number) | string
```

A height source for `terrain.create`: a function (x, z) -> metres, a greyscale image path, or nil for flat.


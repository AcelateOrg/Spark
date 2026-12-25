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

## Levels from pieces

A `blocks` component keeps a level that is built from pieces on a 3D grid: walls, floors, ramps, parts of a model kit. The
pieces are listed in a palette, a text file that ends in `.blocks`:

```toml
# castle.blocks
cell = [2, 2, 2]              # size of a cell in metres; one number for a cube

[stone]
shape = "box"                 # box, slab, floor, wall, ramp, corner, inner_corner, stairs, pillar
texture = "textures/stone.png"
surface = "stone"             # a name from surfaces.toml

[arch]
model = "models/castle.glb"   # or prefab = "prefabs/arch.prefab"
part = "Arch_01"              # one node of the model
collision = "mesh"            # none, box, hull, mesh; default: what suits the piece

[lava]
shape = "slab"
emissive = "#ff5a1e"
nav = false                   # agents do not walk on it
```

```lua
local level = group({ name = "castle" })
local blocks = level:blocks({ palette = "castle.blocks" })
blocks:fill(vec3(-8, 0, -8), vec3(7, 0, 7), "stone")
blocks:set(vec3(0, 1, 0), "arch", Blocks.turned(0, "y", 1))

function update()
    -- a building game: the left button builds, the right one breaks
    local origin, dir = camera:screen_to_ray(input.mouse())
    local hit = blocks:raycast(origin, dir, 50, { floor = 0 })
    if hit and input.mouse_pressed("left") then
        blocks:set(hit.place, "stone")
    elseif hit and hit.cell and input.mouse_pressed("right") then
        blocks:set(hit.cell, nil)
    end
end
```

- Cells are vectors of whole numbers in the space of the object. `cell_at` and `position` go between cells and the world.
- A piece stands in its cell in one of 24 ways, numbered 0 to 23. Do not count them: `Blocks.turned(turn, axis, quarters)`
  turns further and `Blocks.turn_of(rotation)` finds the closest one.
- The level is drawn, cut off and lit in chunks of 16 x 16 x 16 cells, and an edit builds only the chunks it touches again.
  Pieces that are covered by full boxes on all sides are not drawn. `full = true` says so of a model.
- Colliders, surfaces and `nav` come from the pieces. A hit of `raycast` or a collision names the object of the level;
  `blocks:raycast` also tells the cell, the side and where a new piece goes. A navigation grid made by `nav.world`
  bakes the places that changed again.
- `origin` (`bottom`, `center`, `corner`), `offset`, `angle` and `scale` fit a model into its cell. `color`, `texture`,
  `normal_map`, `metallic`, `roughness` and `emissive` replace what the model has.
- A saved palette changes the running game. A piece that is missing shows as a magenta box and in `blocks.problems`; its
  cells are kept.
- In the editor choose the object and press **Build** in the scene view: paint, erase, fill boxes, pick. `PageUp` and
  `PageDown` or Alt and the wheel change the floor, `T`, `V` and `N` turn the piece.
- The scene file keeps the cells as text, a line per chunk. `to_text` and `from_text` do the same for saves.

## Levels from solids

A `solid` component makes an object out of a form with flat faces: walls, floors, ramps, a whole house. It is the quickest
way to try a level before there are models, and good enough to stay for plain architecture. In the editor press **Shape** in
the scene view; a script does the same:

```lua
local wall = group({ name = "wall" })
wall:add_body({ kind = "fixed" })
wall:solid({
    shape = Solid.box(vec3(6, 3, 0.3)),
    tile = 2, -- a texture repeats every 2 m, on every face
    paints = { { name = "brick", texture = "textures/brick.png", surface = "brick" } },
})

local door = group({ parent = wall, position = vec3(-1, 0, 0) })
door:solid({ shape = Solid.box(vec3(1, 2.1, 1)), mode = "cut" })

wall:solid():edit(function(shape)
    shape:paint(shape:facing(vec3(0, 0, 1)), 1) -- the front is brick
    shape:extrude(shape:facing(vec3(0, 1, 0)), 0.5) -- and the wall is higher
end)
```

- `mode` says what a solid does to the solid it is a **child** of: `cut` makes a hole, `join` makes one body of both, `common`
  leaves what is inside of both. Move, turn or hide the child and the hole moves, turns or closes. A child that cuts or joins
  has no body and no look of its own; its paints are those of the parent. Solids inside of solids work the same way.
- The component makes the mesh of the object, so `obj.mesh` is not yours to set. A body with the shape `auto` has every face,
  a dynamic body one convex hull: a hole, an arch or the inside of a cup is closed for other bodies, and the log warns
  about it. With `shape = "convex", pieces = 16` the body is made of several parts, which keeps them open. Rays,
  navigation, shadows and baked light treat it like any other mesh.
- `obj.color`, `obj.texture` and the rest are the material of all faces without a paint. Textures lie in metres and do not
  stretch when a face is pulled.
- Equal solids share one mesh. Changing a shape builds it again, so animate `position` and `scale` and not the points.
- Only closed shapes join and cut well: `shape.closed` tells, `shape:fill()` closes holes. `problem` says why it failed.
- `solid:bake()` makes one plain shape out of a solid and everything that cuts it.
- In a scene file the shape is a list of lines, `"p x y z"` for a point and `"f 0 1 2 3 paint=1"` for a face, counted from 0.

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

## Crowds

```lua
local people = crowd.create("man.glb", { idle = "idle", walk = "walk", walk_speed = 1.4 })
local square = {}
for i = 1, 5000 do
    square[i] = vec3(math.random(-60, 60), 0, math.random(-60, 60))
end
local ids = people:add(square)
people:walk(ids, { vec3(80, 0, 0), vec3(80, 0, 90) })
people:play(1, "wave", { loop = false })
people:avoid(player, 1.5)
```

- A crowd is for people in the background: streets, stands, armies. A person is a number in the crowd, without a script, a
  body or bones of its own. Whom the player talks to or fights should be an ordinary object with the same model.
- The clips are stored as poses, up to 30 a second and 4096 in all, and the graphics card bends the model. Long clips
  lower the rate; name the ones you need in `clips` to keep it. The model may move up to 256 bones. Shape keys, inverse
  kinematics and uneven scaling of bones are left out.
- Levels of detail are made from the model by itself, also for a model that has none.
- `walk` leads straight from point to point and keeps people from stepping on each other. It knows nothing about walls: take the
  points from `nav:path` for a way around them. Those who arrive last stop at the edge of the group.
- `crowd:get(id)` tells the place, the clip and whether the person still walks; `crowd:near(at, radius)` finds people.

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

### `Blocks` (table)

The 24 turns of a piece in a `blocks` level.

```luau
Blocks.turned(turn: number, axis: "x" | "y" | "z" | vector, quarters: number?) -> number
Blocks.rotation(turn: number) -> vector
Blocks.turn_of(rotation: vector) -> number
```

- `turned`: The turn after quarter turns (default 1) about an axis of the level.
- `rotation`: A turn as a rotation, and the turn closest to a rotation.

### `BlockLevel` (class)

The level of an object's `blocks` component (`obj:blocks()`). Cells are vectors of whole numbers.

```luau
blockLevel.palette: string
blockLevel.cell: vector
blockLevel.shadows: boolean
blockLevel.distance: number
blockLevel.read count: number
blockLevel.read problems: { string }
blockLevel:get(cell: vector) -> (string?, number?)
blockLevel:set(cell: vector, piece: string?, turn: number?) -> boolean
blockLevel:fill(from: vector, to: vector, piece: string?, turn: number?) -> number
blockLevel:set_many(cells: { { cell: vector, piece: string?, turn: number? } }) -> number
blockLevel:replace(old: string, new: string?) -> number
blockLevel:clear()
blockLevel:cells(opts: { piece: string?, min: vector?, max: vector? }?) -> { BlockCell }
blockLevel:bounds() -> (vector?, vector?)
blockLevel:cell_at(point: vector) -> vector
blockLevel:position(cell: vector) -> vector
blockLevel:raycast(origin: vector, dir: vector, max: number?, opts: { floor: number?, whole: boolean? }?) -> BlockHit?
blockLevel:pieces() -> { string }
blockLevel:to_text() -> string
blockLevel:from_text(text: string)
```

- `read count`: Filled cells.
- `read problems`: Why pieces are missing; empty when all is well.
- `get`: The piece in a cell and its turn, or nil.
- `set`: Puts a piece into a cell; nil empties it. Returns whether something changed.
- `fill`: Fills the box between two cells, both included. Returns how many cells changed.
- `set_many`: Many cells at once: all of them or, after an error, none. Without `piece` a cell is emptied.
- `replace`: Puts another piece wherever `old` stands; nil removes them.
- `cells`: The filled cells, all of them or those of one piece or inside a box.
- `bounds`: Lowest and highest filled cell; nil when there is none.
- `cell_at`: The cell around a point of the world, and the middle of a cell in the world.
- `raycast`: The first piece a ray meets (default 1000 m). `floor` also accepts the plane below that layer of cells, for building on empty ground; `whole` takes a piece for the whole box of its cell.
- `pieces`: Names of the pieces in the palette.
- `to_text`: The cells as text, for saves and the network.

### `BlocksSpec` (type)

```luau
type BlocksSpec = { palette: string, cell: vector?, shadows: boolean?, distance: number?, layer: string?, }
```

The `blocks` component of an object: a level of pieces that stand in the cells of a grid.

- `palette`: `string` - the `.blocks` file with the pieces
- `cell`: `vector?` - size of a cell in metres (default: what the palette says, else 1)
- `shadows`: `boolean?` - default true
- `distance`: `number?` - pieces farther than this are not drawn (default 1000)
- `layer`: `string?` - collision layer

### `BlockCell` (type)

```luau
type BlockCell = { cell: vector, piece: string, turn: number }
```

A filled cell. `turn` is one of the 24 ways a piece can stand, 0 to 23.

- `cell`: `vector`
- `piece`: `string`
- `turn`: `number`

### `BlockHit` (type)

```luau
type BlockHit = { cell: vector?, piece: string?, turn: number?, place: vector, face: vector, point: vector, normal: vector, distance: number, }
```

- `cell`: `vector?` - absent when the ray met the empty floor
- `piece`: `string?`
- `turn`: `number?`
- `place`: `vector` - the cell where a new piece goes: the neighbour on the side the ray came from
- `face`: `vector` - direction from `cell` to `place`
- `point`: `vector` - in the world
- `normal`: `vector`
- `distance`: `number`

### `Solid` (table)

Shapes for the `solid` component. They stand on y = 0 with their middle at the origin; stairs and slopes rise towards -Z.

```luau
Solid.box(size: vector) -> SolidShape
Solid.cylinder(size: vector, sides: number?) -> SolidShape
Solid.cone(size: vector, sides: number?) -> SolidShape
Solid.sphere(size: vector, sides: number?) -> SolidShape
Solid.wedge(size: vector) -> SolidShape
Solid.stairs(size: vector, steps: number?) -> SolidShape
Solid.arch(size: vector, wall: number?, sides: number?) -> SolidShape
Solid.prism(outline: { vector }, height: number) -> SolidShape
Solid.custom(points: { vector }, faces: { { number } }) -> SolidShape
Solid.from_text(text: string) -> SolidShape
```

- `cylinder`: `sides` around the vertical axis (default 16)
- `stairs`: without `steps` each one is about 18 cm high
- `arch`: a bow over an opening; `wall` is how thick it is (default 0.15 of the width)
- `prism`: an outline on the ground (x and z of the points) pulled up; it may have dents
- `custom`: points, and for each face the numbers of its points, counter-clockwise from outside

### `SolidShape` (class)

A form of flat faces, made by `Solid`. It is a value to work on: an object shows what it was given last. Faces and points
are counted from 1, and a face keeps its number while others are added. A change that cannot be made is an error and
leaves the shape as it was. Angles are radians.

```luau
solidShape.read faces: number
solidShape.read points: { vector }
solidShape.read closed: boolean
solidShape:normal(face: number) -> vector
solidShape:center(face: number) -> vector
solidShape:corners(face: number) -> { number }
solidShape:facing(dir: vector, angle: number?) -> { number }
solidShape:raycast(origin: vector, dir: vector) -> (number?, number?)
solidShape:bounds() -> (vector?, vector?)
solidShape:push(faces: number | { number }, distance: number)
solidShape:extrude(faces: number | { number }, distance: number)
solidShape:inset(faces: number | { number }, amount: number)
solidShape:split(point: vector, normal: vector)
solidShape:slice(point: vector, normal: vector)
solidShape:hollow(wall: number)
solidShape:delete(faces: number | { number })
solidShape:fill() -> number
solidShape:flip()
solidShape:move_point(point: number, by: vector)
solidShape:transform(position: vector?, rotation: vector?, scale: (number | vector)?)
solidShape:append(other: SolidShape)
solidShape:paint(faces: number | { number }, paint: number)
solidShape:texture(faces: number | { number }, opts: { shift: (vector | { number })?, turn: number?, scale: (vector | { number })? })
solidShape:copy() -> SolidShape
solidShape:mesh(tile: number?, smooth: number?) -> Mesh
solidShape:to_text() -> string
```

- `read faces`: How many faces there are.
- `read closed`: Whether there are no holes, so that it has an inside. Only such a shape joins and cuts well.
- `corners`: Numbers of the points of a face, counter-clockwise from outside.
- `facing`: Faces that look in a direction, up to `angle` away from it (default 0.1).
- `raycast`: The first face a ray meets from outside, and how far it is. In the space of the shape.
- `push`: Moves faces out (or in with a negative number); the faces next to them follow.
- `extrude`: Pulls faces out with new sides around them.
- `inset`: Draws a smaller face inside of a face, with a frame around it.
- `split`: Splits the faces that a plane goes through, without changing the form.
- `slice`: Cuts off what lies in front of a plane and closes the cut.
- `hollow`: Leaves walls of this thickness with an empty room inside.
- `fill`: Closes holes with a face each and returns how many there were.
- `flip`: Turns the shape inside out.
- `append`: Adds the faces of another shape. To really join two bodies use objects with `mode = "join"`.
- `paint`: Which material faces have: 0 = that of the object, 1 = the first of `paints` and so on.
- `texture`: How the texture lies on faces: moved (metres), turned and scaled.
- `mesh`: A mesh for anything that takes one, in one material.
- `to_text`: The shape as text, for saves and the network (see `Solid.from_text`).

### `SolidPart` (class)

The `solid` component of an object (`obj:solid()`).

```luau
solidPart.shape: SolidShape
solidPart.mode: "separate" | "join" | "cut" | "common"
solidPart.tile: number
solidPart.smooth: number
solidPart.paints: { SolidPaint }
solidPart.read problem: string?
solidPart:edit(change: (shape: SolidShape) -> ())
solidPart:raycast(origin: vector, dir: vector, max: number?) -> SolidHit?
solidPart:bake()
```

- `shape`: A copy. Assign it after a change, or use `edit`.
- `read problem`: Why joining or cutting failed; nil when all is well.
- `edit`: Changes the shape: `s:edit(function(shape) shape:extrude(1, 2) end)`.
- `raycast`: The first side a ray of the world meets, those made by cuts included (default 1000 m).
- `bake`: Makes the solid and all that joins and cuts it one shape, and destroys those children.

### `SolidSpec` (type)

```luau
type SolidSpec = { shape: SolidShape?, mode: ("separate" | "join" | "cut" | "common")?, tile: number?, smooth: number?, paints: { SolidPaint }?, }
```

The `solid` component of an object: a form of flat faces that can be reshaped, joined and cut.

- `shape`: `SolidShape?` - default: a cube of 1 m
- `mode`: `("separate" | "join" | "cut" | "common")?` - what it does to the solid it is a child of: nothing, become one body with it, cut a hole in it, or leave only what is inside of both (default "separate")
- `tile`: `number?` - metres one repeat of a texture covers (default 1)
- `smooth`: `number?` - degrees: faces that meet at a smaller angle are shaded as one round surface (default 0, every edge is sharp)
- `paints`: `{ SolidPaint }?` - materials for single faces, see `shape:paint`; the other faces have the material of the object

### `SolidPaint` (type)

```luau
type SolidPaint = { name: string?, color: ColorLike?, texture: string?, normal_map: string?, metallic: number?, roughness: number?, emissive: ColorLike?, surface: string?, }
```

A material for single faces of a solid.

- `name`: `string?`
- `color`: `ColorLike?`
- `texture`: `string?` - paths of pictures
- `normal_map`: `string?`
- `metallic`: `number?` - 0 to 1 (default 0 and 0.9)
- `roughness`: `number?`
- `emissive`: `ColorLike?`
- `surface`: `string?` - what it is made of, for steps and hits (a name from surfaces.toml)

### `SolidHit` (type)

```luau
type SolidHit = { point: vector, normal: vector, distance: number, paint: number, face: number?, }
```

- `point`: `vector` - in the world
- `normal`: `vector`
- `distance`: `number`
- `paint`: `number` - 0 = the material of the object, 1 = the first of `paints` and so on
- `face`: `number?` - the face of the solid's own shape; absent on a side that a cut or a joined solid made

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

### `crowd` (table)

Crowds of one animated model: the graphics card bends every person, so thousands cost little.

```luau
crowd.create(model: Model | string, opts: CrowdOptions?) -> Crowd
```

### `Crowd` (class)

Thousands of people of one model. A person is a number, not an object. Where a call takes `who`, that is a number, a
list of numbers, or nil for everybody.

```luau
crowd.count: number
crowd.object: Object
crowd.clips: { string }
crowd:add(at: vector | { vector }, opts: { rotation: number?, scale: number?, color: ColorLike? }?) -> any
crowd:remove(who: (number | { number })?)
crowd:clear()
crowd:walk(who: (number | { number })?, way: vector | { vector }, opts: { speed: number?, loop: boolean? }?)
crowd:stop(who: (number | { number })?)
crowd:play(who: (number | { number })?, clip: string?, opts: { fade: number?, speed: number?, loop: boolean? }?)
crowd:place(who: (number | { number })?, at: vector, rotation: number?)
crowd:get(who: number) -> CrowdPerson
crowd:near(at: vector, radius: number) -> { number }
crowd:avoid(object: Object, radius: number)
crowd:destroy()
```

- `count`: People there are now. Read-only.
- `object`: The object that carries the crowd: hide or move it. Read-only.
- `clips`: Names of the clips. Read-only.
- `add`: Adds a person at a point and returns its number, or people at a list of points and returns the list of numbers. The numbers of removed people are given out again.
- `walk`: Sends people to a point or along a list of points, past each other. `loop` goes on from the last point to the first.
- `play`: Plays a clip until the next `walk`; without a clip the crowd chooses between `idle` and `walk` again.
- `place`: Puts people somewhere at once.
- `near`: Numbers of the people around a point, nearest first.
- `avoid`: People keep this many metres away from an object, a player or a car; 0 ends it.

### `CrowdOptions` (type)

```luau
type CrowdOptions = { clips: { string }?, idle: string?, walk: string?, walk_speed: number?, radius: number?, terrain: Terrain?, front: number?, distance: number?, thin_from: number?, shadow_distance: number?, cell: number?, }
```

- `clips`: `{ string }?` - Clips to keep ready. Default: all clips of the model.
- `idle`: `string?` - Clip of those who stand. Default: the first one.
- `walk`: `string?` - Clip of those who walk. Default: the `idle` one.
- `walk_speed`: `number?` - Metres per second at which the feet of the `walk` clip do not slide; also how fast people go by default. Default 1.4.
- `radius`: `number?` - Room a person takes, in metres. Default 0.35.
- `terrain`: `Terrain?` - The ground to stand on. Without it people keep the height of their way.
- `front`: `number?` - Turn in radians for a model whose front is not +Z.
- `distance`: `number?` - Metres at which the last people vanish. Default 500.
- `thin_from`: `number?` - People thin out from this share of the distance on, 0..1 (1 = never).
- `shadow_distance`: `number?` - Metres up to which people cast shadows. Default 60.
- `cell`: `number?` - Size of the squares people are culled in, in metres, 4..64. Default 16.

### `CrowdPerson` (type)

```luau
type CrowdPerson = { position: vector, velocity: vector, rotation: number, scale: number, color: Color, walking: boolean, clip: string, }
```

One person, as `crowd:get` tells it.

- `position`: `vector`
- `velocity`: `vector`
- `rotation`: `number` - Turn around the vertical axis in radians.
- `scale`: `number`
- `color`: `Color`
- `walking`: `boolean`
- `clip`: `string`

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


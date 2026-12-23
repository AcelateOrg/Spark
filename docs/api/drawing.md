# 2D drawing and pictures

> 2D drawing, Tiled tile and object layers, the virtual screen, screenshots and inspection.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## 2D drawing (draw, screen, Font)

Immediate mode: call `draw.*` inside `render()` every frame. Coordinates are virtual pixels: origin top-left,
Y down, the screen is `screen.height` = 720 units tall (settable), width follows the window aspect
(`screen.width`). Everything scales with the window. Later calls draw on top.
Colors: `Color` or `"#rrggbb"` / `"#rrggbbaa"` strings; default white.

- `draw.rect(x, y, w, h, color?, { align="top_left", line=width })` (`line` = outline only). More options: `radius` (one, or four
  corners), `gradient` (a color, or `{ to, angle, radial }`), `border` + `border_color`, `shadow` (`true`, or `{ x, y, blur, spread, color }`),
  `blur` (of what is behind the box: frosted glass), `texture` + `region` (a rounded picture)
- `draw.nine(texture, x, y, w, h, { border=12, scale=1, color, tile, fill })`: a frame picture; its corners keep their size
- `draw.on_top(function() ... end)`: over everything else of the layer
- `draw.circle(x, y, r, color?, { line })`, `draw.line(x1, y1, x2, y2, color?, width=2)`
- `draw.polygon({x1, y1, x2, y2, ...}, color?, { line })` (convex fill; any shape with `line`)
- `draw.sprite(tex_or_path, x, y, { w, h, scale, rotation, color, align="center", flip_x, flip_y,
  region={x, y, w, h} (pixels), grid={cols, rows}, frame=1 (1-based, wraps), fps=12 + frames={1, 2, 3} (plays them in a loop;
  all of the grid without `frames`), filter="nearest"|"linear" })`
- `draw.text(text, x, y, { size=24, color, align="top_left", font, width (wrap), line_height, shadow=true|Color })` -> w, h.
  `outline=2, outline_color`, `glow=8, glow_color`; `smooth=true` for text that grows or turns every frame
- `draw.measure(text, { size, font, width })` -> w, h
- align: `top_left top top_right left center right bottom_left bottom bottom_right`
- transform stack: `draw.push()`, `draw.pop()`, `draw.translate(x, y)`, `draw.rotate(radians)`, `draw.scale(sx, sy?)`
- `draw.layer("ui"|"scene")` -> previous. `ui` (default): crisp, over everything. `scene`: inside the 3D image,
  gets the look's pixelation/post effects.
- `draw.filter("nearest"|"linear")` default sprite filter; `draw.stats()` -> triangle/batch counts
- `draw.spark_badge({ align="bottom_right", margin=18, width=140, alpha=0.55, x, y })` -> hovered, clicked:
  small "POWERED BY SPARK" logo (ui layer) for the main menu, in the screen corner given by `align` (or at `x, y`).
  Brightens on hover (hand cursor); a click opens https://acelate.com/spark. Only reacts while the mouse is not
  locked. `width`/`margin` are in units of a 720-tall screen. Ignore your own click when `hovered` is true.
- `draw.camera(x, y, zoom=1, rotation=0)`: what follows is seen with (x, y) in the middle of the screen; wrap it in `draw.push()` / `draw.pop()`
- `draw.pixel_camera(x, y, zoom=1)` snaps the camera translation to the active layer's pixel grid (internal resolution
  for `scene`, output resolution for `ui`) and sets the default sprite filter to `nearest`. `draw.pop()` restores only
  the transform. For pixel art, select the `scene` layer first, use an integral zoom at the chosen virtual resolution,
  and select nearest upscaling for the final image.
- `Font.load(path)` -> font for `{ font = f }` (ttf/otf). Built-in font: Noto Sans (Latin, Cyrillic, Greek).
  `Font.fallbacks(japanese, symbols)`: fonts asked for characters that a font does not have (the built-in one comes last).
- Emoji come in their own colors from a font that has them (COLR, sbix or CBDT, for example Noto Color Emoji or Twemoji):
  `Font.fallbacks(Font.load("fonts/NotoColorEmoji.ttf"))`. `Font.emoji()` is the font of the player's system: nothing to
  ship, but the pictures differ between systems. The color of the text does not change an emoji, its alpha does; it has no
  outline, glow or shadow.
- `screen.width`, `screen.height` (read/write), `screen.scale` (real px per virtual px),
  `screen.pixel_width`, `screen.pixel_height`, `screen.mouse()` -> x, y in virtual pixels, `screen.center()` -> x, y

### 2D lights, particles and skeletons

```lua
function render()
    draw.layer("scene")
    draw.camera(0, 0, 3)                 -- world pixels in the middle of the screen
    screen.ambient = "#222233"           -- everything starts dark
    draw.light2d({ x = 120, y = 80, radius = 260, color = "#ffaa55", shadows = true, soft = 8 })
    draw.tilemap(map, 0, 0)              -- solid cells block the light
    draw.bones(hero, { color = "#ffe9a0" })
end
```

- `screen.ambient = color` tints every 2D draw: white (default) changes nothing, a dark color plus lights is a night
  level. The GPU applies it to the whole frame, so its position among the draws does not matter.
- `draw.light2d({ x, y, color, energy=1, radius=256, falloff=1, shadows=false, soft=0, layer })` lights what is drawn
  **after** it, on its layer (the current `draw.layer` unless given). Lighting is per pixel on the GPU, so a big shape
  or sprite gets the full gradient without being split. Up to 64 lights per frame.
- `shadows = true` blocks the light with the visible `body2d` colliders (box, circle, capsule, polygon) and, in `draw.tilemap`,
  with solid cells (merged into long rectangles, the same way `collide2d` merges them). `soft` is the width of the
  shadow edge in pixels. Up to 4096 occluder segments per frame.
- `particles2d.emit({ x, y, rate, life, speed, direction, spread, radius, gravity, drag, size, color, max, duration,
  seed, layer })` -> emitter. It lives in canvas pixels (Y down), is simulated deterministically from `seed`, and is
  drawn after `render()` on the `scene` layer when that layer has vertices, else `ui`. `direction` is an angle in radians
  (0 = right, `math.pi / 2` = down) or a vector; `color = { from, to }`; `size = { birth, death }`.
- `gpu = true` lets the graphics card move the particles: up to a million per emitter (`max`) instead of 4000. Only
  these take `texture`, `blend = "additive"` (fire, sparks, magic), `angle` and `spin` (radians, a number or
  `{ from, to }`). `emitter.count` then also counts those that ended before the longest `life`.

  ```luau
  local rain = particles2d.emit({
      x = 640, y = -10, radius = 700, rate = 60000, max = 200000, gpu = true,
      direction = math.pi / 2, spread = 0.05, speed = { 500, 700 }, life = 1.5, size = { 2, 2 },
      color = { "#9fd0ff", "#9fd0ff" },
  })
  ```
- `emitter.count`, `emitter.emitting` (false lets live particles finish), `emitter.x` / `emitter.y` / `emitter.rate`,
  `emitter:burst(n)`, `emitter:stop()`, `emitter:remove()`, `particles2d.clear()`.
- `Skeleton2d.load("hero.skeleton.json")` -> skeleton; `hero:attach_skeleton2d(skeleton)` and
  `hero:play_skeleton2d("walk")` animate it. `hero.bones.arm` (or `hero:bone("arm")`) is `{ x, y, rotation, length,
  tip_x, tip_y }` in canvas pixels, recomputed every frame from the object's x, y and Z rotation; place sprites on bones
  with it. The JSON holds `bones` (`name`, `parent`, `x`, `y`, `rotation`, `length`) and `animations` (`duration`,
  `looped`, `tracks` of `{ bone, keys = { { time, x?, y?, rotation? } } }`); a parent comes before its children.
  `draw.bones(obj, { color, width })` draws the attached skeleton as lines.

```lua
function render()
    draw.text("Score: " .. score, 20, 20, { size = 32, shadow = true })
    draw.rect(screen.width / 2, screen.height - 40, 200, 16, "#5ad1ff", { align = "center" })
end
```

A complete 2D game with drawing, input and `physics2d` is [the 2D platformer recipe](../GAME_RECIPES.md#a-2d-platformer-physics2d).

### Tile maps

Use `Tilemap.load("maps/level.tmj")` or pass its stable asset ID. Export a Tiled JSON map with CSV layer
data (arrays in JSON, no Base64 or compression). Use one atlas image per tileset. A `.tmj` can embed tilesets or point
to external `.tsj` files. Each image or tileset path is relative to the file that names it, within the game folder.
The asset registry follows those links when you rename or move a map, a tileset or its image. Image and object
layers do not create sprites, scene objects or colliders automatically.

**Place a player and a finish zone.** In Tiled, put a point named `Start` and an unrotated rectangle named
`Finish` on the `Route` object layer inside the `Port` group. Use the same origin and scale as `draw.tilemap`:

```lua
local map = Tilemap.load("maps/port.tmj")
local placement = { origin = {48, 72}, scale = 1.8 }
local startPoint = assert(map:object("Port/Route", "Start", placement), "Missing Start")
local finish = assert(map:object("Port/Route", "Finish", placement), "Missing Finish")
assert(startPoint.shape == "point" and finish.shape == "rectangle")
local player = { x = startPoint.x, y = startPoint.y }

local function atFinish()
    return player.x >= finish.x and player.x < finish.x + finish.width
       and player.y >= finish.y and player.y < finish.y + finish.height
end

function render()
    draw.tilemap(map, 48, 72, { scale = placement.scale })
    draw.rect(finish.x, finish.y, finish.width, finish.height, "#28ab80")
    draw.circle(player.x, player.y, 8, "#ff9d42")
    if atFinish() then draw.text("Docked", 48, 24) end
end
```

**Isometric, staggered and hexagonal maps** load the same way, with every setting of Tiled: stagger axis and index, side
length, tiles taller than their cell, tile offsets, flips and the turns of hexagonal tiles, infinite maps, animated tiles.
Tiles are drawn from the back to the front, so a tall wall covers what stands behind it. Everything that takes a cell
works on each of them:

```lua
local map = Tilemap.load("maps/battle.tmj")
local place = { origin = {40, 60}, scale = 2 }
local unit = { column = 3, row = 4 }

function render()
    draw.tilemap(map, 40, 60, { scale = 2 })
    for _, cell in map:reachable(unit.column, unit.row, 4, { cost = { [7] = 2 }, blocked = { 9 } }) do
        draw.polygon(map:cell_corners(cell.column, cell.row, place), "#ffffff30")
    end
    local mx, my = screen.mouse()
    local column, row = map:cell((mx - 40) / 2, (my - 60) / 2)
    for _, cell in map:path(unit.column, unit.row, column, row) or {} do
        local x, y = map:cell_center(cell.column, cell.row, place)
        draw.circle(x, y, 5, "#ffd23f")
    end
end
```

- `map.orientation`, `map.stagger_axis`, `map.stagger_index`, `map.side_length`, `map.tile_width` and `map.tile_height`
  describe the grid. `map:cell(x, y)` finds the cell at a point of the map; `map:cell_center` and `map:cell_corners` go
  back, in map pixels or, with the same `{ origin, scale }` as object queries, on the screen.
- `map:neighbors(column, row, { diagonal })`, `map:distance`, `map:line`, `map:range(column, row, steps)` and
  `map:find(tile, layer?)` answer with lists of `{ column, row }`.
- `map:path(column, row, to_column, to_row, opts?)` returns the cells of the cheapest way and its cost, or nil.
  `map:reachable(column, row, cost, opts?)` returns all cells in reach with their `cost`. Options: `layer`, `blocked` (tile
  IDs), `solid = false` to walk through walls, `cost` (by tile ID), `diagonal`, `max_cost`, `max_cells`.
- `map:animate(tile, { 5, 6, 7 }, 0.2)` plays pictures in place of a tile; animations made in Tiled play by themselves.
- `map:collide2d` bakes diamonds and hexagons as polygons, and `map:move` slides a box along their slanted sides.
- In code: `Tilemap.new({ texture = "hex.png", orientation = "hexagonal", tile = {56, 64}, side_length = 32, art = {56, 80},
  columns = 9, data = {...} })`. `art` is the size of one picture when it is not that of the cell.
- `map.object_layers` lists full paths; `map.layers` still lists only tile layers. `map:objects("Port/Route")`
  returns fresh snapshots in source order, including hidden entries (`visible = false`). `map:object(layer, nameOrId)`
  also accepts a numeric Tiled ID. A missing object returns `nil`; an unknown layer or ambiguous match raises an error.
- Coordinates are pixels, not one-based cells: `origin + (position + inherited offsets) * scale`. Default origin is
  `{0, 0}`, default scale is 1. Rectangles start at the top left; `points` holds their
  corners, which form a diamond on an isometric map. Camera and parallax do not affect these queries.
  Rotated shapes, ellipses, paths, text, templates and tile objects are skipped. A map containing only object layers
  needs no tileset; a blank starter grid with no tileset is ignored.
- `entry.type` uses the Tiled class or legacy type. `entry.properties` maps custom names to plain JSON values,
  including nested class data. File paths stay strings and object references stay IDs. Queries allow up to 16 levels
  of nested containers and 65,536 objects and property values combined.

- `Tilemap.new({ texture = "tiles.png", tile = 16, columns = 3, data = { 1, 1, 0 }, solid = { 1 } })` builds a grid in
  code. Use `layers = { { name = "ground", data = {...} }, { name = "walls", data = {...} } }` for ordered layers.
- `draw.tilemap(map, x, y, { scale, layer, color, filter })` draws the visible tiles in map order. Each tileset can have its
  own tile size, margin, spacing and artwork offset. Group layers pass their offset, visibility, tint, opacity and
  parallax to their children. Pass a `group/layer` name to draw or edit just that layer.
- To paint spawn points or pickups, set the Tiled boolean property `spark.markers = true` on a tile layer or
  group. Its cells are editable and `map:get` still reads them. They don't appear in an ordinary `draw.tilemap`
  or contribute to `map:solid`, `map:move` or an unfiltered `map:collide2d`. Selecting the layer explicitly still
  lets you draw its icons or bake its solid cells as sensors.
- `map:get(column, row, layer?)`, `map:set(column, row, tile, layer?)` and `map:cell(x, y)` use one-based cell coordinates:
  a Tiled cell at `(-2, -1)` is `(-1, 0)` in Spark. `0` is empty; tile IDs start at 1 and retain gaps between sets.
  On infinite maps, `map.width` and `map.height` describe the loaded chunk span, not a limit on where you can place tiles.
- `map:autotile(column, row, connected, variants, layer?)` recomputes the cell and those around it in one operation.
  `connected` lists IDs in the same family. `variants[mask]` selects the new ID. Bits from 0 to 7 stand for N, E, S, W,
  NE, SE, SW, NW. North is the upper right side of an isometric or staggered cell; hexagons have 6 bits (0 to 63), clockwise
  from the top. If a needed rule is missing, none of the cells change.
- `map:solid(column, row)` tests the cell across layers. Mark a tile with the Tiled boolean property `solid = true` or use
  `map:set_solid(tile, true)`. `local x, y, hit = map:move(x, y, w, h, dx, dy)` moves an axis-aligned box from its top-left
  corner in map pixels (`hit.down` means it hit a floor). Movement uses layer offsets and full solid cells; the camera,
  parallax and a tileset's artwork offsets do not move the collision grid. A move of thousands of tiles is an error.
- `map:collide2d(object, opts?)` bakes the solid cells into a static `body2d` on `object`, merging adjacent cells.
  It returns the number of shapes; zero removes the old XY body. Use an empty object at the map's draw origin and
  the same positive `scale` as `draw.tilemap`. `layer` limits baking to one named tile layer (by default all non-marker
  layers, including hidden ones); `collision_layer`, `sensor`, and `friction` apply to the whole body. Bake again after
  edits to cells or solid flags. An object with a 3D body is rejected without changing it.

## Pictures and inspection

```
spark screenshot path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--out FILE] [--json]
spark inspect path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--screenshot FILE] [--json]
```

Both run headless, with the same `--seed` and scripted `--input` file (one event per line, see `spark . --help`), so
the same command gives the same frame. `spark screenshot` renders N frames and writes the last one; `spark inspect`
dumps the scene after N frames and may save that same frame with `--screenshot`. In JSON both report the run they
made:

```json
{"command":"inspect","ok":true,"requested_frames":5,"frames":5,"object_count":2,"run":{"seed":7,"frame":5,"viewport":[320,180],"input":null},"screenshot":{"path":".../shot.png","width":320,"height":180},"scene":{...}}
```

`run.frame` is the frame that was inspected, not the one requested (`--frames 0` is a startup snapshot); `screenshot`
is absent unless asked for. `--frames 0 --screenshot` is a usage error: before a frame ran there is no picture.

In the MCP server, `spark_inspect` with `screenshot: true` returns the scene and the PNG of one run, and a tool that
runs a long headless job (check, screenshot, inspect) no longer delays the answers to other requests.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `draw` (table)

```luau
draw.rect(x: number, y: number, w: number, h: number, color: ColorLike?, opts: RectOptions?)
draw.nine(texture: Texture | string, x: number, y: number, w: number, h: number, opts: NineOptions?)
draw.on_top(body: () -> ())
draw.circle(x: number, y: number, r: number, color: ColorLike?, opts: { line: number? }?)
draw.line(x1: number, y1: number, x2: number, y2: number, color: ColorLike?, width: number?)
draw.polygon(points: { number }, color: ColorLike?, opts: { line: number? }?)
draw.sprite(texture: Texture | string, x: number, y: number, opts: { w: number?, h: number?, scale: number?, rotation: number?, color: ColorLike?, align: Align?, flip_x: boolean?, flip_y: boolean?, region: { number }?, grid: { number }?, frame: number?, frames: { number }?, fps: number?, filter: ("nearest" | "linear")?, }?)
draw.light2d(opts: { x: number?, y: number?, color: ColorLike?, energy: number?, radius: number?, falloff: number?, shadows: boolean?, soft: number?, layer: ("ui" | "scene")?, }?)
draw.bones(object: Object, opts: { color: ColorLike?, width: number? }?)
draw.sprites(entries: { { texture: Texture | string, x: number, y: number, depth: number?, opts: { [string]: any }? } })
draw.text(text: string | number, x: number, y: number, opts: TextOptions?) -> (number, number)
draw.measure(text: string | number, opts: { size: number?, font: Font?, width: number? }?) -> (number, number)
draw.push()
draw.pop()
draw.translate(x: number, y: number)
draw.rotate(radians: number)
draw.scale(sx: number, sy: number?)
draw.layer(name: ("ui" | "scene")?) -> string
draw.filter(mode: "nearest" | "linear")
draw.stats() -> { [string]: number }
draw.tilemap(map: Tilemap, x: number, y: number, opts: { scale: number?, layer: string?, color: ColorLike?, filter: ("nearest" | "linear")? }?)
draw.camera(x: number, y: number, zoom: number?, rotation: number?)
draw.pixel_camera(x: number, y: number, zoom: number?)
draw.spark_badge(opts: { align: Align?, margin: number?, width: number?, alpha: number?, x: number?, y: number? }?) -> (boolean, boolean)
```

- `nine`: a frame picture: its corners keep their size, its edges and its middle stretch
- `on_top`: draws what the function draws over everything else of the layer
- `light2d`: Light what is drawn after it on its layer: a point of light with a radius, applied per pixel on the GPU. `shadows` makes 2D bodies and solid tile cells (merged into long walls) between it and a shape cast a shadow; `soft` is the width of the shadow edge in pixels. `layer` defaults to the current draw layer.
- `bones`: Draws the bones of an object's attached 2D skeleton as lines and joints.
- `text`: Draw on the active canvas layer at x,y in virtual pixels; return the text block's width and height.
- `camera`: what is drawn next is seen from (x, y) in the middle of the screen (undo with draw.push / draw.pop)
- `pixel_camera`: Snap the camera to the active layer's pixel grid and use nearest-neighbour filtering.

### `RectOptions` (type)

```luau
type RectOptions = { align: Align?, line: number?, radius: (number | { number })?, gradient: Gradient2d?, border: number?, border_color: ColorLike?, shadow: BoxShadow?, blur: number?, texture: (Texture | string)?, region: { number }?, filter: ("nearest" | "linear")?, }
```

- `align`: `Align?`
- `line`: `number?` - only an outline, this wide
- `radius`: `(number | { number })?` - corner radius: one, or top left, top right, bottom right, bottom left
- `gradient`: `Gradient2d?`
- `border`: `number?`
- `border_color`: `ColorLike?`
- `shadow`: `BoxShadow?`
- `blur`: `number?` - blurs what was drawn behind the box, 0..64 (on the ui layer)
- `texture`: `(Texture | string)?`
- `region`: `{ number }?` - the part of the texture, in pixels: x, y, width, height
- `filter`: `("nearest" | "linear")?`

### `NineOptions` (type)

```luau
type NineOptions = { border: (number | { number })?, scale: number?, color: ColorLike?, tile: boolean?, fill: boolean?, region: { number }?, filter: ("nearest" | "linear")?, }
```

- `border`: `(number | { number })?` - width of the frame in texture pixels: one, or left, top, right, bottom
- `scale`: `number?` - size of the frame on the screen against its size in the texture (default 1)
- `color`: `ColorLike?`
- `tile`: `boolean?` - repeat the edges and the middle instead of stretching them
- `fill`: `boolean?` - false leaves the middle out
- `region`: `{ number }?`
- `filter`: `("nearest" | "linear")?`

### `Gradient2d` (type)

```luau
type Gradient2d = ColorLike | { to: ColorLike, angle: number?, radial: boolean? }
```

A second color, or a table: `angle` in radians (0 = to the right, default a quarter turn = down), `radial` = from the middle.

### `BoxShadow` (type)

```luau
type BoxShadow = boolean | ColorLike | { x: number?, y: number?, blur: number?, spread: number?, color: ColorLike? }
```

`true`, a color, or a table; `spread` makes it larger than the box.

### `Tilemap` (table)

```luau
Tilemap.new(opts: { texture: Texture | string,  tile: (number | vector | { number })?,  art: (number | vector | { number })?, columns: number, set_columns: number?, solid: { number }?, data: { number }?, layers: { { name: string, data: { number } } }?,  orientation: ("orthogonal" | "isometric" | "staggered" | "hexagonal")?,  stagger_axis: ("x" | "y")?, stagger_index: ("odd" | "even")?,  side_length: number?, }) -> Tilemap
Tilemap.load(path: string) -> Tilemap
```

- `new`: Size of a cell. Default 16. Size of one picture of the texture when it is not that of a cell. It stands on the lower left corner of the cell. Default "orthogonal". As in Tiled: rows ("y") or columns ("x") are moved, the odd or the even ones. Default "y" and "odd". Length of the straight side of a hexagon.
- `load`: Load a Tiled JSON map of any orientation by path or asset ID. Use CSV layer data and image atlases (inline or external .tsj). A boolean spark.markers on a layer or group excludes its cells from automatic drawing and collisions. Read points and rectangles with map:objects or map:object. An object-only level needs no tileset.

### `screen` (table)

```luau
screen.width: number
screen.height: number
screen.scale: number
screen.ambient: ColorLike
screen.pixel_width: number
screen.pixel_height: number
screen.headroom: number
screen.mouse() -> (number, number)
screen.center() -> (number, number)
```

- `ambient`: Ambient light every 2D draw of the frame starts from; white (the default) leaves colors unchanged. Dark + lights = night. The GPU applies it to the whole frame, so its position among the draws does not matter.
- `headroom`: how many times brighter than white the picture can be now: 1 unless graphics.hdr works on this monitor

### `particles2d` (table)

A 2D emitter in canvas coordinates: virtual pixels, Y down. Distances are pixels, times seconds. `particles2d.emit`
makes one; it is simulated every frame and drawn after `render()`.

```luau
particles2d.emit(spec: { x: number?, y: number?, rate: number?, life: (number | { number })?, speed: (number | { number })?, direction: (number | vector)?, spread: number?, radius: number?, gravity: (number | vector)?, drag: number?, size: (number | { number })?, color: any?, max: number?, duration: number?, seed: number?, layer: ("ui" | "scene")?, gpu: boolean?, texture: (string | Texture)?, blend: ("alpha" | "additive")?, angle: (number | { number })?, spin: (number | { number })?, }) -> Emitter2d
particles2d.clear()
```

- `emit`: x, y = position. `direction` is an angle in radians (0 = right, pi/2 = down) or a vector; particles are born in a cone of half-angle `spread` around it and within `radius` pixels. `color` is `{ from, to }` (two colors). `layer` defaults to "scene" when that layer already has vertices, else "ui". At most 4000 particles, or a million with `gpu = true`, where the graphics card moves them; `texture`, `blend`, `angle` and `spin` work only there.
- `clear`: Removes every emitter.

### `Skeleton2d` (table)

A 2D skeleton loaded from JSON: bones (name, parent?, x, y, rotation, length) and animations
(duration, looped?, tracks = { { bone, keys = { { time, x?, y?, rotation? } } } }). Parents must come first.

```luau
Skeleton2d.load(path: string) -> Skeleton2d
```

### `Tilemap` (class)

```luau
tilemap.columns: number
tilemap.rows: number
tilemap.width: number
tilemap.height: number
tilemap.tile_width: number
tilemap.tile_height: number
tilemap.orientation: "orthogonal" | "isometric" | "staggered" | "hexagonal"
tilemap.stagger_axis: ("x" | "y")?
tilemap.stagger_index: ("odd" | "even")?
tilemap.side_length: number
tilemap.layers: { string }
tilemap.object_layers: { string }
tilemap:objects(layer: string, opts: TileObjectOptions?) -> { TileObject }
tilemap:object(layer: string, nameOrId: string | number, opts: TileObjectOptions?) -> TileObject?
tilemap:get(column: number, row: number, layer: string?) -> number
tilemap:set(column: number, row: number, tile: number, layer: string?)
tilemap:cell(x: number, y: number) -> (number, number)
tilemap:cell_center(column: number, row: number, opts: TileObjectOptions?) -> (number, number)
tilemap:cell_corners(column: number, row: number, opts: TileObjectOptions?) -> { number }
tilemap:neighbors(column: number, row: number, opts: { diagonal: boolean? }?) -> { TileCell }
tilemap:distance(column: number, row: number, to_column: number, to_row: number, opts: { diagonal: boolean? }?) -> number
tilemap:line(column: number, row: number, to_column: number, to_row: number) -> { TileCell }
tilemap:range(column: number, row: number, steps: number, opts: { diagonal: boolean? }?) -> { TileCell }
tilemap:find(tile: number | { number }, layer: string?) -> { TileCell }
tilemap:path(column: number, row: number, to_column: number, to_row: number, opts: TileWalkOptions?) -> ({ TileCell }?, number?)
tilemap:reachable(column: number, row: number, cost: number, opts: TileWalkOptions?) -> { TileReach }
tilemap:animate(tile: number, frames: { number }?, seconds: (number | { number })?)
tilemap:solid(column: number, row: number) -> boolean
tilemap:set_solid(tile: number, on: boolean)
tilemap:collide2d(object: Object, opts: { scale: number?, layer: string?, collision_layer: string?, sensor: boolean?, friction: number? }?) -> number
tilemap:autotile(column: number, row: number, connected: { number }, variants: { [number]: number }, layer: string?) -> number
tilemap:move(x: number, y: number, w: number, h: number, dx: number, dy: number) -> (number, number, { left: boolean, right: boolean, up: boolean, down: boolean })
```

- `width`: Size of the whole map in pixels.
- `tile_width`: Size of the box around one cell.
- `stagger_axis`: Which way every second line is moved: "y" moves rows, "x" moves columns. Nil on square and isometric maps.
- `stagger_index`: Whether the odd or the even lines are moved, counted from 0 as Tiled does.
- `side_length`: Length of the straight side of a hexagon, 0 on other maps.
- `layers`: Tile layers only. Object layers have their own index and never change map:get's default layer.
- `object_layers`: Full Tiled object-layer paths in source order. Empty on Tilemap.new.
- `objects`: Points and axis-aligned rectangles in file order. Group and layer offsets are applied before scale and origin.
- `object`: Look up a unique name or numeric Tiled ID. Missing or unsupported objects return nil; ambiguous matches are errors.
- `get`: One-based column and row. A Tiled layer with spark.markers=true remains readable by name.
- `cell`: The cell at a point of the map in pixels.
- `cell_center`: The middle of a cell, in map pixels or where `opts` place the map.
- `cell_corners`: The outline of a cell as x1, y1, x2, y2, ... clockwise, for `draw.polygon`.
- `neighbors`: Cells that share a side: 4, or 6 on a hexagonal map, clockwise from the top. `diagonal` adds the 4 at the corners. Cells outside a finite map are left out.
- `distance`: Steps between two cells on an empty map.
- `line`: The cells of a straight line, both ends included.
- `range`: The cells within so many steps, the middle included. At most 500 steps.
- `find`: The cells of a layer with this tile, or with one of these tiles.
- `path`: The cheapest way around walls, both ends included, and its cost. Nil when there is none.
- `reachable`: Where a unit can go for a cost, nearest first. The first cell is its own, with cost 0.
- `animate`: Shows `frames` one after another wherever `tile` is drawn. `seconds` is one time for all of them or a list. Nil frames stop it. Animations made in Tiled play without this.
- `collide2d`: Replace the object's static XY body with merged solid cells. Marker layers require an explicit layer. Returns the number of shapes.
- `autotile`: Update this cell and those around it. `variants[mask]` selects a tile; mask bits are N, E, S, W, NE, SE, SW, NW. North of an isometric or staggered cell is its upper right side. Hexagons have 6 bits, clockwise from the top.

### `TileObject` (type)

```luau
type TileObject = { id: number?, layer: string, name: string, type: string, shape: "point" | "rectangle", x: number, y: number, width: number, height: number, points: { number }?, visible: boolean, properties: { [string]: any }, }
```

A fresh snapshot of a Tiled point or unrotated rectangle, not a Spark scene object.

- `id`: `number?` - Positive Tiled object ID, or nil if the source has none.
- `layer`: `string` - Full group/layer path.
- `name`: `string`
- `type`: `string` - Tiled class, falling back to the legacy type and then the empty string.
- `shape`: `"point" | "rectangle"`
- `x`: `number` - Point position or top-left corner in pixels, Y down. On an isometric map a rectangle is a diamond, and this is the corner of the box around it.
- `y`: `number`
- `width`: `number` - Scaled full extents; both zero for a point.
- `height`: `number`
- `points`: `{ number }?` - The four corners of a rectangle as x1, y1, x2, y2, ... for `draw.polygon`. Nil for a point.
- `visible`: `boolean` - Includes inherited visibility, opacity and tint alpha. Hidden objects are still queryable.
- `properties`: `{ [string]: any }` - Custom JSON values by name. File paths and object IDs are data, not resolved references.

### `TileObjectOptions` (type)

```luau
type TileObjectOptions = { origin: (vector | { number } | { x: number, y: number })?, scale: number?, }
```

- `origin`: `(vector | { number } | { x: number, y: number })?` - Map draw origin, after scaling. Default {0, 0}. A vector uses its x and y.
- `scale`: `number?` - Same positive scale as draw.tilemap. Default 1.

### `TileCell` (type)

```luau
type TileCell = { column: number, row: number }
```

One-based column and row of a cell.

- `column`: `number`
- `row`: `number`

### `TileReach` (type)

```luau
type TileReach = { column: number, row: number, cost: number }
```

A cell of `map:reachable` with what it costs to get there.

- `column`: `number`
- `row`: `number`
- `cost`: `number`

### `TileWalkOptions` (type)

```luau
type TileWalkOptions = { layer: string?, blocked: { number }?, solid: boolean?, cost: { [number]: number }?, diagonal: boolean?, max_cost: number?, max_cells: number?, }
```

- `layer`: `string?` - Layer whose tiles `blocked` and `cost` name. Default the first one.
- `blocked`: `{ number }?` - Tile IDs nobody can enter, besides the solid ones.
- `solid`: `boolean?` - Solid cells stop the walk. Default true.
- `cost`: `{ [number]: number }?` - Cost of a step onto a tile, by its ID. Default 1.
- `diagonal`: `boolean?` - Also step over the corners of squares and diamonds, for 1.41 of the cost, but not past the corner of a wall.
- `max_cost`: `number?` - Give up on paths that cost more.
- `max_cells`: `number?` - Give up after looking at so many cells. Default 200000.

### `Emitter2d` (class)

A running 2D emitter.

```luau
emitter2d.count: number
emitter2d.emitting: boolean
emitter2d.x: number
emitter2d.y: number
emitter2d.rate: number
emitter2d:burst(count: number)
emitter2d:stop()
emitter2d:remove() -> boolean
```

- `count`: Particles alive right now.
- `emitting`: Paused or running; `false` lets the live particles finish.
- `x`: Emitter position in canvas coordinates.
- `rate`: Particles per second.
- `stop`: Stops making new particles; the live ones finish, then the emitter is removed.
- `remove`: Removes the emitter and its particles now; false when it is already gone.

### `Skeleton2d` (class)

```luau
skeleton2d:tostring() -> string
```

### `TextOptions` (type)

```luau
type TextOptions = { size: number?, color: ColorLike?, align: Align?, font: Font?, width: number?, line_height: number?, shadow: (boolean | ColorLike)?, outline: number?, outline_color: ColorLike?, glow: number?, glow_color: ColorLike?, smooth: boolean?, }
```

- `size`: `number?`
- `color`: `ColorLike?`
- `align`: `Align?`
- `font`: `Font?`
- `width`: `number?`
- `line_height`: `number?`
- `shadow`: `(boolean | ColorLike)?`
- `outline`: `number?` - width of a line around the letters, and its color (default black)
- `outline_color`: `ColorLike?`
- `glow`: `number?` - how far the letters glow, and in what color (default: that of the text)
- `glow_color`: `ColorLike?`
- `smooth`: `boolean?` - drawn from a shape that stays sharp at any size and rotation: for text that is scaled every frame


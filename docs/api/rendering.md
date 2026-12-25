# Meshes, materials, camera and lights

> Meshes, textures, materials, colors, the camera, lights and graphics settings.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Meshes, textures, materials, colors

Primitives are centered at the origin (a cube of size 1 spans -0.5..0.5). Same parameters = same shared mesh, so calling `Mesh.cube()` in a loop is cheap.

| Function | Notes |
|---|---|
| `Mesh.cube(size=1)` | |
| `Mesh.box(w=1, h=1, d=1)` | |
| `Mesh.plane(w=10, d=w)` | flat on XZ, facing up |
| `mesh:free()` | drops a `Mesh.custom` mesh that is not needed any more (games that make meshes all the time) |
| `Mesh.quad(w=1, h=w)` | vertical on XY, facing +Z |
| `Mesh.box/plane/quad(..., { tile = 2, cell = 1 })` | optional last arg: `tile` = meters per texture repeat (world-scale UVs, no stretching on long walls), `cell` = subdivide faces into cells of this size (better vertex lighting, less PS1 warping) |
| `Mesh.sphere(radius=0.5, segments=24)` | |
| `Mesh.cylinder(radius=0.5, height=1, segments=24)` | |
| `Mesh.triangles({p1, p2, p3, ...})` | counter-clockwise triangles, flat normals |
| `Mesh.custom(positions, indices, uvs?, normals?)` | indexed mesh: `positions` = `{vector}`, `indices` = 1-based, 3 per triangle, counter-clockwise seen from the side that shows (the back side is culled: a reversed triangle is invisible unless the material is `double_sided`), `uvs` = flat `{u1, v1, u2, v2, ...}`, `normals` = `{vector}` (smooth normals are computed when omitted). For swept tunnels, terrain, any generated geometry |
| `Texture.load("img.png")` | PNG, JPEG, BMP or WebP, path relative to the game folder, cached; the picture changes in the running game when the file is saved |
| `Texture.checker(a="white", b="gray", cells=8, size=64)` | |
| `Texture.solid(color)` | |
| `texture:free()` | drops the pixels when a level is left; what still uses it is drawn without a texture, `Texture.load` reads the file again |
| `Material.color(c)` | lit solid color |
| `Material.unlit(c)` | ignores lighting |
| `Material.texture(tex_or_path, tint="white")` | |
| `Material.checker(a, b, repeats=1)` | 2x2 checker repeated `repeats` times across the surface |
| `mat:tiling(x, y=x)`, `mat:with_color(c)`, `mat:with_unlit(true)` | return a modified copy |
| `mat:with_blend("alpha")` | `"auto"` (default: alpha when color alpha < 1), `"opaque"`, `"alpha"` (glass, water, fades), `"additive"` (fire, glow) |
| `mat:with_double_sided(true)`, `mat:with_cast_shadow(false)` | draw back faces (leaves, flags); no sun shadow |
| `mat.blend`, `mat.double_sided`, `mat.cast_shadow` | read; objects also have `obj.blend`, `obj.double_sided`, `obj.cast_shadow` (read/write, also `spawn` props) |
| `Material.pbr(c="white", metallic=0, roughness=0.5)` (pixels with alpha < 0.3 are cut out of opaque materials: foliage, fences) | physically based (Cook-Torrance GGX): metals reflect the ambient light and have tinted highlights |
| `mat:with_metallic(m)`, `mat:with_roughness(r)` | 0..1 (clamped); either one turns PBR shading on |
| `mat:with_clearcoat(amount, roughness=0.05)`, `mat.clearcoat`, `mat.clearcoat_roughness` | clear lacquer layer over the material (car paint, varnished wood, glazed tiles): its own sharp highlight and reflection on top; 0..1, turns PBR on |
| `mat:with_mirror()`, `mat.mirror` | a flat mirror: the scene is drawn once more for it, so it also shows what is behind the camera. Walls, polished floors, still water; the mesh must be flat (a plane, a thin box) and the roughness low (blurred up to 0.35, gone at 0.7). A plain material becomes polished metal, a PBR one keeps its look: `Material.pbr("#302820", 0, 0.1):with_mirror()` is a wet floor. On an object: `obj.mirror = true` |
| `mat:with_iridescence(amount, thickness=400, ior=1.33)`, `mat.iridescence`, `mat.iridescence_thickness`, `mat.iridescence_ior` | a thin film whose reflection changes color with the angle: soap bubbles, petrol on a puddle, beetles, tempered steel. The thickness in nanometres sets the colors. Turns PBR on. On an object: `obj.iridescence` and the others |
| `mat:with_sheen(amount, roughness=0.5)`, `mat.sheen`, `mat.sheen_roughness` | fabric sheen: a soft glow at grazing angles tinted by the color (velvet, cotton, felt, dust); 0..1, turns PBR on |
| `mat:with_sheen_color(c, roughness=0)`, `mat.sheen_color` | independent fabric tint (sRGB like other colors); sets amount to 1 and enables PBR. With no tint, sheen follows the base color. Use `with_sheen` to adjust its strength. |
| `mat:with_sheen_maps(color, roughness)`, `mat.sheen_color_map`, `mat.sheen_roughness_map` | multiply fabric color by sRGB RGB and fabric roughness by linear alpha. Pass textures, paths or `nil` to clear a slot. The two maps may be the same texture. |
| `mat:with_transmission(amount, ior=1.5, thickness=0.05, tint="white")`, `mat.transmission`, `mat.ior`, `mat.thickness`, `mat.transmission_tint` | glass, water, ice: `amount` 0..1 of the opaque scene behind shows through, bent by `ior` (1.5 glass, 1.33 water, 2.4 diamond), tinted by `thickness` metres of the volume and by `tint` (the color kept after 5 cm); draws transparent and PBR |

| `mat:with_subsurface(amount, color, radius=0.1)`, `mat:with_subsurface_thickness(metres)`, `mat.subsurface`, `mat.subsurface_color`, `mat.subsurface_radius`, `mat.subsurface_thickness` | subsurface scattering (skin, wax, marble, back-lit leaves): the diffuse wraps past the terminator and thin parts glow through with the light behind them; `amount` 0..1, `color` tints the scattered light, `radius` is its mean free path in metres, `thickness` how much material the light crosses (default 0.05); turns PBR on |
| `mat:with_emissive(c)` | light the surface gives off by itself (screens, lava, lamps); works in every mode, pairs well with bloom |
| `mat:with_emissive_map(tex_or_path)`, `mat.emissive_map`, `obj.emissive_map` | where the surface glows: multiplied with `emissive` (set it too, usually `"white"`); also a `spawn` prop |
| `mat:with_alpha_cutoff(n)`, `mat.alpha_cutoff`, `obj.alpha_cutoff` | opaque surfaces cut out pixels with less alpha (default 0.3; 0 = none); also a `spawn` prop |
| `mat:with_orm_map(tex_or_path)`, `mat.orm_map`, `obj.orm_map` | packed surface data for PBR: R = ambient occlusion, G = roughness (x `roughness`), B = metallic (x `metallic`); holds data, not colors (also a `spawn` prop `orm_map`) |
| `mat:with_normal_map(tex_or_path)` | tangent-space normal map (OpenGL convention, green = up); `nil` removes it; works with and without PBR |
| `mat.pbr`, `mat.metallic`, `mat.roughness`, `mat.emissive`, `mat.normal_map` | read; objects have the same names (read/write, also `spawn` props); setting `obj.metallic` / `obj.roughness` turns PBR on, but an explicit `pbr = false` in the same spawn table takes priority |
| `obj.lod = { {20, mid}, {60, low} }` | level of detail: from 20 m away draw `mid`, from 60 m `low` (also a `spawn` prop; `{}` = off) |
| `Color.rgb(r,g,b)`, `Color.rgba(r,g,b,a)`, `Color.hex("#ff8800")`, `Color.lerp(a,b,t)` | |
| `Color.RED`, `Color.SKY`, ... | uppercase names of the color list above |
| `color.r .g .b .a`, `color:lerp(c, t)`, `color:with_alpha(a)` | |

## Camera, lights

- `camera.position`, `camera.x/y/z`, `camera.rotation` (euler), `camera.fov` (degrees, default 60), `camera.near`, `camera.far`
- `camera:look_at(vec_or_obj)`, `camera:translate(v)`, `camera:forward()`, `camera:right()`, `camera:up()`
- `camera.ortho = 20` - orthographic camera showing 20 m vertically (strategy, 2.5D, editors); `nil` = perspective
- `camera:world_to_screen(pos)` -> `x, y, depth` in window pixels (nil when behind the camera)
- `camera:screen_to_ray(x?, y?)` -> `origin, direction` (default: mouse position)
- Default camera: (0, 3, 8) looking at the origin.
- `sun(direction, color?, intensity?)` - direction the light travels, e.g. `vec3(-0.5, -1, -0.3)`
- `ambient(color)`, `background(color)`, `fog(color, near=10, far=60)`, `fog(nil)` to disable
- `sky({ top = "sky", bottom = "#40382f", cubemap = "sky.png", blend = 1, lighting = 0 })` - sky behind everything
  instead of the flat background; every key is optional, `sky(true)` = default blue sky, `sky(nil)` to remove.
- `sky({ atmosphere = true, turbidity = 2, lighting = 1 })` - a physically based sky (Rayleigh + Mie scattering) baked
  from the current sun: blue overhead, red at sunset, a sun disk and a lit ground below the horizon. With `lighting`
  it also lights and reflects in PBR materials. Moving the sun re-bakes it (a day cycle is just `sun(...)` every
  frame; the sky follows once the sun has turned half a degree, and the lighting follows the sky); `follow_sun = false`
  keeps the first bake.
  `top` / `bottom` = gradient colors straight up / down; `cubemap` = image path of a 6:1 horizontal strip of square
  faces in +X, -X, +Y, -Y, +Z, -Z order (cached by path), drawn over the gradient with `blend` (0..1);
  `lighting` = image-based lighting strength: 0 keeps `ambient()`, above 0 the sky lights objects from every
  direction (blue from above, ground color from below) and PBR metals reflect it (rougher = blurrier)
- `sky({ clouds = 0.5, stars = 1, moon = true, lighting = 1 })` adds clouds whose lighting follows the sun,
  stars that fade in after sunset and a moon opposite the sun. Cloud shapes and star positions stay fixed as the
  sun moves. `clouds` (coverage) and `stars` (brightness) are clamped to 0..1 and default to 0; `moon` defaults to
  false. Setting any of these options, even to 0 or false, selects the procedural sky. Omit all three when using
  an image `cubemap`. With `lighting` enabled, the same sky appears in PBR reflections and lights the scene.
- Point / spot lights (up to 256 nearest visible lights per frame; a light the budget leaves out, or that no cluster lists, is counted in `lights_dropped`, and a pair a full cluster cuts in `cluster_overflow` of the `bench` / `inspect` JSON; up to 256 of them can cast shadows):
  - `light()` creates a point light with default settings. To place and tune it, use e.g.
    `light({ type = "point", color = "#ffd9a0", intensity = 1.5, range = 8, position = vec3(0, 3, 0) })` -> Object (invisible, only light)
  - `light({ type = "spot", angle = 30, softness = 0.3, ... })` - cone along the object's forward (-Z); aim with `rotation` or `obj:look_at(...)`
  - `light({ type = "rect", width = 2, height = 1, ... })` - a glowing panel: windows, lamps, screens. It shines along -Z, and
    PBR surfaces reflect its shape
  - `layers = 2` or `{ 1, 3 }`: the light only reaches objects with one of these `render_layers`
  - `cookie = "window.png"`: a picture in front of a spot light (blinds, leaves); `profile = "lamp.ies"`: how a real lamp spreads its
    light, from the file of its maker
  - `shadows = true` (also `obj.light.shadows`): the light casts shadows (PCF). Only the `graphics.light_shadows`
    nearest such lights in view get one; `obj.cast_shadow = false` keeps an object out. The object the light is attached to
    (a bulb mesh around it) never shadows its own light; a *separate* mesh spawned at the same position does, and hides
    the whole light, so attach the bulb with `spawn(..., { light = ... })` or put the light on the bulb object
  - `spawn(mesh, mat, { position = vec3(0, 3, 0), light = { type = "point" } })` attaches a light to the mesh.
    The nested `LightOptions` table holds only light settings; put `position`, `rotation`, `parent` and `name` on the object.
    Standalone `light(...)` takes a `LightSpec` with these object fields at the top level.
  - `obj.light` is a live handle or `nil`. Read or set `.type .color .intensity .range .shadows`; assign a light with
    `obj.light = {...}` or remove it with `obj.light = nil`. Range defaults to 10 m for point lights, 15 m for spots.
    Only spots accept `.angle` (degrees) and `.softness`; both read as `nil` on point lights.
  - Flicker: change `obj.light.intensity` in `update`; flashlight: spot light that follows `camera.position/rotation`

## Labels, sprites and outlines

```lua
local name = label("Guard", { position = vec3(0, 2.2, 0), parent = guard, size = 0.3, outline = 0.08 })
name.text = "Guard (sleeping)"
name:set_label({ color = "red" })

spawn(Mesh.quad(2, 3), Material.texture("tree.png"):with_billboard("upright"))       -- turns to the camera
flame.material = Material.texture("fire.png"):with_unlit():with_frame(8, 4, frame)      -- one frame of a sprite sheet
chest.material = chest.material:with_outline("yellow", 4)                                -- seen where the chest is
enemy.material = enemy.material:with_outline("red", 3, true)                             -- also through walls
```

A label is an object: move, parent, hide and destroy it like any other. `billboard = "none"` in its options makes a sign that stays where it
is. The width of an outline is in pixels of a 1080 pixels high screen, so it looks the same at every resolution.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `Mesh` (table)

```luau
Mesh.cube(size: number?) -> Mesh
Mesh.box(w: number?, h: number?, d: number?, opts: MeshOptions?) -> Mesh
Mesh.plane(w: number?, d: number?, opts: MeshOptions?) -> Mesh
Mesh.quad(w: number?, h: number?, opts: MeshOptions?) -> Mesh
Mesh.sphere(radius: number?, segments: number?) -> Mesh
Mesh.cylinder(radius: number?, height: number?, segments: number?) -> Mesh
Mesh.plant(kind: PlantKind, opts: PlantOptions?) -> Mesh
Mesh.triangles(points: { vector }) -> Mesh
Mesh.custom(positions: { vector }, indices: { number }, uvs: { number }?, normals: { vector }?) -> Mesh
Mesh.extrude(spline: Spline, profile: { vector }) -> Mesh
```

- `plant`: A built-in plant, ready for `material.wind`.
- `extrude`: Sweeps a 2D profile along a spline. Two profile points make a flat strip (a road); three or more make a closed cross-section (a pipe). Profile X is the curve's side and Y its up.

### `Texture` (table)

```luau
Texture.load(path: string) -> Texture
Texture.load_async(path: string) -> Loading
Texture.checker(a: ColorLike?, b: ColorLike?, cells: number?, size: number?) -> Texture
Texture.solid(color: ColorLike) -> Texture
Texture.target(width: number, height: number?) -> Texture
Texture.compute(width: number, height: number?) -> Texture
```

- `load`: Loads a PNG, JPEG, BMP, WebP, HDR or EXR as a single texture; HDR and EXR keep light brighter than white. Use Video for playback.
- `load_async`: reads and decodes the file on a worker thread: poll `handle.ready` (or wait_until) and take `handle:get()`
- `target`: a picture a camera of `cameras` draws into: use it like any other texture. height defaults to width, at most 4096
- `compute`: a picture a compute shader writes (`shader.output`), brighter than white if it wants; black until then

### `Material` (table)

```luau
Material.color(color: ColorLike) -> Material
Material.unlit(color: ColorLike) -> Material
Material.texture(texture: Texture | string, tint: ColorLike?) -> Material
Material.checker(a: ColorLike, b: ColorLike, repeats: number?) -> Material
Material.pbr(color: ColorLike?, metallic: number?, roughness: number?) -> Material
```

### `Color` (table)

```luau
Color.rgb(r: number, g: number, b: number) -> Color
Color.rgba(r: number, g: number, b: number, a: number) -> Color
Color.hex(hex: string) -> Color
Color.lerp(a: ColorLike, b: ColorLike, t: number) -> Color
Color.WHITE: Color
Color.BLACK: Color
Color.GRAY: Color
Color.GREY: Color
Color.RED: Color
Color.GREEN: Color
Color.BLUE: Color
Color.YELLOW: Color
Color.ORANGE: Color
Color.PURPLE: Color
Color.PINK: Color
Color.BROWN: Color
Color.SKY: Color
Color.CYAN: Color
```

### `Shader` (table)

```luau
Shader.load(path: string) -> Shader
Shader.new(code: string, name: string?) -> Shader
```

- `load`: a .wgsl file, or a material graph (.graph.toml)

### `GpuBuffer` (table)

```luau
GpuBuffer.new(count: number | { number } | buffer) -> GpuBuffer
```

- `new`: a number of zeroed elements (up to 8388608), or the values themselves

### `Font` (table)

```luau
Font.fallbacks(...Font)
Font.load(path: string) -> Font
Font.emoji() -> Font?
```

- `fallbacks`: fonts asked for characters that a font does not have, in this order
- `emoji`: the emoji font of the operating system for `fallbacks`; nil where there is none, in checks and in tests

### `sun` (function)

```luau
sun(direction: vector, color: ColorLike?, intensity: number?, layers: Layers?)
```

### `ambient` (function)

```luau
ambient(color: ColorLike)
```

### `background` (function)

```luau
background(color: ColorLike)
```

### `fog` (function)

```luau
fog(color: ColorLike?, near: number?, far: number?)
```

### `sky` (function)

```luau
sky(spec: (SkySpec | boolean)?)
```

Sets the sky gradient and atmosphere; `false` removes the sky. Its fields: `spark api show SkySpec`.

### `label` (function)

```luau
label(text: string | number, opts: LabelOptions?) -> Object
```

### `LabelOptions` (type)

```luau
type LabelOptions = SpawnProps & { size: number?, font: Font?, width: number?, align: ("left" | "center" | "right")?, line_height: number?, outline: number?, outline_color: ColorLike?, pixels: number?, }
```

Text standing in the scene: a name above a head, a sign, damage numbers. The result is an ordinary object that turns to
the camera (`billboard = "none"` keeps it still); it can also take every key of SpawnProps.

### `Layers` (type)

```luau
type Layers = number | { number } | "all" | "none"
```

Render layers: one number 1 to 32, a list of them, "all" or "none".

### `Color` (class)

```luau
color.r: number
color.g: number
color.b: number
color.a: number
color:lerp(other: ColorLike, t: number) -> Color
color:with_alpha(a: number) -> Color
```

### `Mesh` (class)

```luau
mesh.read triangles: number
mesh.virtual_geometry: boolean
mesh:virtualize(options: { fallback: number? }?) -> Loading
mesh:free()
```

- `read triangles`: triangles in full detail; 0 after free()
- `virtual_geometry`: true when the mesh is drawn as virtual geometry. Set false to draw its coarse stand-in instead, true to go back
- `virtualize`: Cuts the mesh into clusters in the background, so that the GPU draws every part with the detail its size on the screen needs. For meshes with 1024 triangles and more; from then on every object with this mesh uses it. `fallback` = triangles of the coarse mesh kept for physics, blended materials and devices without support (32768)
- `free`: drops the data of a mesh made with Mesh.custom; objects that still use it draw nothing

### `Texture` (class)

```luau
texture.width: number
texture.height: number
texture:free()
```

- `free`: drops the pixels (a level is left); what still uses it is drawn without a texture, `Texture.load` reads the file again

### `Material` (class)

```luau
material.blend: BlendMode
material.double_sided: boolean
material.cast_shadow: boolean
material.pbr: boolean
material.metallic: number
material.roughness: number
material.emissive: Color
material.normal_map: Texture?
material.orm_map: Texture?
material.emissive_map: Texture?
material.alpha_cutoff: number
material.clearcoat: number
material.clearcoat_roughness: number
material.sheen: number
material.sheen_roughness: number
material.sheen_color: Color?
material.sheen_color_map: Texture?
material.sheen_roughness_map: Texture?
material.transmission: number
material.ior: number
material.thickness: number
material.transmission_tint: Color
material.subsurface: number
material.subsurface_color: Color
material.subsurface_radius: number
material.subsurface_thickness: number
material.mirror: boolean
material.iridescence: number
material.iridescence_thickness: number
material.iridescence_ior: number
material.anisotropy: number
material.anisotropy_rotation: number
material.height_map: Texture?
material.height_scale: number
material.detail_map: Texture?
material.detail_normal_map: Texture?
material.detail_tiling: number
material.detail_strength: number
material.render_layers: Layers
material.offset: vector
material.billboard: "none" | "full" | "upright"
material.outline_width: number
material.outline_color: Color
material.outline_through: boolean
material.wind: number
material:tiling(x: number, y: number?) -> Material
material:with_color(color: ColorLike) -> Material
material:with_unlit(on: boolean?) -> Material
material:with_blend(mode: BlendMode) -> Material
material:with_double_sided(on: boolean?) -> Material
material:with_cast_shadow(on: boolean?) -> Material
material:with_mirror() -> Material
material:with_iridescence(amount: number, thickness: number?, ior: number?) -> Material
material:with_anisotropy(amount: number, rotation: number?) -> Material
material:with_height_map(map: (Texture | string)?, depth: number?) -> Material
material:with_detail(color: (Texture | string)?, normal: (Texture | string)?, tiling: number?) -> Material
material:with_render_layers(layers: Layers) -> Material
material:with_offset(x: number, y: number?) -> Material
material:with_frame(columns: number, rows: number, frame: number) -> Material
material:with_billboard(mode: ("none" | "full" | "upright")?) -> Material
material:with_outline(color: ColorLike, width: number?, through: boolean?) -> Material
material:with_wind(amount: number) -> Material
material:with_metallic(metallic: number) -> Material
material:with_roughness(roughness: number) -> Material
material:with_emissive(color: ColorLike) -> Material
material:with_normal_map(texture: (Texture | string)?) -> Material
material:with_orm_map(texture: (Texture | string)?) -> Material
material:with_emissive_map(texture: (Texture | string)?) -> Material
material:with_alpha_cutoff(cutoff: number) -> Material
material:with_clearcoat(amount: number, roughness: number?) -> Material
material:with_sheen(amount: number, roughness: number?) -> Material
material:with_sheen_color(color: ColorLike, roughness: number?) -> Material
material:with_sheen_maps(color: (Texture | string)?, roughness: (Texture | string)?) -> Material
material:with_transmission(amount: number, ior: number?, thickness: number?, tint: ColorLike?) -> Material
material:with_subsurface(amount: number, color: ColorLike, radius: number?) -> Material
material:with_subsurface_thickness(thickness: number) -> Material
material:with_shader(shader: Shader?) -> Material
material:with_data(a: number, b: number?, c: number?, d: number?) -> Material
```

- `transmission`: how much of the opaque scene behind the surface shows through, 0..1 (glass, water, ice)
- `ior`: index of refraction that bends the scene behind: 1.33 water, 1.5 glass, 2.4 diamond
- `thickness`: metres of the volume the refracted light crosses (Beer-Lambert tint over this distance)
- `transmission_tint`: color the volume keeps after 5 cm (the tint of `with_transmission`)
- `mirror`: a flat mirror (see with_mirror)
- `iridescence`: thin film: amount 0..1, thickness in nanometres (0 to 2000), index of refraction
- `anisotropy`: -1..1: highlights stretched along (or across) the brushing of metal or hair; `anisotropy_rotation` in radians
- `height_map`: grey image, white = high; `height_scale` is the depth in repeats of the texture (0 to 0.5)
- `detail_map`: fine color and normal map repeated `detail_tiling` times, `detail_strength` 0..1
- `offset`: shift of the texture in repeats (x and y)
- `outline_width`: pixels of a 1080 pixels high screen, 0 = no outline
- `wind`: how much the wind bends it: 0 = not at all, 1 = like grass (see graphics.wind)
- `with_mirror`: a flat surface that shows the scene exactly; graphics.mirrors says how many are drawn. A material without PBR becomes polished metal, one with it keeps its look (a wet floor, a parquet)
- `with_iridescence`: soap bubbles, petrol, beetles: the reflection changes color with the angle; thickness in nanometres (default 400) sets the colors, ior default 1.33; turns PBR on
- `with_anisotropy`: brushed metal, hair, satin: amount -1..1, rotation in radians; turns PBR on
- `with_height_map`: relief without more triangles (parallax): a grey image, white = high, depth in repeats of the texture (default 0.05)
- `with_detail`: fine color and relief for close-ups, repeated `tiling` times (default 8)
- `with_render_layers`: which lights, cameras and decals the object belongs to
- `with_offset`: shifts the texture by parts of a repeat: scrolling water, conveyor belts
- `with_frame`: one frame of a sprite sheet of columns x rows, counted from 0 along the rows from the top left
- `with_billboard`: turns the object to the camera: "full" (default) from every side, "upright" around the vertical axis only
- `with_outline`: a line around the object: width in pixels of a 1080 pixels high screen (default 3, at most 32); through = seen behind walls
- `with_wind`: bends with `graphics.wind`: 0 stands still, 1 is a plant (needs a mesh with its foot at y = 0)
- `with_clearcoat`: clear lacquer over the surface (car paint, varnish): amount 0..1, roughness of the coat (default 0.05); turns PBR on
- `with_sheen`: soft glow of fabric at grazing angles (velvet, cotton, felt), tinted by the color: amount 0..1, roughness (default 0.5); turns PBR on
- `with_sheen_color`: independent fabric tint at full strength; roughness defaults to 0 as in glTF, turns PBR on
- `with_sheen_maps`: optional sRGB tint and linear alpha roughness maps; nil clears a slot
- `with_transmission`: glass / water / ice: amount 0..1 of the opaque scene shows through, bent by ior (default 1.5, water 1.33), tinted by thickness metres of the volume; tint is the color kept after 5 cm. Draws transparent and PBR.
- `with_subsurface`: light that scatters inside skin, wax, marble or a back-lit leaf: amount 0..1, the color it glows with, and the mean free path in metres (default 0.1); turns PBR on
- `with_subsurface_thickness`: how much material the light crosses on its way out, in metres (default 0.05): a leaf is thin, a candle a few centimetres

### `Shader` (class)

```luau
shader.name: string
shader.kind: "surface" | "post" | "compute"
shader.params: { string }
shader.vertex: boolean
shader.texture1: (Texture | string)?
shader.texture2: (Texture | string)?
shader.buffer1: GpuBuffer?
shader.buffer2: GpuBuffer?
shader.buffer3: GpuBuffer?
shader.buffer4: GpuBuffer?
shader.output: Texture?
shader.[string]: any
shader:set(values: { [string]: any })
shader:run(x: number, y: number?, z: number?)
```

- `vertex`: false = ignore the shader's `fn vertex` (engine vertex stage, plain depth: early depth testing stays on)
- `buffer1`: arrays of vec4<f32> in WGSL: a compute shader reads and writes all four, a surface or post shader reads the first two
- `output`: what a compute shader writes with textureStore(output, ...); made with Texture.compute
- `[string]`: `shader.<param>` reads / writes a field of `struct Params` in the WGSL code (any name).
- `run`: compute shaders: calls `compute` for x * y * z ids before the next picture, with the fields as they are now

### `GpuBuffer` (class)

Numbers on the GPU, four in every element.

```luau
gpuBuffer.count: number
gpuBuffer:write(values: { number } | buffer, first: number?)
gpuBuffer:read(first: number?, count: number?) -> GpuRead
gpuBuffer:free() -> boolean
```

- `count`: elements; 0 once it is freed
- `write`: a flat list of numbers (4 per element) or a buffer of f32, from element `first` on (counted from 1)
- `read`: asks for elements; they arrive some frames later

### `GpuRead` (class)

```luau
gpuRead.ready: boolean
gpuRead.data: buffer?
```

- `data`: f32 numbers, 16 bytes per element; nil until it is ready

### `Font` (class)

```luau
```

### `LightRef` (class)

```luau
lightRef.type: "point" | "spot" | "rect"
lightRef.color: Color
lightRef.intensity: number
lightRef.range: number
lightRef.shadows: boolean
lightRef.layers: number
lightRef.cookie: Texture?
lightRef.profile: Texture?
lightRef.baked: boolean
lightRef.angle: number?
lightRef.softness: number?
lightRef.width: number?
lightRef.height: number?
```

- `type`: Point, spot or rectangle (Luau: `light.type`, `"point"` / `"spot"` / `"rect"`).
- `color`: Light color.
- `intensity`: Brightness multiplier (0 = off). Must be 0 or more. At least 0.
- `range`: Distance in meters where the light has faded out completely. Must be 0.01 m or more. At least 0.01 m.
- `shadows`: Casts shadows (see `RenderSettings::light_shadows`).
- `layers`: Render layers the light works on, one bit each: it lights, and takes shadows from, only objects that share a layer with it (`Material::layers`).
- `cookie`: Picture the light is multiplied by, like a slide in a projector: stretched over the cone of a spot light, wrapped around a point light (longitude / latitude), shown on the face of a rectangle light.
- `profile`: Measured distribution of a real lamp, loaded from an `.ies` file: how bright the light is in each direction.
- `baked`: The light of this lamp on what stands still comes from `graphics.lightmap`, shadows included: many such lamps cost little. Things that move are still lit live.
- `angle`: Full cone angle of a spot light in degrees, 1 to 179 (new spot lights: 45). Used by "spot". Reads `nil` on a point light.
- `softness`: 0..1 = blurry edge. Range 0 to 1. Used by "spot". Reads `nil` on a point light.
- `width`: Side along the object's X in meters. Range 0.01 to 1000 m. Used by "rect". Reads `nil` on a point light.
- `height`: Side along the object's Y in meters. Range 0.01 to 1000 m. Used by "rect". Reads `nil` on a point light.

### `ColorLike` (type)

```luau
type ColorLike = string | number | Color | vector | { number }
```

"red", "#ff8800", "#f80", "#rrggbbaa", 0xff8800, Color.rgb(...), vec3(r, g, b) or {r, g, b}

### `BlendMode` (type)

```luau
type BlendMode = "auto" | "opaque" | "alpha" | "additive"
```

### `MeshOptions` (type)

```luau
type MeshOptions = { tile: number?, cell: number? }
```

- `tile`: `number?`
- `cell`: `number?`

### `LightOptions` (type)

```luau
type LightOptions = { type: ("point" | "spot" | "rect")?, color: ColorLike?, intensity: number?, range: number?, shadows: boolean?, layers: number?, cookie: Texture?, profile: Texture?, baked: boolean?, angle: number?, softness: number?, width: number?, height: number?, }
```

- `type`: `("point" | "spot" | "rect")?` - Point, spot or rectangle (Luau: `light.type`, `"point"` / `"spot"` / `"rect"`). Default "point".
- `color`: `ColorLike?` - Light color. Default rgba(1, 1, 1, 1).
- `intensity`: `number?` - Brightness multiplier (0 = off). Must be 0 or more. At least 0. Default 1.
- `range`: `number?` - Distance in meters where the light has faded out completely. Must be 0.01 m or more. At least 0.01 m. Defaults to 10 m for point lights and 15 m for spot lights.
- `shadows`: `boolean?` - Casts shadows (see `RenderSettings::light_shadows`). Default false.
- `layers`: `number?` - Render layers the light works on, one bit each: it lights, and takes shadows from, only objects that share a layer with it (`Material::layers`). Default 1048575.
- `cookie`: `Texture?` - Picture the light is multiplied by, like a slide in a projector: stretched over the cone of a spot light, wrapped around a point light (longitude / latitude), shown on the face of a rectangle light.
- `profile`: `Texture?` - Measured distribution of a real lamp, loaded from an `.ies` file: how bright the light is in each direction.
- `baked`: `boolean?` - The light of this lamp on what stands still comes from `graphics.lightmap`, shadows included: many such lamps cost little. Things that move are still lit live. Default false.
- `angle`: `number?` - Full cone angle of a spot light in degrees, 1 to 179 (new spot lights: 45). Used by "spot".
- `softness`: `number?` - 0..1 = blurry edge. Range 0 to 1. Default 0.3. Used by "spot".
- `width`: `number?` - Side along the object's X in meters. Range 0.01 to 1000 m. Default 1. Used by "rect".
- `height`: `number?` - Side along the object's Y in meters. Range 0.01 to 1000 m. Default 1. Used by "rect".

### `LightSpec` (type)

```luau
type LightSpec = { type: ("point" | "spot" | "rect")?, color: ColorLike?, intensity: number?, range: number?, shadows: boolean?, layers: number?, cookie: Texture?, profile: Texture?, baked: boolean?, angle: number?, softness: number?, width: number?, height: number?, position: vector?, rotation: vector?, parent: Object?, name: string?, }
```

- `type`: `("point" | "spot" | "rect")?` - Point, spot or rectangle (Luau: `light.type`, `"point"` / `"spot"` / `"rect"`). Default "point".
- `color`: `ColorLike?` - Light color. Default rgba(1, 1, 1, 1).
- `intensity`: `number?` - Brightness multiplier (0 = off). Must be 0 or more. At least 0. Default 1.
- `range`: `number?` - Distance in meters where the light has faded out completely. Must be 0.01 m or more. At least 0.01 m. Defaults to 10 m for point lights and 15 m for spot lights.
- `shadows`: `boolean?` - Casts shadows (see `RenderSettings::light_shadows`). Default false.
- `layers`: `number?` - Render layers the light works on, one bit each: it lights, and takes shadows from, only objects that share a layer with it (`Material::layers`). Default 1048575.
- `cookie`: `Texture?` - Picture the light is multiplied by, like a slide in a projector: stretched over the cone of a spot light, wrapped around a point light (longitude / latitude), shown on the face of a rectangle light.
- `profile`: `Texture?` - Measured distribution of a real lamp, loaded from an `.ies` file: how bright the light is in each direction.
- `baked`: `boolean?` - The light of this lamp on what stands still comes from `graphics.lightmap`, shadows included: many such lamps cost little. Things that move are still lit live. Default false.
- `angle`: `number?` - Full cone angle of a spot light in degrees, 1 to 179 (new spot lights: 45). Used by "spot".
- `softness`: `number?` - 0..1 = blurry edge. Range 0 to 1. Default 0.3. Used by "spot".
- `width`: `number?` - Side along the object's X in meters. Range 0.01 to 1000 m. Default 1. Used by "rect".
- `height`: `number?` - Side along the object's Y in meters. Range 0.01 to 1000 m. Default 1. Used by "rect".
- `position`: `vector?` - Position of the light object.
- `rotation`: `vector?` - Rotation of the light object (spot lights shine along -Z).
- `parent`: `Object?` - Parent object.
- `name`: `string?` - Name of the light object.


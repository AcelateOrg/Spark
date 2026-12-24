# Hair and fur

> Strands that grow on a mesh or come from a file: simulated guides, wind, curls, fur, colors and highlights.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Hair and fur

`hair.grow` covers a mesh with strands. A few of them, the guides, are simulated; the graphics card places all the others
between them. `hair.fur` is the same for a short coat that only bends.

```luau
local head = spawn(Mesh.sphere(0.12), "#c99a7a", { position = vec3(0, 1.6, 0) })
local mane = hair.grow(head, {
    count = 40000, guides = 200, length = 0.45,
    density_map = "scalp.png",       -- white where hair grows
    curl = 0.01, curl_turns = 5, clump = 0.5,
    color = "#2b1a10", tip_color = "#6b4326",
})
graphics.wind = vec3(1, 0, 0)
mane.color = "#8a1f14"               -- dyed at once

local cat = spawn("models/cat.glb")
hair.fur(cat:find("Body"), { density = 400000, length = 0.02, direction = vec3(0, -0.3, -1), lay = 0.7 })
```

- Strands grow evenly over the mesh: `count` in all, or `density` per square metre. The pictures `density_map`, `length_map`,
  `direction_map` and `color_map` lie on it by its texture coordinates. `direction` combs in the space of the object and
  `lay` says how flat. `clump`, `curl`, `noise` and `length_variation` give it form. The same `seed` grows the same hair.
- Hair made in a 3D editor comes in as lines: `curves = "models/hair.glb"` reads every line of a glTF file as a strand, in the
  space of the object. A `.blend` file gives its hair curves and hair particles (Blender has to be installed, as for any
  `.blend`). `count = 0` draws those strands, a larger number grows more between them. `hair.strands(obj, list)` takes the
  points from a script.
- The hair follows the bones of a skinned mesh. Put it on the part that carries the skin (`hero:find("Head")`), not on the empty
  object above it. It keeps out of the body by capsules fitted to the bones, or to the mesh when it has none; `collide =
  false` ends that. `colliders = { object, { center = p, radius = r } }` adds spheres, at most 24 shapes in all. Strands do
  not push each other.
- `stiffness` is how well a strand keeps its form, `damping` the share of speed lost per second. `wind` multiplies
  `graphics.wind`. `mane:reset()` puts it in order after a cut; a teleported character takes its hair along.
- Light: `specular` and `roughness` shape the highlight, `shift` moves it along the strand, `scatter` is the light that comes
  through, `self_shadow` darkens the inside. Hair takes and throws the shadows of the sun and of lamps. The strands are
  thinner than a pixel, so turn on `graphics.taa = true`; without it they are drawn with a pattern that shimmers more.
- From `lod_distance` on there are fewer and wider strands, and none beyond `distance`. Hair out of sight costs no drawing.
- A scene file writes `[node.hair]` with the same keys, and the editor has it under "Hair and fur". `hair.of(obj)` returns the
  handle. Points from `hair.strands` and `colliders` are not saved.
- It is a picture: it runs once per drawn frame and moves nothing else. The mirror images of reflection probes do not
  show it.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `hair` (table)

Hair and fur: strands that grow on a mesh, swing, and catch the light.

```luau
hair.grow(obj: Object, spec: HairSpec?) -> Hair
hair.fur(obj: Object, spec: HairSpec?) -> Hair
hair.strands(obj: Object, strands: { { vector } }, spec: HairSpec?) -> Hair
hair.of(obj: Object) -> Hair
```

- `grow`: Grows hair on `obj` (one coat per object; a second call replaces it) and returns its handle.
- `fur`: The same with the defaults of a short dense coat that is not simulated strand by strand.
- `strands`: Hair of your own: every strand is a list of points from its root to its tip, in the space of the object. With `count` more strands grow between them. Only for scripts; a scene does not keep the points.
- `of`: The handle of the hair an object has already. Errors if it has none.

### `Hair` (class)

Hair of an object, returned by the `hair` table. Every key of `HairSpec` but `colliders` can be read and written: the look
and the way it moves change at once, the ones that shape the strands grow them anew.

```luau
hair.count: number
hair.density: number
hair.guides: number
hair.segments: number
hair.length: number
hair.length_variation: number
hair.direction: vector
hair.lay: number
hair.curl: number
hair.curl_turns: number
hair.clump: number
hair.noise: number
hair.seed: number
hair.curves: string
hair.density_map: string
hair.length_map: string
hair.direction_map: string
hair.color_map: string
hair.width: number
hair.tip_width: number
hair.color: Color
hair.tip_color: Color
hair.color_variation: number
hair.specular: number
hair.roughness: number
hair.shift: number
hair.scatter: number
hair.scatter_color: Color
hair.self_shadow: number
hair.cast_shadow: boolean
hair.stiffness: number
hair.damping: number
hair.gravity_scale: number
hair.wind: number
hair.collide: boolean
hair.thickness: number
hair.lod_distance: number
hair.distance: number
hair.read strands: number
hair.read points: { vector }
hair:collide_with(colliders: { Object | { center: vector, radius: number } })
hair:reset()
hair:remove() -> boolean
```

- `read strands`: Strands there are now. 0 before the first frame.
- `read points`: Points of the simulated strands in the world, strand after strand, each from root to tip. A copy; empty for fur.
- `collide_with`: Replaces the `colliders`.
- `reset`: Puts the strands back into the form they were grown in.
- `remove`: Takes the hair off. False if there was none any more.

### `HairSpec` (type)

```luau
type HairSpec = { count: number?, density: number?, guides: number?, segments: number?, length: number?, length_variation: number?, direction: vector?, lay: number?, curl: number?, curl_turns: number?, clump: number?, noise: number?, seed: number?, curves: string?, density_map: string?, length_map: string?, direction_map: string?, color_map: string?, width: number?, tip_width: number?, color: ColorLike?, tip_color: ColorLike?, color_variation: number?, specular: number?, roughness: number?, shift: number?, scatter: number?, scatter_color: ColorLike?, self_shadow: number?, cast_shadow: boolean?, stiffness: number?, damping: number?, gravity_scale: number?, wind: number?, collide: boolean?, thickness: number?, lod_distance: number?, distance: number?, colliders: { Object | { center: vector, radius: number } }?, }
```

What `hair.grow`, `hair.fur` and `hair.strands` take, and the keys of a `[node.hair]` table. Unknown keys are errors.

- `count`: `number?` - Strands drawn near the camera. With curves from a file, 0 draws exactly those. Default 20000; 60000 for fur.
- `density`: `number?` - Strands per square metre of the mesh; 0 uses `count`. Default 0.
- `guides`: `number?` - Strands that are simulated; the others follow them. 0 is fur: short hairs that only bend. Default 160; 0 for fur.
- `segments`: `number?` - Straight pieces a strand is made of. Default 16; 4 for fur.
- `length`: `number?` - Length of the longest strands. Default 0.3; 0.03 for fur.
- `length_variation`: `number?` - How much shorter some strands are: 0 all equal, 1 down to nothing. Default 0.25; 0.4 for fur.
- `direction`: `vector?` - The way the strands are combed, in the space of the object. Default vec3(0, -1, 0).
- `lay`: `number?` - How far they lie along that way: 0 stands straight up, 1 lies flat on the skin. Default 0; 0.5 for fur.
- `curl`: `number?` - Radius of the curls; 0 is straight hair. Default 0.
- `curl_turns`: `number?` - Turns of a curl along the whole strand. Default 4.
- `clump`: `number?` - How much strands gather into locks towards their tips. Default 0.3; 0.35 for fur.
- `noise`: `number?` - How unruly every strand is. Default 0.15; 0.3 for fur.
- `seed`: `number?` - Another number, another arrangement. Default 1.
- `curves`: `string?` - Model whose lines are the strands (`hair.glb`, `hair.blend`); empty grows them by the settings above.
- `density_map`: `string?` - Picture over the mesh that says where hair grows: white is everywhere, black is nowhere.
- `length_map`: `string?` - Picture that scales the length: white is the full one.
- `direction_map`: `string?` - Picture of the way the strands are combed: red and green along U and V, grey is no way at all.
- `color_map`: `string?` - Picture that colors the strands from the skin below them.
- `width`: `number?` - Width of a strand at its root. Default 0.0004; 0.0008 for fur.
- `tip_width`: `number?` - Width of the tip as a share of it. Default 0.25; 0.1 for fur.
- `color`: `ColorLike?` - Color at the root. Default Color.rgb(0.18, 0.11, 0.07).
- `tip_color`: `ColorLike?` - Color at the tip. Default Color.rgb(0.36, 0.23, 0.14).
- `color_variation`: `number?` - How much the strands differ in brightness. Default 0.2.
- `specular`: `number?` - Strength of the white highlight. Default 1.
- `roughness`: `number?` - How wide the highlights are: 0.1 is wet, 0.6 is dull. Default 0.3; 0.45 for fur.
- `shift`: `number?` - How far the highlights move along the strand, in degrees. Default -3.
- `scatter`: `number?` - Light that goes through the strands and around in them. Default 1.
- `scatter_color`: `ColorLike?` - Color of that light. Default "white".
- `self_shadow`: `number?` - How dark the hair gets inside from its own shadow. Default 1.
- `cast_shadow`: `boolean?` - Throws a shadow on everything else. Default true.
- `stiffness`: `number?` - How well a strand keeps its form: 0 is wet silk, 1 is wire. Default 0.25; 0.6 for fur.
- `damping`: `number?` - Share of the speed lost in a second. Default 0.9.
- `gravity_scale`: `number?` - Weight of the strands; 0 floats. Default 1.
- `wind`: `number?` - How much of the wind of the scene they feel. Default 1.
- `collide`: `boolean?` - Keep the strands out of the body they grow on. Default true.
- `thickness`: `number?` - Distance they keep from it. Default 0.004.
- `lod_distance`: `number?` - Distance from the camera where the strands start to get fewer and wider. Default 4.
- `distance`: `number?`
- `colliders`: `{ Object | { center: vector, radius: number } }?` - Distance where they are gone. Default 60. What the strands keep out of besides their own body: objects (their radius comes from their mesh) or `{ center = vector, radius = number }`. Only for scripts; a scene does not keep it.


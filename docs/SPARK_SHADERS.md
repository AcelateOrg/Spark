# Spark Engine - shaders

Out of the box you get one plain lit shader (sun + ambient + up to 256 point / spot lights (8 of them can cast shadows) + fog) and a set of built-in
post effects that are off by default (`graphics.bloom`, `graphics.tonemap`, ... - see SPARK_API.md). Everything else -
toon, PS1, pixel art, VHS, outlines, CRT - is a small WGSL file in your game.

You write **only your function**. The engine adds uniforms, bindings, entry points and helpers before compiling
(the full prelude is in `crates/spark-core/src/shaders/`). Two kinds:

| kind | you write | used by |
|---|---|---|
| surface | `fn fragment(f: Fragment) -> vec4<f32>` and/or `fn vertex(v: VertexInput) -> Fragment` | `graphics.shader`, `mat:with_shader(s)`, `obj.shader` |
| post | `fn post(p: PostInput) -> vec4<f32>` | `graphics.post = { s1, s2, ... }` |

A file containing `fn post(` is a post shader, anything else is a surface shader. Missing `vertex` / `fragment`
fall back to `default_vertex` / `default_fragment`.

## Params

Declare `struct Params { ... }` (f32, i32, u32, vec2/3/4<f32>; up to 256 bytes) and read `params.x` in WGSL.
From Luau every field is a property of the Shader. It starts at 0, or at what a comment behind the field says:

```wgsl
struct Params {
    strength: f32,       // = 0.5
    tint: vec4<f32>,     // = 1, 0.5, 0.2, 1
}
```
```lua
local s = Shader.load("shaders/tint.wgsl")
s.strength = 0.5
s.tint = "#ff8040"          -- colors are converted to linear
s:set({ strength = 1, tint = Color.rgb(1, 0, 0) })
s.texture1 = "noise.png"    -- optional extra textures: texture1, texture2
```

Params are shared by everything that uses the shader. Per-object values go through `material.data`
(`mat:with_data(a, b, c, d)`, `obj.data = {...}`) -> `object.data` in WGSL.

## Hot reload and errors

`Shader.load` files reload when saved. A compile error keeps the last working version and shows the error with the
line of **your** file on screen; fixing the file clears it. `Shader.new(code)` raises a normal Luau error.
Headless runs (`--headless --screenshot`) are the fastest way to check a shader.

## Available in every shader

```wgsl
frame.view_proj, frame.view, frame.proj, frame.inv_view_proj   // mat4x4<f32>
frame.camera_pos.xyz
frame.camera        // near, far, vertical fov (radians), aspect
frame.screen        // scene width, scene height, output width, output height (pixels)
frame.time          // seconds, dt, real seconds (ignores time.scale), frame number
frame.sun_dir.xyz, frame.sun_color.rgb, frame.ambient.rgb   // linear
frame.fog_color.rgb, frame.fog                              // fog: near, far, enabled
lights[i], frame.light_count.x                             // x = used entries (the storage buffer holds 256); Light { position(xyz, w=range), color(rgb, w=1 spot), direction(xyz, w=cos outer), params(x=cos inner, y=shadow cube + 1, 0 = none) }
frame.shadow_view_proj, frame.shadow                        // sun shadow map: world -> shadow clip; enabled, 1/size, normal offset, distance
frame.shadow_cascades[i], frame.shadow_splits, frame.shadow_offsets, frame.shadow_count.x   // cascades of it (use sun_shadow())
frame.light_shadow_view_proj[cube * 6 + face], frame.light_shadow  // light shadow cubes (faces +X -X +Y -Y +Z -Z); enabled, 1/size
frame.prev_view_proj                                        // view_proj of the previous frame (motion vectors, reprojection)
frame.sky_top.rgb, frame.sky_bottom.rgb, frame.sky          // sky gradient (linear); enabled, cubemap blend, lighting, cubemap mips
params                                                      // your struct Params
texture1, texture2, linear_sampler, nearest_sampler
linear_to_srgb(rgb), srgb_to_linear(rgb)
```

All colors are linear; the engine converts to the screen at the end. The scene and intermediate post images are
16-bit float where the GPU supports it, so `input_color` can return values above 1 (bright lights); they are clipped
when written to the screen unless a tonemapper runs.

## Surface shaders

```wgsl
struct VertexInput {           // locations 0..4
    position: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    tangent: vec4<f32>,
    color: vec4<f32>,          // linear RGBA (glTF COLOR_0; white if absent)
}
struct Fragment {
    clip: vec4<f32>,       // @builtin(position)
    world_pos: vec3<f32>,
    normal: vec3<f32>,     // world space, not normalized
    uv: vec2<f32>,         // already multiplied by material tiling
    custom: vec4<f32>,     // free: pass anything from vertex to fragment
    spark_instance: u32,   // engine-managed (instanced drawing): leave it alone
    tangent: vec4<f32>,
    vertex_color: vec4<f32>, // engine-managed: interpolated VertexInput.color
    uv2: vec2<f32>,        // engine-managed: second UV set of the mesh, tiled like uv (= uv if the mesh has none)
}
object.model, object.normal_matrix, object.color (linear), object.data, object.info (tiling x, tiling y, unlit 0/1, pbr 0/1)
object.pbr (metallic, roughness, has normal map 0/1, flags 1 = orm | 2 = emissive | 4 = BC5 normal | 8 = independent sheen), object.emissive (linear rgb, a = alpha cutoff)
object.coat (clear coat amount, clear coat roughness, sheen amount, sheen roughness)
object.subsurface (amount 0/1, mean free path, thickness, sheen blue), object.subsurface_tint (linear rgb of the scattered light)
// Independent sheen RGB in linear space: vec3<f32>(object.glass.w, object.glass_tint.w, object.subsurface.w).
// Custom shaders keep texture1 and texture2; only the built-in shader uses those slots for sheen maps.
base_texture, base_sampler                 // material texture (white if none), sampled with graphics.filter
normal_texture                             // material normal map (flat if none), sampled with base_sampler; linear data
orm_texture                                // occlusion, roughness, metallic (white if none); linear data
emissive_texture                           // material emissive map (white if none)
// `object` is the object being drawn. Objects with the same mesh / material state are drawn in one
// instanced draw call; that is invisible to shaders (always use `default_vertex` or start from
// `var f: Fragment;` / `var f = default_vertex(v);` and return `f`, the engine fills spark_instance).
// Shadow maps use the plain mesh silhouette: no vertex displacement or texture/vertex alpha cutouts.
// Materials with blend = "alpha" / "additive" are blended (return the alpha you want) and drawn after
// opaque objects, back to front; they do not write depth and do not cast shadows.

default_vertex(v) -> Fragment
surface_color(uv) -> vec4<f32>             // object.color * base texture (without vertex color)
lighting(world_pos, normal) -> vec3<f32>   // ambient + sun (with shadows) + lights (with theirs)
surface_normal(world_pos, normal, uv) -> vec3<f32>  // normal with the material normal map applied (normalized)
spark_map_uv(f, map) -> vec2<f32>          // where an imported material reads a map: SPARK_MAP_NORMAL, SPARK_MAP_METALLIC_ROUGHNESS,
                                           // SPARK_MAP_OCCLUSION or SPARK_MAP_EMISSIVE; f.uv unless the model says otherwise
pbr_lighting(world_pos, normal, base_rgb, metallic, roughness) -> vec3<f32>  // PBR version of base * lighting()
sun_shadow(world_pos, normal) -> f32       // 1 = lit, 0 = in the sun's shadow (PCF); 1 when shadows are off
cloud_shadow(world_pos) -> f32             // how much sun `graphics.clouds` let through; sun_shadow already has it
light_shadow(i, world_pos, normal) -> f32  // the same for lights[i]; 1 when that light has no shadow cube
apply_fog(rgb, world_pos) -> vec3<f32>
sky_color(dir, blur) -> vec3<f32>          // sky in a world direction (blur 0 = sharp .. 1 = blurriest mip); black without a sky
ambient_light(normal) -> vec3<f32>         // indirect light: the sky with sky lighting on, else frame.ambient
ambient_reflection(dir, roughness) -> vec3<f32>  // environment reflection along `dir` (PBR specular ambient)
default_fragment(f) -> vec4<f32>
shade_surface(f, s) -> vec4<f32>           // all the light of the built-in shader on a surface of your own, with fog
struct SparkSurface { color: vec4<f32>, normal: vec3<f32>, metallic: f32, roughness: f32, occlusion: f32, emissive: vec3<f32> }
```

`shade_surface` is the short way to a material that looks like the built-in ones and only computes its colors itself:

```wgsl
fn fragment(f: Fragment) -> vec4<f32> {
    var s: SparkSurface;
    s.color = vec4<f32>(mix(vec3<f32>(0.1, 0.3, 0.05), vec3<f32>(1.0), smoothstep(0.6, 0.8, f.normal.y)), 1.0);   // snow on top
    s.normal = normalize(f.normal);
    s.roughness = 0.8;
    s.occlusion = 1.0;
    return shade_surface(f, s);
}
```

Toon:

```wgsl
struct Params { bands: f32 }

fn fragment(f: Fragment) -> vec4<f32> {
    let base = surface_color(f.uv) * f.vertex_color; // default_fragment already applies vertex color
    let light = lighting(f.world_pos, f.normal);
    let l = max(max(light.r, light.g), light.b);
    let stepped = ceil(l * max(params.bands, 1.0)) / max(params.bands, 1.0);
    return vec4<f32>(apply_fog(base.rgb * light / max(l, 0.001) * stepped, f.world_pos), base.a);
}
```

PS1 vertex snapping (wobble):

```wgsl
struct Params { grid: f32 }   // e.g. 160

fn vertex(v: VertexInput) -> Fragment {
    var f = default_vertex(v);
    let g = vec2<f32>(params.grid * frame.camera.w, params.grid);
    f.clip = vec4<f32>(floor(f.clip.xy / f.clip.w * g) / g * f.clip.w, f.clip.zw);
    return f;
}
```

A shader with `fn vertex` writes a corrected depth per pixel (so a poster does not flicker through its snapped wall),
which disables early depth testing: every covered pixel runs the full fragment shader, even hidden ones. To make the
effect an option, keep one file and switch it at runtime: `s.vertex = false` uses the engine's vertex stage and plain
depth (the `fn vertex` stays in the file, unused).

## Material graphs

A surface shader can be put together from nodes and wires instead of code: a file `*.graph.toml`. The editor opens it as a
graph with a preview (New, Material graph); it is also short enough to write by hand. The engine turns it into WGSL when it
loads it, so everything else is the same: `Shader.load("shaders/lava.graph.toml")`, params, hot reload, `spark check`.

```toml
[params.hot]               # lava.hot = Color.rgb(...) in a script
value = [6.0, 1.6, 0.2]    # 1 to 4 numbers; colors are linear
color = true               # the editor shows it as a color

[[nodes]]
id = "cells"
kind = "cells"
scale = 8                  # an input without a wire holds a value

[[nodes]]
id = "crack"
kind = "smoothstep"
from = 0.18
to = 0.02
x = "cells.border"         # a wire from the output "border" of the node "cells"

[[nodes]]
id = "hot"
kind = "param"
param = "hot"

[[nodes]]
id = "glow"
kind = "multiply"
a = "hot.value"
b = "crack.value"

[[nodes]]
id = "surface"             # what goes in here is drawn
kind = "surface"
color = [0.05, 0.04, 0.04]
emissive = "glow.value"
```

Numbers, vectors and colors fit into each other: one number fills all places, a longer vector is cut. Inputs of `math` nodes
take what comes in. `offset` of the surface moves the vertices, in meters in the world; shadows keep the shape of the mesh.
`unlit = true` leaves out the light. A `code` node is an expression, or lines with `return`, over `a`, `b`, `c` and `d`;
`width` says how many numbers it gives. `at = [x, y]` is where the editor draws the node, without it the editor arranges them.

| kind | takes | gives | |
|---|---|---|---|
| **output** | | | |
| `surface` | `color`, `metallic`, `roughness`, `emissive`, `opacity`, `occlusion`, `normal`, `offset`, `unlit` |  | What is drawn: everything ends here |
| **input** | | | |
| `uv` |  | `uv`, `uv2` | Where on the texture this point is |
| `position` |  | `world`, `local`, `object` | The point in the world, from the middle of the object, or that middle |
| `normal` |  | `normal` | Where the surface faces |
| `view` |  | `direction`, `distance`, `screen` | Direction and distance to the camera, and the place on the screen |
| `time` | `speed` | `time`, `wave` | Seconds since the start, or a wave from 0 to 1 |
| `vertex_color` |  | `color`, `alpha` | The color painted on the mesh |
| `material` |  | `color`, `alpha`, `data` | Color and data of the material that wears the shader |
| `param` | `param` | `value` | A value the game changes |
| `number` | `value` | `value` | One number |
| `vector` | `value` | `value` | Three numbers |
| `color` | `value` | `value` | One color |
| **texture** | | | |
| `texture` | `uv`, `map` | `color`, `alpha`, `r`, `g`, `b` | Reads a texture of the material |
| `triplanar` | `position`, `scale`, `sharpness`, `map` | `color`, `alpha` | Projects a texture from three sides: no texture coordinates needed |
| `normal_map` | `uv`, `strength` | `normal` | Bumps from the normal map of the material |
| `bump` | `height`, `strength` | `normal` | Bumps from any value: high is bright |
| **coordinates** | | | |
| `tiling` | `uv`, `tile`, `offset` | `uv` | Repeats and moves coordinates |
| `scroll` | `uv`, `speed` | `uv` | Moves coordinates with time |
| `rotate` | `uv`, `center`, `angle` | `uv` | Turns coordinates around a point, in degrees |
| `polar` | `uv`, `center` | `angle`, `radius` | Angle and distance from a point |
| **pattern** | | | |
| `noise` | `uv`, `scale` | `value` | Smooth random spots |
| `clouds` | `uv`, `scale`, `octaves`, `roughness` | `value` | Noise of several sizes in one |
| `cells` | `uv`, `scale`, `jitter` | `distance`, `border`, `random` | Cells around random points: scales, cracks, stones |
| `checker` | `uv`, `scale` | `value` | A chessboard |
| `bricks` | `uv`, `tile`, `gap`, `shift` | `value`, `random` | Rows of bricks with gaps |
| **light** | | | |
| `fresnel` | `normal`, `power` | `value` | Bright where the surface turns away from the camera |
| `lighting` | `normal` | `light` | The light that falls on the point |
| `sun` |  | `direction`, `color` | Direction to the sun and its color |
| **color** | | | |
| `gradient` | `t`, `low`, `middle`, `high`, `position` | `color` | Turns a value into one of three colors and what is between them |
| `adjust` | `color`, `hue`, `saturation`, `brightness`, `contrast` | `color` | Hue in degrees, saturation, brightness and contrast |
| `gray` | `color` | `value` | How bright a color is |
| **math** | | | |
| `add` | `a`, `b` | `value` | a + b |
| `subtract` | `a`, `b` | `value` | a - b |
| `multiply` | `a`, `b` | `value` | a * b |
| `divide` | `a`, `b` | `value` | a / b |
| `power` | `a`, `b` | `value` | a to the power of b |
| `min` | `a`, `b` | `value` | The smaller of two |
| `max` | `a`, `b` | `value` | The larger of two |
| `modulo` | `a`, `b` | `value` | What is left of a after dividing by b |
| `step` | `edge`, `x` | `value` | 0 below the edge, 1 above |
| `smoothstep` | `from`, `to`, `x` | `value` | From 0 to 1 between two values |
| `mix` | `a`, `b`, `t` | `value` | From a to b by t |
| `clamp` | `x`, `low`, `high` | `value` | Keeps a value between two others |
| `remap` | `x`, `low`, `high`, `to_low`, `to_high` | `value` | Moves a value from one range into another |
| `abs` | `x` | `value` | Without the minus |
| `floor` | `x` | `value` | The whole number below |
| `ceil` | `x` | `value` | The whole number above |
| `fract` | `x` | `value` | What is after the point |
| `sqrt` | `x` | `value` | Square root |
| `sin` | `x` | `value` | A wave from -1 to 1 |
| `cos` | `x` | `value` | A wave from -1 to 1 |
| `invert` | `x` | `value` | 1 - x |
| **vector** | | | |
| `split` | `vector` | `x`, `y`, `z`, `w` | A vector as single numbers |
| `combine` | `x`, `y`, `z`, `w` | `xyz`, `xy`, `xyzw` | A vector out of numbers |
| `dot` | `a`, `b` | `value` | 1 for the same direction, 0 for a right angle |
| `cross` | `a`, `b` | `value` | The direction at right angles to both |
| `normalize` | `vector` | `value` | The same direction with length 1 |
| `length` | `vector` | `value` | How long a vector is |
| `distance` | `a`, `b` | `value` | Between two points |
| `reflect` | `direction`, `normal` | `value` | A direction bounced off the surface |
| **code** | | | |
| `code` | `a`, `b`, `c`, `d`, `code`, `width` | `value` | WGSL of your own with the inputs a, b, c and d |

## Post shaders

Run full-screen, one after another; each pass reads the previous image. Enabled built-in effects run first.

```wgsl
struct PostInput { position: vec4<f32>, uv: vec2<f32> }   // uv 0..1, top-left = (0, 0)
input_color(uv) -> vec4<f32>   // previous image (3D scene + scene-layer 2D + earlier passes), sampled with graphics.upscale
input_size(), output_size()    // pixels
headroom() -> f32              // how many times brighter than white the screen can be: 1 without graphics.hdr
scene_depth(uv) -> f32         // raw depth 0..1 (1 = sky)
linear_depth(uv) -> f32        // meters from the camera
```

The UI layer (`draw.*` with layer "ui") is drawn after all passes, so effects never touch menus/HUD.
`{ shader = s, size = "scene" }` runs a pass at the internal resolution (`graphics.height`) - pixel-exact dither,
cheap blur; the default `"screen"` runs at window resolution (scanlines, CRT masks).

Grayscale:

```wgsl
struct Params { amount: f32 }

fn post(p: PostInput) -> vec4<f32> {
    let c = input_color(p.uv);
    let g = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return vec4<f32>(mix(c.rgb, vec3<f32>(g), params.amount), 1.0);
}
```

From the workspace exported with `python tools/release.py --export-workspace ../spark-qa`,
run `spark tests/fixtures/games/graphics/playground`. Press **2** for toon shading and depth
outlines, **3** for a 180p scene with ordered dithering, or **1** to compare with the original.
The three WGSL files are in `tests/fixtures/games/graphics/playground/shaders/`.

## Compute shaders

A file with `@compute @workgroup_size(...) fn compute(...)` draws nothing: it changes `GpuBuffer`s or writes a texture.
It is plain WGSL with these names ready: `params`, `texture1`, `texture2`, `linear_sampler`, `nearest_sampler`,
`buffer1` to `buffer4` (`array<vec4<f32>>`, read and write), `output` (`rgba16float`, write only) and
`run` (`size: vec4<u32>`, `time`, `delta`, `frame`). The functions of "Available in every shader" are not there.
`shader:run(x, y, z)` starts it before the next picture. Surface and post shaders read `buffer1` and `buffer2`.
The guide has an example ("Compute shaders").

## Rust

```rust
let s = world.assets.add_shader("gray", GRAY_WGSL)?;          // or world.assets.load_shader("shaders/gray.wgsl")?
world.assets.shader_mut(s).unwrap().set_param("amount", &[0.8])?;
world.render.height = Some(240);
world.render.post = vec![PostPass { shader: s, size: PassSize::Screen }];
world.render.postfx.bloom = Some(spark_core::render::Bloom { strength: 0.6, ..Default::default() });   // built-in effects
world.render.postfx.tonemap = spark_core::render::Tonemap::Aces;
let mat = Material::color(Color::RED).with_shader(Some(toon)).with_data([1.0, 0.0, 0.0, 0.0]);
```

# Render settings, post effects and shaders

> Shadows, SSAO, bloom, tone mapping, post effects and custom WGSL shaders.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Render settings and shaders

Plain lit rendering by default; post effects (below) are off and the rest is your own WGSL. Full shader reference:
[SPARK_SHADERS.md](../SPARK_SHADERS.md).

```lua
graphics.height = 240                -- render the 3D scene 240 px tall (width keeps the aspect), nil = native
graphics.upscale = "nearest"         -- how the small image is stretched to the window: "linear" (default) | "nearest" | "fsr"
graphics.filter = "nearest"          -- texture sampling: "linear" (default) | "nearest"

local toon = Shader.load("shaders/toon.wgsl")    -- surface shader: has `fn fragment(...)` and/or `fn vertex(...)`
toon.bands = 4                                   -- fields of `struct Params` in the shader
graphics.shader = toon                             -- every material without its own shader
spawn(Mesh.cube(), Material.color("red"):with_shader(toon):with_data(1, 0, 0, 0))

local lava = Shader.load("shaders/lava.graph.toml") -- a material graph: nodes and wires instead of code
local vhs = Shader.load("shaders/vhs.wgsl")      -- post shader: has `fn post(p: PostInput) -> vec4<f32>`
vhs:set({ grain = 0.4, tint = "#ffd0a0" })
graphics.post = { vhs }                            -- chain of full-screen passes, in order
```

- `graphics.height` (nil or pixels), `graphics.scale` (0.05..2, multiplies the internal resolution), `graphics.upscale`, `graphics.filter`
- `graphics.upscale = "fsr"` stretches a smaller image (`graphics.scale` below 1) along its edges and sharpens it: AMD FSR 1.
  It needs one frame only, so it leaves no trails, but it invents no detail either: thin things still shimmer. With
  `graphics.taa` on prefer `graphics.render_scale`. It works in the finished picture: turn `graphics.tonemap` on.
- `graphics.sharpness` (0..1, default 0.5): how much `"fsr"` and `graphics.render_scale` sharpen. 0 turns it off.
- `graphics.texture_budget` (megabytes, default 1024): video memory for textures. What does not fit is kept at a lower
  resolution, far textures first; details arrive as the camera comes closer. 0 uploads everything in full. Only video memory
  is saved: the images themselves stay in main memory.
- `graphics.render_scale` (0.5..1, default 1): temporal upscaling. With `graphics.taa` on, the 3D scene renders at this
  fraction of the window and TAA puts the full image together from the samples of many frames, then sharpens it. Textures
  are read as sharp as at full size. 0.67 renders about 45% of the pixels and is hard to tell from native; 0.5 renders a
  quarter of them: a still picture keeps its detail, a moving one is softer. It is the same knob as `graphics.scale` in
  that range; below 0.5 (`graphics.scale` pixel-art path) TAA does not run the reconstruction. It is the engine's own code
  and works on any card: the closed libraries of the card makers (DLSS, XeSS) are not part of Spark. The reconstruction is
  not free: measured at 1280x720 (GTX 1660 SUPER) a shading-bound frame costs 3.62 ms of GPU time at 1.0 and 2.25 ms at
  0.67, while a scene where the post chain dominates pays about 0.2 ms more than native.
- `graphics.msaa` = 1 / 2 / 4 (default) / 8 or true/false - anti-aliasing of the 3D scene (falls back to what the GPU supports)
- `graphics.meshlet_lod = true` (default false): on GPUs with indirect culling, the color pass can mix detail
  levels within one draw. Terrain uses 8×8-cell tiles with stitched edges. Outside the browser, run
  `spark import . --lod` to bake whole-mesh levels for static glTF/GLB models. For levels of at least 256
  triangles, Spark can then prepare smaller patches in the background. The GPU culls individual patches and
  chooses detail by projected error. Both versions use the same boundary vertices. The first interactive
  frames keep the ordinary mesh while it loads; a screenshot can wait for preparation.
  Single, opaque draws with the default shader qualify. Instanced batches, deformed meshes, translucent or
  masked surfaces, partial terrain grids, probe captures, shadows and unsupported devices keep the ordinary
  path. The output index stream is capped at 32 MiB and the source index table at 16 MiB; excess draws fall back.
  In `spark bench --json`, see `meshlet_lod.imports` for active imported draws and `preparing` for those still
  waiting. Compare stationary frames: `gpu_coarse` is part of `gpu_visible`; both and `gpu_triangles` are
  asynchronous and can lag the CPU reference by a frame. Fewer triangles need not mean a faster frame.
- Virtual geometry draws meshes of millions of triangles, thousands of times: a mesh is cut into clusters of at most 128
  triangles in many levels of detail, and the GPU picks a level for every part of every copy by its size on the screen.
  The number of triangles follows the pixels, not the scene, and there are no visible steps or cracks between levels.
  Get it for a model with `spark import . --virtual` or `virtual = true` in `spark.import.toml`, and for a mesh made in
  code with `mesh:virtualize()`; nothing else in the scene changes:

  ```lua
  local rock = Mesh.custom(vertices, triangles)     -- say, half a million triangles
  local job = rock:virtualize()                     -- a Loading; the mesh changes over when it is ready
  for i = 1, 5000 do
      spawn { mesh = rock, position = vec3(i % 70 * 4, 0, i // 70 * 4) }
  end
  ```

  - `graphics.virtual_error` (default 1) is how many pixels a surface may be off. 2 or 3 is hard to see in motion and
    saves many triangles. `graphics.virtual_geometry = false` draws the coarse stand-ins instead, `mesh.virtual_geometry`
    does it for one mesh.
  - `graphics.virtual_memory` (default 512 MB) is for the clusters on the GPU. They come in pages of about 128 KB, the most
    needed first; imported models read them from the import cache or the pack. The coarsest level is always there, so a
    scene that needs more than the budget is drawn coarser, never with holes.
  - Built-in materials, custom shaders, normal maps, `alpha_cutoff`, all shadows, outlines, TAA, split screen and moving
    or scaled objects work as with any mesh, and traced shadows, reflections and light fall on every detail. The coarse
    stand-in is used for physics shapes, ray casts, blended materials, baked light, reflection probes, skinned and cloth
    meshes, and on devices that cannot do it (GPUs with fewer than ten storage buffers per shader stage).
    `virtualize({ fallback = n })` sets its triangles (default 32768). Traced rays (`graphics.rt_*`) hit a version of their own,
    as fine as the nearest copy needs and at most 600,000 triangles; until it is read they hit the stand-in.
    The browser draws the clusters of imported models too, but cannot build any: `mesh:virtualize()` is ready at once there
    and the mesh stays as it is.
  - `graphics.debug_view = "clusters"` or `"cluster_levels"` shows the choice, `graphics.virtual_stats` and the debug
    overlay count it, `spark bench --json` has it under `virtual_geometry`.
  - It pays off for dense meshes. Below 1024 triangles `virtualize` refuses, and a scene of simple meshes is faster without.
- `graphics.shadows` (default true), `graphics.shadow_distance` (meters around the camera, default 40),
  `graphics.shadow_size` (shadow map pixels, default 2048), `graphics.shadow_cascades` (1..4 maps that share the distance, near
  ones sharper; default 1, use 3 or 4 with a distance of 100 m and more) - sun shadows; `obj.cast_shadow = false` per object
- `graphics.light_shadows` (0..256, default 32: how many `shadows = true` lights get a shadow map, the nearest first; 0 = off),
  `graphics.light_shadow_size` (pixels per cube face, 64..2048, default 512), `graphics.light_shadow_updates` (how many cubes of
  lights that did not move are re-drawn per frame, round robin; 0 = all, default). A new or moved light is always re-drawn
  at once; with a small number, objects moving through a still light's shadow lag by a few frames.
  `graphics.light_shadow_soft` (default true): 12 filtered taps on a rotated disk per shadowed light; false = 4 (cheaper, slightly harder edges)
- `graphics.volumetric_light` (0..16, default 0 = off): sun light the fog scatters towards the camera, dark inside the
  sun's shadows, so light shafts appear between trees and through windows. Needs `fog(...)` and sun shadows; 0.3 is a light
  haze, 1 strong god rays. Shafts only appear where geometry shadows the sun inside the fog (columns, trees, windows);
  an open scene gets an even glow, and above about 0.5 it washes out. Turn on `graphics.taa` to smooth the march.
  The 64 nearest point and spot lights also scatter in the fog, against both geometry and the sky. Each lights
  only the part of the view ray inside its range. A lamp with an assigned shadow cube casts shadows in the fog;
  other lamps still scatter light but cannot darken the air behind an obstacle.
- `graphics.ssr` (0..1, default 0 = off): screen-space reflections on glossy surfaces (roughness below 0.4). Reflects what was
  on screen the previous frame and falls back to the sky where the ray leaves the screen. `graphics.ssr_distance` (meters,
  default 30) is how far a ray marches. Pair with `graphics.taa` to smooth the march.
- `graphics.ssgi` (0..1, default 0 = off): screen-space global illumination. A few bounce rays per pixel find nearby
  surfaces in the previous frame and their light replaces that share of the sky's diffuse light: a red wall tints the
  floor next to it, creases the sky cannot reach get darker. `graphics.ssgi_distance` (meters, default 3) is how far a
  bounce ray looks. Gathered at half resolution and blurred along depth edges, one frame behind the image (like
  `graphics.ssr`). Only what is on screen bounces; pair it with `graphics.taa` for a steady image.
- Ray tracing: `graphics.ray_tracing` (read-only) tells whether the graphics card and its driver offer ray queries (NVIDIA RTX,
  AMD RX 6000, Intel Arc and newer, through Vulkan; on DirectX 12 also `dxcompiler.dll` has to be found; not in the browser).
  The settings below may be set anywhere: a device without ray queries ignores them with one line in the log and
  keeps `ssr`, `ssgi`, `ssao` and the shadow maps, so set those too as the fallback.
  - `graphics.rt_reflections` (0..1, default 0 = off): reflections of the scene itself, also of what is behind the camera or
    off screen, blurred by roughness (up to 0.75). What a ray hits is lit by the sun, the lamps and the sky with its color,
    texture, emissive and metallic-roughness maps. Where it hits nothing the reflection probes and the sky are seen, as without rays.
  - `graphics.rt_shadows` (default false): shadows of the sun (needs `graphics.shadows`) and of the 7 nearest lamps with
    `shadows = true`, sharp at the contact and soft far from it. `graphics.rt_sun_size` (degrees, 0..45, default 1; the real
    sun is 0.5) and `graphics.rt_light_size` (meters, 0..5, default 0.05) are the sizes of the lights; a `rect` light
    has its own. More lamps, lamps limited to some render layers and what is farther than `rt_distance` keep their shadow maps.
  - `graphics.rt_ao` (0..1, default 0 = off) and `graphics.rt_ao_distance` (meters, default 1.5): creases and contacts get
    darker. `graphics.rt_gi` (0..1, default 0 = off): light that bounced once off the scene, so a red wall tints the
    floor and a room without windows is dark. Both share their rays and stand in for `ssao`, `ssgi` and `gi_probes`; with probes on, rays read them
    for the further bounces. Baked surfaces keep their lightmap.
  - `graphics.rt_distance` (meters around the camera, default 100) is how far rays find anything.
    `graphics.rt_half_resolution` (default true) shoots one ray for four pixels; false is sharper and about four times the work.
  - The result is averaged over up to 48 pictures: a cut or a fast change starts grainy. Pair it with `graphics.taa`.
    `spark screenshot` draws until the average has settled.
  - Cost: `SPARK_PASS_TIMINGS=1 spark report <game> --json` lists the `ray_*` passes. Smoothing alone was measured on a GTX 1660 SUPER in
    1920x1080 at half resolution: 0.2 ms, plus 1.1 for reflections, 1.3 for `rt_gi` or `rt_ao`, 0.8 for shadows (1.7 with more
    than 3 lamps); about four times that at full resolution. The rays themselves depend on the card and the scene.
  - Rays see solid objects at the level of detail the camera would, copies of instance sets, skinned models in their
    current pose, and cutouts through their texture. They do not see transparent objects, crowds (`skin`) and what
    a shader or the wind does to vertices or colors. Crowds still cast their shadow-map shadows. Terrain has the average color of its layers.
    Hair and fur are seen as ribbons, fewer and wider than the strands on the screen: up to 240,000 triangles for a coat, 480,000
    brought up to date per frame.
  - Limits: 32,768 objects and copies (the nearest), 768 MB of vertices and indices, 512 different textures (more are seen as plain colors),
    64 lamps lighting what a ray hits. New meshes are taken in at 1.5 million triangles per frame, moving skinned models at 300,000:
    past that, the ones that waited longest come first and the others keep their pose for some frames.
  - Mirrors (`mat:with_mirror()`), other cameras, reflection probes, see-through surfaces and fog are drawn without rays.
- `graphics.gi_probes` (`nil` / `false` = off, `true` = defaults, or a table): diffuse irradiance probes, the bounce light
  of the whole scene rather than only the screen. The engine voxelizes nearby opaque geometry and traces up to 64 probes
  per frame. Once the grid reflects the current scene and sunlight, tracing and uploads stop until something changes.
  PBR surfaces sample the result: a red wall keeps tinting the floor after the camera turns away from it. The
  table: `min` / `max` (volume corners in meters), `spacing` (meters between probes, 0.25..16, default 2), `strength`
  (0..1, how much of the bounce is added to the sky's indirect light, default 1) and `auto` (default false: use
  `min` / `max`; true ignores them and follows the camera in steps of `spacing`). The automatic grid spans up to
  32 m, with at most 32 probes per axis. When it moves, overlapping probes retain their values while the newly
  exposed region fills in first. A value outside those ranges is an error, as is a `min` that is not below
  `max` on every axis. Each probe also stores
  the mean distance its rays travelled, so a surface behind a thin wall is weighted down instead of lit through it.
- `graphics.gi_volumes` is an array of up to four local GI boxes. Each needs fixed `min` and `max` corners;
  `spacing` and `strength` use the same defaults and ranges as `gi_probes`. No `auto`. A nonempty array overrides
  the single grid without changing it. Assign `nil` or `{}` to restore it. Read back a copy; assign the whole list
  to edit it. A bad box or an over-budget list leaves the old layout intact.
  The boxes share 32,768 probes and a round-robin budget of 64 updates per frame. Count
  `floor((max - min) / spacing) + 1` per axis (at most 32), multiply the three counts for each box, then sum.
  Outside all boxes the diffuse probe contribution is zero. In overlaps, samples nearer the interior of a box
  carry more weight; coincident boxes do not double the light. Geometry changes wake only the boxes whose
  padded voxel bounds they touch. These are live probes, not a saved lightmap.
  In the offline check kit’s `tests/fixtures/games/graphics/gi-probes`, press **M** for two separate rooms and **P** to see only the gathered
  light: red and green with a dark strip between them. Press **C** for probe coverage, which shows
  the uncovered strip in red, or **M** again to return to the single grid.
- `graphics.gi_bake` (game-relative `.sparkgi` path or `nil`) supplies **initial** lighting for fixed grids.
  Set your boxes and `graphics.gi_bake = "assets/rooms.sparkgi"` in `start()`, then run
  `spark bake-gi . --out assets/rooms.sparkgi`. This validates the game and traces every probe on the CPU,
  without a graphics adapter. A missing file leaves the property `nil`, so a new game can be baked before
  it has any cache. To bake a level that is not ready at startup, add `--frames N` (fixed 60 Hz, seed 0).
  For each admitted box the engine checks the positions of its probes, local opaque bounds and materials,
  and the sun. Matching boxes light up at once; a stale or absent box uses normal live updates. Loading
  this cache does not freeze lighting: moving an emitter or changing sunlight still triggers live updates.
  Camera-following grids are not baked. An invalid version, checksum, record or unsafe path is an error,
  not a silently accepted cache. Remove damaged caches before regenerating them. Assign a new path or
  reload the game to read a changed file. This is a bounded warm start, not background disk streaming.
  `graphics.debug_view = "probes"` shows the gathered bounce. Works with `graphics.ssgi`, which adds screen-space detail
  on top.
- `graphics.lightmap` (game-relative `.sparklight` path or `nil`) is light worked out ahead of time by tracing rays, for
  everything that stands still. It holds what costs too much live: light bounced several times between walls, the glow of
  emissive materials, lamps with soft edges, and how much of the sky each place sees.
  Write `graphics.lightmap = "assets/level.sparklight"` in `start()`, then run
  `spark bake-light . --out assets/level.sparklight` and again after changing the level. It needs no GPU.
  `--texels 5` (texels per metre of surface), `--rays 256` (rays per texel, less grain) and `--bounces 4` set the
  quality; `--frames N` first runs the game for N frames, for a level that is built after `start()`.
  - **What gets it:** visible opaque objects without a moving body, cloth, soft body, vehicle or animator, with all
    their `lod` meshes. Tag an object `moving` if a script moves it: it is then left out and throws no baked shadow.
    Terrain, water, instanced copies, glass and unlit materials keep their ordinary light; terrain still throws light back.
  - **Nothing goes stale loudly:** a surface is found by its triangles and its place in the world. An object that has
    moved, or was added after the bake, has ordinary live light until the next bake.
  - **What stays live:** the sun with its shadows, and the color of the sky. Only the light that *bounces* off things
    the sun shines on is baked, for the sun of the baked scene; bake one file per time of day if it matters.
  - **Lamps:** all lamps give baked bounces. A lamp with `baked = true` puts its direct light and shadows into the file
    too, so surfaces skip it while drawing; things that move are still lit by it, but throw no shadow from it onto baked
    surfaces, and there are no highlights from it there. Leave `baked` off for lamps that flicker or switch.
  - Baked surfaces use this instead of `graphics.gi_probes` and `graphics.ssgi`; moving things keep those.
- `graphics.gi_stream` loads fixed rooms in the background on desktop. For example, with two boxes in
  `graphics.gi_volumes`, run `spark bake-gi . --room 1 --out assets/hall.sparkgi` and
  `spark bake-gi . --room 2 --out assets/study.sparkgi`. In `start()` set
  `graphics.gi_stream = { "assets/hall.sparkgi", "assets/study.sparkgi" }`. Room numbers start at 1 in the
  authored list, even for a muted box. A single fixed `gi_probes` grid is room 1. Existing multi-room v1
  caches also work: specify their path in each applicable slot. Slots with the same path share
  one background read and validation while the list is active. Each room still checks its own
  scene key, so a stale room does not invalidate its neighbours. Reassigning the list discards
  the shared snapshot, including any read error. A configured slot takes precedence over
  `gi_bake`; other slots keep their usual behaviour. Use `nil` or `{}` to clear the list.
  Up to four paths are accepted. Invalid names and holes raise an error without changing the old list.
  The setter never opens a file. One reader per renderer checks the file and unpacks matching probes
  while the regular live budget continues. Nearer rooms are requested first by distance to their
  boxes, breaking ties in list order. Camera cuts reprioritize work without evicting valid residents.
  Each simulation frame allows two request attempts and applies up to 4,096 decoded cells across all
  rooms, even with multiple views. A validated room stops tracing while its slices land; other rooms
  still share the normal live budget. Replacing a room uploads only changed atlas pages;
  rooms that keep their offsets and samples need no repack. Disabled or automatic grids do not
  request data. Removing a box, replacing its grid or changing its local scene or sunlight
  prevents obsolete data from landing.
  Changing a room does not continuously reread its file. After a bake or a failed read, reassign the
  list (even the same paths) to retry.
- `graphics.gi_stream_status` is a read-only snapshot in the same order, or `nil` if streaming is off.
  `idle` means no active fixed grid has been rendered for that slot; `queued` waits for a request
  budget or queue space, `loading` awaits or applies a result, and `ready` means the entire room is in use. `missing`, `invalid`
  (unreadable or damaged), `stale` (scene mismatch or later edit) and `unavailable` (no worker)
  use live lighting. Reads return copies. Do not drive gameplay from these labels: file timing is
  asynchronous and GPU-free commands such as `spark check` do not start a renderer.
- `graphics.contact_shadows` (0..1, default 0 = off): adds detail where shadow maps miss small objects.
  PBR surfaces trace the sun and up to two local lights per pixel. Diffuse surfaces trace up to two local lights. 1 is a full
  shadow where the ray hits, 0.5 a half-dark one. Most visible with a long `shadow_distance` or small objects; where the
  shadow map is already sharp it adds little. Traced on screen through the previous frame's depth;
  `graphics.contact_shadow_length` (meters, default 0.4) is how far a ray looks; raise it for objects larger than that.
- `graphics.fog_falloff` (default 0) and `graphics.fog_height` (meters, default 0): height fog. Above `fog_height` the
  `fog(...)` thins out by this much per meter (0.1 leaves a third 10 m up), integrated along the view ray: valleys stay
  misty while hilltops and the sky over them stay clear. Volumetric light follows the fog it is in.
- `graphics.hdr` (`nil` = off): `true` sends highlights brighter than white to a monitor whose HDR mode is on: the sun, fire,
  sparks. Menus, 2D and middle tones look as before. `{ white = 200, peak = 1000 }` sets the brightness of white and of the
  brightest point in nits; without them Spark uses what the system says. `screen.headroom` is how many times brighter
  than white the picture can be: 1 means there is no HDR right now, so an options menu can gray out its switch. Works
  with every `graphics.tonemap`; screenshots and recordings stay ordinary pictures. Own post effects that cut at 1 should
  cut at `headroom()`. Set the environment variable `SPARK_FORCE_HDR` to run this path without an HDR monitor.
- `graphics.clouds` (`nil` = off): clouds with volume. `true`, or a table: `coverage` 0..1, `density`, `bottom` and `top`
  (meters), `scale`, `detail`, `wind` (m/s), `distance`, `shadows`, `brightness`, `steps`. The scene sun and the sky light
  them, they throw shadows on the ground and into volumetric light, and a camera can fly through them and above them.
  Weather is a script: `local c = graphics.clouds; c.coverage += dt * 0.01; graphics.clouds = c`. At 1920x1080 they cost
  about 2.5 ms on a GTX 1660 SUPER; `graphics.quality` changes the number of steps. Mirrors and extra cameras see them;
  reflection probes, the sky light and orthographic cameras do not. `sky { clouds = 0.5 }` is the cheap painted kind.
- `graphics.transparent_layers` (0..16, default 0 = off): see-through surfaces in the right order for every pixel. Without
  it whole objects are sorted by distance, which cannot order glass that crosses glass, a bottle inside a bottle, smoke
  around a window or the far side of the same mesh. The number is how many surfaces cover a pixel on average, and so
  how much memory they get (16 bytes each: 4 layers at 1920x1080 take 135 MB); 4 suits most scenes. What does not fit is
  blended the usual way. Glass with `transmission` still shows only the solid scene behind it.
- `graphics.mirrors` (0..4, default 2) and `graphics.mirror_resolution` (0.1..1, default 0.5): how many flat mirrors
  (`mat:with_mirror()`) are drawn per frame and how large their picture is compared to the 3D image. Every mirror draws
  the scene again, with its shadows. Mirrors that lie in one plane share a picture, the largest on the screen come
  first, and the rest reflect probes and the sky. Every camera has its own, up to this many; an extra camera with
  `mirrors = false` has none. In a shader of your own
  `mirror_color(world_pos, normal, roughness)` returns the picture (rgb) and how much of it there is (a).
- `graphics.debug_view` (default `"off"`): the default surface shader shows one input of the lighting instead of the lit
  image, to find why a surface looks wrong: `"albedo"` (color x texture), `"normals"` (world normal after the normal map,
  as color), `"roughness"`, `"metallic"` (gray, after the ORM map), `"lighting"` (all light on a white material: shadows,
  lights, sky), `"reflections"` (where SSR hits), `"probes"` (the diffuse light the irradiance probes gathered) or
  `"light_complexity"` (local light overlap). Built-in post effects and dithering are off: roughness 0.2 reads 51/255
  on an opaque surface. Custom shaders can change these lighting views. The two geometry views below instead use
  their own fragment shaders and bypass custom post passes. Both keep the current vertex deformation and LOD.
  To inspect a game without editing it, use `spark screenshot . --debug-view light_complexity --out lights.png`.
  - `"probe_coverage"`: effective diffuse GI weight, including visibility, box blending and strength.
    Red means no contribution (outside, disabled, not yet gathered or occluded); green means full
    coverage. A black surface in `"probes"` can still be green here if the probes found no light.
    Example: `spark screenshot . --debug-view probe_coverage --out coverage.png`.
  - `"wireframe"`: cyan triangle edges on black, including hidden edges and the diagonals inside a quad.
    This is an X-ray view of mesh topology, not a silhouette. It does not need a polygon-line GPU feature.
    Example: `spark screenshot . --debug-view wireframe --out edges.png`.
  - `"clusters"`: every cluster of virtual geometry in a color of its own; `"cluster_levels"`: red is full detail, then
    yellow, green and blue for coarser levels. Other meshes are gray.
  - `"overdraw"`: mesh coverage before depth rejection, including opaque surfaces behind other objects.
    Each surviving fragment contributes the same amount, even on blended objects. Normal material back-face
    culling and alpha cutoffs apply; custom fragment discards do not. Black means no mesh. Linear red, green
    and blue saturate at 4, 16 and 64 layers respectively, so orange turns yellow and then white as overlap
    grows. This shows potential overdraw, not measured GPU time. The sky is excluded and 2D layers still draw
    over both geometry views. Example: `spark screenshot . --debug-view overdraw --out layers.png`.
  - `graphics.debug_view = "light_complexity"` counts point and spot lights reaching each surface pixel after the
    renderer's light and cluster limits. **Black** = 0, **blue** = 1, **cyan** = 2–3, **green** = 4–7, **yellow** = 8–15,
    **red** = 16 or more. Check yellow and red areas for overlapping lights whose range or cone you could narrow.
  - A light must emit color and the point must be inside its range and, for a spot, inside its outer cone. The map
    ignores the sun, ambient light, surface orientation, materials and shadow visibility. It measures overlap,
    not brightness or GPU time. The view adds no shadow samples, but the renderer still prepares normal shadow maps.
- `graphics.lut` = `"look.cube"`, an image strip or `{ texture = ..., strength = 0.7 }`: color grading by a table made in a
  photo or video editor. `graphics.lens_flare` = true or a table: ghosts and a halo around bright lights
- `graphics.dynamic_resolution = { fps = 60, min = 0.6, max = 1 }`: lowers the size of the 3D image while the GPU is too slow
  for that frame rate and raises it again after
- `post_zones.add({ position = ..., size = ..., blend = 2, vignette = {...}, lut = "cave.cube" })`: effects of a place. The
  effects named there fade in as the camera comes closer than `blend` meters and replace those of `graphics` inside
- `fog_zones.add({ position = ..., size = ..., shape = "sphere", color = ..., density = 0.4 })`: a cloud of fog of its own
- `graphics.scene_width`, `graphics.scene_height` -> current size of the 3D image in pixels (read-only)
- `graphics.shader` = surface Shader or nil (default lit shader)
- `graphics.post` = Shader, list of Shaders / `{ shader = s, size = "screen" | "scene" }`, or nil. `size = "scene"` runs the pass at
  the internal resolution (cheap, pixel-exact retro effects), `"screen"` (default) at window resolution. Reading
  `graphics.post` gives the same form back (a scene-size pass as a table), so `graphics.post = graphics.post` keeps it.
- `Shader.load(path)` -> Shader (path relative to the game folder; hot-reloads on save, compile errors shown on screen),
  `Shader.new(code, name?)` -> Shader from a string. Compile errors are Luau errors with the WGSL line.
- A file `*.graph.toml` is a surface shader made of nodes and wires. The editor opens it as a graph (Create, New material graph);
  the format and all nodes are in [SPARK_SHADERS.md](../SPARK_SHADERS.md#material-graphs)
- `#include "common.wgsl"` on a line of its own takes another file into a shader: beside the shader first, then from the game folder.
  Each file is taken once; saving it reloads every shader that uses it
- `shader.<param>` read/write: number / bool (f32, i32, u32), vector (vec2 / vec3), vector / Color / `{x, y, z, w}` (vec4).
  A field starts at 0, or at the value in a comment behind it: `speed: f32, // = 0.5`.
  Colors are converted to linear. `shader:set({ a = 1, b = vec3(...) })` sets many. Unknown names error with the list of params.
- `shader.texture1`, `shader.texture2` = Texture / image path / nil (bound as `texture1` / `texture2` in WGSL)
- `shader.name`, `shader.kind` (`"surface"` | `"post"`), `shader.params` -> list of param names
- `shader.vertex` (bool, default true): use the shader's own `fn vertex`. A custom vertex stage makes the engine write a
  corrected depth per pixel (snapped / wobbling geometry keeps its true order), which turns off early depth testing for
  everything drawn with it; `false` = the engine's vertex stage and plain depth (faster, e.g. a "PS1 wobble" option)
- Per material / object: `mat:with_shader(s)`, `mat:with_data(a, b, c, d)`; `obj.shader`, `obj.data` (read/write);
  spawn props `shader = s`, `data = {a, b, c, d}`. Reading `obj.data` returns a copy with named fields `.x .y .z .w`, not
  an array. To edit it, use `local d = obj.data; d.x = 1; obj.data = d`. In WGSL these values are `object.data` (e.g. a hit flash).

### Compute shaders

A shader with `@compute` and `fn compute` draws nothing. It works through a large number of things at once on the graphics
card: a flock, grass that bends, a heat map, a picture. It keeps its state in `GpuBuffer`s (arrays of `vec4<f32>`) or
writes a texture.

```wgsl
struct Params { pull: f32 }

@compute @workgroup_size(64)
fn compute(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= run.size.x) { return; }      // groups are whole: the last one may reach past the end
    var bird = buffer1[id.x];                // xyz = place, w = phase
    bird.y += sin(run.time + bird.w) * params.pull * run.delta;
    buffer1[id.x] = bird;
}
```

```lua
local birds = GpuBuffer.new(20000)
local move = Shader.load("shaders/birds.wgsl")
move.buffer1, move.pull = birds, 2
local look = Shader.load("shaders/bird_look.wgsl") -- a surface shader: `buffer1[...]` in its fn vertex
look.buffer1 = birds

function update(dt)
    move:run(birds.count) -- ids 0 .. count-1; run(width, height) for a picture
end
```

- A compute shader sees `params`, `texture1`, `texture2` (use `textureSampleLevel` or `textureLoad`), `buffer1` to
  `buffer4`, `output` and `run` (`size`, `time`, `delta`, `frame`). A surface or post shader reads `buffer1` and `buffer2`.
- `shader.output = Texture.compute(512, 512)` is written with `textureStore(output, id.xy, color)` and used like any other
  texture. One run cannot read and write the same texture: keep two and swap them.
- Runs, writes and reads happen in the order the script asks for them, before the next picture is drawn; every run keeps
  the parameters it was given. `buffer:write(numbers, first)` puts values in.
- `local answer = buffer:read(1, 10)` brings numbers back some frames later: wait for `answer.ready`, then
  `buffer.readf32(answer.data, 0)`. Do not decide anything in a network game with it: every graphics card rounds a little
  differently, and a server has none. Without a graphics card (`spark check`, `spark test`, `spark serve`) nothing runs
  and an answer never comes.

### Built-in post effects

Each effect is `nil` / `false` (off, default), `true` (default settings) or a table: missing keys keep their defaults,
unknown keys and wrong types are errors. Reading an effect gives its current settings table (or `nil`).
They run before your `graphics.post` passes, in this fixed order:
TAA -> SSAO -> motion blur -> depth of field -> bloom -> auto exposure -> color grading -> tonemap -> FXAA -> chromatic aberration -> film grain -> vignette.

```lua
graphics.tonemap = "aces"                          -- "off" (default) | "aces" | "reinhard" | "hejl"
graphics.bloom = { strength = 0.6 }                -- glow around bright pixels
graphics.auto_exposure = true                      -- eye adaptation, defaults
graphics.render_scale = 0.67                       -- temporal upscale with graphics.taa = true
graphics.vignette = true                           -- defaults
graphics.color_grading = { saturation = 1.2, gain = vec3(1, 0.95, 0.9) }
graphics.fxaa = true
graphics.bloom = nil                               -- off again
```

| effect | settings (defaults) |
|---|---|
| `tonemap` | `"off"` / `"aces"` / `"reinhard"` / `"hejl"` - maps bright (HDR) colors into the screen range |
| `bloom` | `threshold` 0.8 (brightness where glow starts), `knee` 0.2, `strength` 0.4, `radius` 8 (pixels) |
| `auto_exposure` | `min_ev` -4 / `max_ev` 4 (stops the meter may reach), `speed_up` 2 / `speed_down` 0.5 (EV per second when the frame gets brighter / darker), `compensation` 0 (stops added to the metered exposure); off by default, one frame of lag (a still settles it before saving, see `spark screenshot`) |
| `ssao` | `radius` 0.5 (meters), `samples` 16 (1-64), `strength` 1, `bias` 0.05 (meters) |
| `motion_blur` | `strength` 1 (fraction of the frame the shutter is open), `samples` 8 (1-32); camera motion only |
| `dof` | `focus` 10 (meters), `aperture` 2, `focal_range` 3 (meters in focus around `focus`), `samples` 16 |
| `color_grading` | `exposure` 1, `contrast` 1, `saturation` 1, `temperature` 0 (-1 warm .. 1 cool), `tint` 0 (-1 green .. 1 magenta), `lift` vec3(0) / `gamma` vec3(1) / `gain` vec3(1) (per channel, vec3 or `{r, g, b}`) |
| `taa` | `true` / `false` - temporal antialiasing tracks the camera, moving opaque objects and skinned or CPU-deformed meshes. Newly uncovered pixels reject stale history. Transparent layers have no independent motion vectors. Works with or without `msaa` |
| `fxaa` | `true` / `false` - smooths edges MSAA misses (shader / alpha edges) |
| `dither` | `true` (default) / `false` - one 8-bit step of noise on the final image so gradients do not band; turn off for exact pixel-art colours |
| `chromatic_aberration` | `amount` 2 (pixels at the screen edge), `radial` true (false = horizontal split) |
| `film_grain` | `strength` 0.05, `size` 2 (pixels) |
| `vignette` | `strength` 0.5, `inner` 0.3, `outer` 0.85 (0 = center, 1 = screen edge), `color` black |

The 3D scene is rendered in HDR (16-bit float) where the GPU supports it, so lights brighter than 1 survive until
`tonemap` / `bloom`. With `tonemap = "off"` such values are clipped, as before.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `graphics` (table)

```luau
graphics.height: number?
graphics.scale: number
graphics.render_scale: number
graphics.upscale: "linear" | "nearest" | "fsr"
graphics.sharpness: number
graphics.filter: "linear" | "nearest"
graphics.msaa: number
graphics.meshlet_lod: boolean
graphics.virtual_geometry: boolean
graphics.virtual_error: number
graphics.virtual_memory: number
graphics.virtual_stats: VirtualStats
graphics.shadows: boolean
graphics.shadow_distance: number
graphics.shadow_size: number
graphics.shadow_cascades: number
graphics.light_shadows: number
graphics.light_shadow_size: number
graphics.light_shadow_updates: number
graphics.light_shadow_soft: boolean
graphics.volumetric_light: number
graphics.ssr: number
graphics.ssr_distance: number
graphics.ssgi: number
graphics.ssgi_distance: number
graphics.ray_tracing: boolean
graphics.rt_reflections: number
graphics.rt_shadows: boolean
graphics.rt_ao: number
graphics.rt_ao_distance: number
graphics.rt_gi: number
graphics.rt_distance: number
graphics.rt_sun_size: number
graphics.rt_light_size: number
graphics.rt_half_resolution: boolean
graphics.gi_probes: GiProbesSettings?
graphics.hdr: HdrSettings?
graphics.clouds: CloudsSettings?
graphics.gi_volumes: { GiVolumeSettings }?
graphics.gi_bake: string?
graphics.lightmap: string?
graphics.gi_stream: { string }?
graphics.gi_stream_status: { string }?
graphics.contact_shadows: number
graphics.contact_shadow_length: number
graphics.fog_falloff: number
graphics.fog_height: number
graphics.wind: vector
graphics.lod_fade: number
graphics.quality: "low" | "medium" | "high" | "ultra"
graphics.texture_budget: number
graphics.animation_lod: boolean
graphics.transparent_layers: number
graphics.mirrors: number
graphics.mirror_resolution: number
graphics.debug_view: string
graphics.scene_width: number
graphics.scene_height: number
graphics.shader: Shader?
graphics.post: any
graphics.tonemap: "off" | "aces" | "reinhard" | "hejl"
graphics.fxaa: boolean
graphics.dither: boolean
graphics.taa: boolean
graphics.bloom: BloomSettings?
graphics.auto_exposure: AutoExposureSettings?
graphics.ssao: SsaoSettings?
graphics.motion_blur: MotionBlurSettings?
graphics.dof: DofSettings?
graphics.color_grading: ColorGradingSettings?
graphics.chromatic_aberration: ChromaticAberrationSettings?
graphics.film_grain: FilmGrainSettings?
graphics.vignette: VignetteSettings?
graphics.lut: LutSettings?
graphics.lens_flare: LensFlareSettings?
graphics.dynamic_resolution: DynamicResolutionSettings?
```

- `render_scale`: temporal upscale ratio 0.5..1: TAA reconstructs a smaller 3D image at window resolution (same knob as scale)
- `upscale`: how a smaller 3D image is stretched to the window ("fsr" = along its edges, then sharpened)
- `sharpness`: of upscale = "fsr" and render_scale, 0..1 (0.5)
- `meshlet_lod`: GPU culling and mixed detail within terrain and static glTF meshes (default false; falls back to whole meshes).
- `virtual_geometry`: draw meshes that have clusters as virtual geometry (default true; false = their coarse stand-ins)
- `virtual_error`: pixels a simplified surface may be off (default 1; larger = fewer triangles)
- `virtual_memory`: megabytes of the GPU for clusters (default 512); what does not fit is drawn coarser
- `virtual_stats`: read-only counters of the last frame
- `volumetric_light`: Fog scattering (0 = off, 0.3 light haze, 1 strong shafts; use fog() and graphics.taa). Sun shafts need sun shadows. Point and spot lights cast shadows in fog when allocated a shadow cube.
- `ssr`: screen-space reflections on glossy surfaces (0 = off, 1 = full); reflects last frame's screen, the sky elsewhere
- `ssr_distance`: how far (meters) a reflection ray marches (default 30)
- `ssgi`: screen-space global illumination: light bouncing off nearby on-screen surfaces (0 = off, 1 = full)
- `ssgi_distance`: how far (meters) a bounce ray looks for a surface (default 3)
- `ray_tracing`: read-only: whether this device can trace rays. Where it cannot, the rt_* settings do nothing and ssr, ssgi, ssao and the shadow maps stay in force
- `rt_reflections`: ray traced reflections of the scene, off screen too (0 = off, 1 = full); instead of ssr
- `rt_shadows`: ray traced shadows of the sun and of the 7 nearest lamps with shadows, softer the farther the caster (default false)
- `rt_ao`: ray traced ambient occlusion (0 = off, 1 = full); instead of ssao
- `rt_ao_distance`: how far (meters) one surface darkens another (default 1.5)
- `rt_gi`: ray traced light that bounced once off the scene (0 = off, 1 = full); instead of ssgi and gi_probes
- `rt_distance`: how far from the camera (meters) rays find the scene (default 100)
- `rt_sun_size`: width of the sun in degrees: softness of its traced shadows (default 1; the real one is 0.5)
- `rt_light_size`: radius of point and spot lights in meters for traced shadows (default 0.05); a rect light has its own size
- `rt_half_resolution`: one ray for four pixels (default true); false is sharper and about four times the work
- `gi_probes`: light bounced by nearby geometry, including off screen: nil / false = off, true = defaults, table = settings
- `hdr`: highlights brighter than white on a monitor in HDR mode; nil = off
- `clouds`: clouds with volume; nil = off
- `gi_volumes`: Local boxes override the single grid; nil or {} restores it. Overlapping boxes blend, not add.
- `gi_bake`: Optional game-relative .sparkgi cache. Missing files and changed rooms use live tracing.
- `lightmap`: Game-relative .sparklight file made by `spark bake-light`: bounced light, glow, lamps with `baked = true` and the share of the sky for everything that stands still. A missing file reads back as nil.
- `gi_stream`: One to four game-relative .sparkgi paths, in authored room order. Reassign to reload. nil or {} clears.
- `gi_stream_status`: Read-only per-path snapshot: idle, queued, loading, ready, missing, invalid, stale or unavailable.
- `contact_shadows`: screen-space contact shadows from the sun and local lights (0 = off, 1 = full)
- `contact_shadow_length`: maximum contact ray length in meters (default 0.4); local rays stop at the light
- `fog_falloff`: height fog: how fast fog() thins out above fog_height, per meter (0 = same everywhere; 0.1 = a third 10 m up)
- `fog_height`: the height (meters) below which the fog has its full strength (default 0)
- `wind`: the wind over the scene (x and z): how far, per meter of height, it bends what has material.wind
- `lod_fade`: how softly levels of detail swap: a share of the distance where the next one begins (default 0.1, 0 = hard)
- `quality`: what the player's machine can take: "low", "medium", "high" (default, as the game was made) or "ultra". It scales the settings of the game and adds no effect the game does not use.
- `texture_budget`: video memory for textures, in megabytes (default 1024). Beyond it far textures stay blurrier; 0 = no limit, everything is uploaded in full
- `animation_lod`: characters far away or out of sight are posed less often (default true)
- `transparent_layers`: see-through surfaces put in the right order for every pixel, on average (default 0 = whole objects are sorted by distance; 0..16, 4 suits most scenes); each takes 16 bytes of GPU memory per pixel
- `mirrors`: flat mirrors drawn per frame, 0 to 4 (default 2); each draws the scene once more
- `mirror_resolution`: size of the picture in a mirror as a share of the 3D image, 0.1 to 1 (default 0.5)
- `debug_view`: "off" | "albedo" | "normals" | "roughness" | "metallic" | "lighting" | "reflections" | "probes" | "probe_coverage" | "light_complexity" | "wireframe" | "overdraw" | "clusters" | "cluster_levels" probe_coverage: effective diffuse GI weight (red = none, green = full), independent of the gathered color clusters: every cluster of virtual geometry in its own color; cluster_levels: red = full detail ... blue = coarsest light_complexity: local light overlap before shadows; 0 black, 1 blue, 2–3 cyan, 4–7 green, 8–15 yellow, 16+ red
- `post`: Shader, list of Shaders / { shader = s, size = "screen" | "scene" }, or nil
- `tonemap`: built-in post effects: nil / false = off, true = defaults, table = settings
- `dither`: dither the final image by one 8-bit step so gradients do not band (default true; off for exact pixel-art colours)
- `taa`: temporal antialiasing: steadier edges over several frames (no trails behind moving objects, they stay a bit sharper)
- `dynamic_resolution`: works in a window; screenshots and `spark bench` keep the full size

### `VirtualStats` (type)

```luau
type VirtualStats = { meshes: number, objects: number, full_triangles: number, clusters: number, triangles: number, shadow_clusters: number, shadow_triangles: number, pages: number, resident_pages: number, wanted_pages: number, missing_pages: number, memory: number, budget: number, pixel_error: number, }
```

What virtual geometry did in the last drawn frame (`graphics.virtual_stats`). The GPU counts arrive a few frames late.

- `meshes`: `number` - meshes with clusters, copies the camera could see and the triangles they have in full detail
- `objects`: `number`
- `full_triangles`: `number`
- `clusters`: `number`
- `triangles`: `number`
- `shadow_clusters`: `number` - what the camera drew, and all shadow maps together
- `shadow_triangles`: `number`
- `pages`: `number` - pages of clusters: all, on the GPU, asked for lately, asked for and not there yet
- `resident_pages`: `number`
- `wanted_pages`: `number`
- `missing_pages`: `number`
- `memory`: `number` - bytes the pages take, and `graphics.virtual_memory` in bytes
- `budget`: `number`
- `pixel_error`: `number` - the error in use: `graphics.virtual_error`, larger only when a frame would not fit the largest buffers

### `SkySpec` (type)

```luau
type SkySpec = { top: ColorLike?, bottom: ColorLike?, cubemap: (string | false)?, blend: number?, lighting: number?, atmosphere: boolean?, turbidity: number?, exposure: number?, sun_disk: boolean?, follow_sun: boolean?, clouds: number?, stars: number?, moon: boolean?, }
```

atmosphere = true bakes a physically based sky (Rayleigh + Mie scattering) from the current sun; turbidity is haze
(1 clear .. 10 smog), exposure scales its brightness, sun_disk draws the sun. It re-bakes itself when the sun turns
(time of day); follow_sun = false keeps the first bake. Setting clouds, stars or moon selects this atmosphere,
even at 0 or false. Omit these keys for an image cubemap.

- `top`: `ColorLike?` - Gradient color straight up.
- `bottom`: `ColorLike?` - Gradient color straight down; the horizon is half `top`, half `bottom`.
- `cubemap`: `(string | false)?`
- `blend`: `number?`
- `lighting`: `number?`
- `atmosphere`: `boolean?`
- `turbidity`: `number?`
- `exposure`: `number?`
- `sun_disk`: `boolean?`
- `follow_sun`: `boolean?`
- `clouds`: `number?` - Cloud coverage, clamped to 0..1. Default 0.
- `stars`: `number?` - Star brightness after sunset, clamped to 0..1. Default 0.
- `moon`: `boolean?` - Draw the moon opposite the sun at night. Default false.

### `BloomSettings` (type)

```luau
type BloomSettings = { threshold: number?, knee: number?, strength: number?, radius: number? } | boolean
```

### `AutoExposureSettings` (type)

```luau
type AutoExposureSettings = { min_ev: number?, max_ev: number?, speed_up: number?, speed_down: number?, compensation: number?, } | boolean
```

Automatic exposure (eye adaptation): meters the frame and scales linear light before tonemapping.
min_ev / max_ev clamp the metered exposure (default -4..4 stops), speed_up / speed_down are EV per second
for brightening / darkening, compensation is a manual offset in stops. nil / false = off (default).

### `SsaoSettings` (type)

```luau
type SsaoSettings = { radius: number?, samples: number?, strength: number?, bias: number? } | boolean
```

### `GiProbesSettings` (type)

```luau
type GiProbesSettings = { min: (vector | { number })?, max: (vector | { number })?, spacing: number?, strength: number?, auto: boolean?, } | boolean
```

Diffuse irradiance probes: the bounce light of nearby geometry, including what is off screen (`nil` / `false` = off,
`true` = defaults, a table = settings). `min` / `max` are the volume corners in meters, `spacing` is the distance
between probes (0.25..16, default 2), `strength` (0..1, default 1) scales the bounce. With `auto` (default false),
a grid up to 32 m wide follows the camera instead of using `min` / `max`. Each axis holds at most 32 probes.

### `CloudsSettings` (type)

```luau
type CloudsSettings = { coverage: number?, density: number?, bottom: number?, top: number?, scale: number?, detail: number?, wind: (vector | { number })?, distance: number?, shadows: number?, brightness: number?, steps: number?, } | boolean
```

Clouds with volume: a layer of air around the world (`nil` / `false` = off, `true` = defaults, a table = settings).
Reading `graphics.clouds` gives a copy: change it and assign it again.

### `HdrSettings` (type)

```luau
type HdrSettings = { white: number?, peak: number?, } | boolean
```

Output to a monitor in HDR mode (`nil` / `false` = off, `true` = as the monitor says, a table = settings).

### `GiVolumeSettings` (type)

```luau
type GiVolumeSettings = { min: (vector | { number }), max: (vector | { number }), spacing: number?, strength: number?, }
```

One fixed diffuse GI box. At most four boxes share 32768 probes (32 per axis) and a 64-probe frame budget.

- `min`: `(vector | { number })`
- `max`: `(vector | { number })`
- `spacing`: `number?`
- `strength`: `number?`

### `MotionBlurSettings` (type)

```luau
type MotionBlurSettings = { strength: number?, samples: number? } | boolean
```

### `DofSettings` (type)

```luau
type DofSettings = { focus: number?, aperture: number?, focal_range: number?, samples: number? } | boolean
```

### `ColorGradingSettings` (type)

```luau
type ColorGradingSettings = { exposure: number?, contrast: number?, saturation: number?, temperature: number?, tint: number?, lift: (vector | { number })?, gamma: (vector | { number })?, gain: (vector | { number })?, } | boolean
```

### `ChromaticAberrationSettings` (type)

```luau
type ChromaticAberrationSettings = { amount: number?, radial: boolean? } | boolean
```

### `FilmGrainSettings` (type)

```luau
type FilmGrainSettings = { strength: number?, size: number? } | boolean
```

### `VignetteSettings` (type)

```luau
type VignetteSettings = { strength: number?, inner: number?, outer: number?, color: ColorLike? } | boolean
```

### `LutSettings` (type)

```luau
type LutSettings = Texture | string | { texture: (Texture | string), strength: number? } | boolean
```

A color table: a `.cube` file, or an image of N squares of N x N pixels in one row. strength 0..1 (default 1).

### `LensFlareSettings` (type)

```luau
type LensFlareSettings = { strength: number?, threshold: number?, ghosts: number?, spacing: number?, halo: number?, dispersion: number?, tint: ColorLike?, } | boolean
```

Ghosts and a halo around bright lights. threshold is the brightness that starts one (default 2), ghosts 0..8.

### `DynamicResolutionSettings` (type)

```luau
type DynamicResolutionSettings = { fps: number?, min: number?, max: number? } | boolean
```

Lowers and raises the size of the 3D image to hold a frame rate: fps to hold (default 60), scale between min and max.

### `fog_zones` (table)

```luau
fog_zones.add(opts: FogZoneSpec) -> FogZone
fog_zones.clear()
fog_zones.count() -> number
fog_zones.max: number
```

- `max`: read only: how many can exist at once (64)

### `FogZone` (class)

```luau
fogZone.alive: boolean
fogZone.position: vector?
fogZone.rotation: vector?
fogZone.size: vector?
fogZone.shape: ("box" | "sphere")?
fogZone.color: ColorLike?
fogZone.density: number?
fogZone.softness: number?
fogZone.falloff: number?
fogZone:remove() -> boolean
```

### `FogZoneSpec` (type)

```luau
type FogZoneSpec = { position: vector?, rotation: vector?, size: (vector | number)?, shape: ("box" | "sphere")?, color: ColorLike?, density: number?, softness: number?, falloff: number?, }
```

A cloud of fog in a box or a ball: mist in a valley, smoke in a room.

- `position`: `vector?`
- `rotation`: `vector?`
- `size`: `(vector | number)?`
- `shape`: `("box" | "sphere")?`
- `color`: `ColorLike?`
- `density`: `number?` - how thick it is, per meter (default 0.1)
- `softness`: `number?` - share of the size over which the border fades, 0..1
- `falloff`: `number?` - how fast it thins out upwards, per meter (0 = evenly)

### `post_zones` (table)

```luau
post_zones.add(opts: PostZoneSpec) -> PostZone
post_zones.clear()
post_zones.count() -> number
```

### `PostZone` (class)

`alive`, `remove()` and the fields of PostZoneSpec; the effects are write only.

```luau
postZone.alive: boolean
postZone.[string]: any
postZone:remove() -> boolean
```

### `PostZoneSpec` (type)

```luau
type PostZoneSpec = { position: vector?, rotation: vector?, size: (vector | number)?, blend: number?, priority: number?, weight: number?, bloom: BloomSettings?, auto_exposure: AutoExposureSettings?, ssao: SsaoSettings?, motion_blur: MotionBlurSettings?, dof: DofSettings?, color_grading: ColorGradingSettings?, vignette: VignetteSettings?, film_grain: FilmGrainSettings?, chromatic_aberration: ChromaticAberrationSettings?, lens_flare: LensFlareSettings?, lut: LutSettings?, }
```

Effects of a place: inside the box they replace those of `graphics`, `blend` meters around it they fade in.

- `position`: `vector?`
- `rotation`: `vector?`
- `size`: `(vector | number)?` - size of the box, or one number for a cube; nil = everywhere
- `blend`: `number?` - meters around the box over which the effects fade in (default 1)
- `priority`: `number?` - where zones overlap the higher one is applied last
- `weight`: `number?` - 0..1, for fading a zone by script
- `bloom`: `BloomSettings?`
- `auto_exposure`: `AutoExposureSettings?`
- `ssao`: `SsaoSettings?`
- `motion_blur`: `MotionBlurSettings?`
- `dof`: `DofSettings?`
- `color_grading`: `ColorGradingSettings?`
- `vignette`: `VignetteSettings?`
- `film_grain`: `FilmGrainSettings?`
- `chromatic_aberration`: `ChromaticAberrationSettings?`
- `lens_flare`: `LensFlareSettings?`
- `lut`: `LutSettings?`


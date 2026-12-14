# ADR 0012: clustered lighting raises the device gate to three storage buffers

Status: accepted. Supersedes the storage-buffer count in [ADR 0011](0011-desktop-only-render-target.md); the rest of
0011 (no uniform fallback, refuse before any resource exists, exact numbers in the message) stands.

## Context

The 3D surface pass binds exactly two storage buffers in the fragment stage today:

- the light list, group 0 binding 6 (`@group(0) @binding(6) var<storage, read> lights: array<Light>;`,
  `crates/spark-core/src/shaders/surface.wgsl:23`), declared by `light_entry` in
  `crates/spark-render/src/uniforms.rs:78` with `LIGHT_BINDING = 6` and `LIGHTS_BUFFER_SIZE = 16 KiB` (256 lights of
  64 B);
- the instance records, group 1 binding 0 (`array<Object>`, `surface.wgsl:14`), the whole-buffer binding the draw
  path uses.

Groups 2 and 3 hold textures, samplers and the custom-shader `Params` block (`init.rs:187-196`), so the two storage
buffers are the complete list. The gate promises exactly that: `init::check_storage`
(`crates/spark-render/src/init.rs:695-711`) refuses a device with `max_storage_buffers_per_shader_stage < 2` or a
storage binding below 16 KiB, with `SPK-1501` and the granted-versus-required numbers, before a buffer or pipeline
exists (`init.rs:52` and `:680`). `backend_tests::storage_requirement_needs_two_buffers_and_the_light_list`
(`init.rs:758-786`) pins the boundary: 1 buffer fails, 2 buffers with 16 KiB - 1 byte fails, 2 buffers with 16 KiB
passes. The code is registered as `DeviceRefused` in `crates/spark-api/src/codes.rs:213`.

A cluster grid needs a third storage buffer, and three constraints decide where it can live:

1. **All four bind-group slots are bound** in the mesh pipeline layout: `[frame_layout, object_layout,
   texture_layout, shader_layout]` (`init.rs:386-390`, bound at `scene.rs:562`, `:575`, `:578`, `:589`). Group 0 is
   the frame block plus shadow/sky/IBL textures and the light list (`init.rs:103-170`), group 1 the instances, group 2
   the material maps, group 3 the custom-shader resources. A new bind group would be a fifth slot.
2. **Group 0 binding 10 is free.** Bindings 0 to 9 are taken in `frame_layout` (`init.rs:107-168`, filled by
   `gpu_util::frame_bind_group`, `gpu_util.rs:86-95`); the light list sits at 6 and the IBL maps at 7 to 9.
3. **The frame uniform has no room.** `FrameUniform` is 4,016 bytes and
   `uniforms::tests::frame_block_and_lights_fit_their_bindings` (`uniforms.rs:130-140`) caps it at 4,096. Cluster
   ranges are also per-pixel data, which a uniform cannot index.

The per-pixel cost that clusters exist to remove is the loop at `surface.wgsl:161-182`: it iterates
`frame.light_count.x` (up to 256) and, for every light that survives range and cone tests, takes the shadow cube
lookup (`surface.wgsl:181`). Everything else about light handling (shadow slot indices, per-face view-projections) is
indexed by the global light index and does not change.

## Decision

### 1. The desktop gate rises from two storage buffers to three

- `check_storage` requires `max_storage_buffers_per_shader_stage >= 3` and a storage binding of at least
  `max(LIGHTS_BUFFER_SIZE, CLUSTER_BUFFER_SIZE, size_of::<ObjectUniform>())`, which the cluster buffer dominates.
  The requirement stays a single boolean check with the numbers in the message, as 0011 established. `SPK-1501`
  stays the code: the refusal has the same cause (a device that cannot run the 3D pass), so no new registry entry is
  requested and `codes.rs` does not change.
- The boundary test changes with it: 2 buffers fail, 3 buffers with the required binding pass, 3 buffers one byte
  short of the binding fail, and the message names 3 and the cluster bytes next to what was granted.
- The limited (WebGL2-baseline) profile already raises storage buffers to 4 when the adapter offers 4
  (`limits.rs:170-181`, `downlevel_keeps_storage_buffers_when_the_adapter_has_them`, `limits.rs:337`). This addressed
  storage only. The later surface layout also requires 19 sampled textures per stage, above the 16 exposed by
  wgpu 30 on GL; see [current device requirements](../ARCHITECTURE.md#hard-limits).

### 2. The cluster block is group 0 binding 10, declared in the engine prelude

- Binding `CLUSTER_BINDING: u32 = 10` in `crates/spark-render/src/uniforms.rs`, beside `LIGHT_BINDING`, with a
  `cluster_entry(visibility)` helper next to `light_entry` (`uniforms.rs:78`) and the buffer allocated where the light
  buffer is (`uniforms.rs:92`).
- The declaration goes in `crates/spark-core/src/shaders/surface.wgsl`, next to the light list. That file is the engine
  prelude: `compose_with` (`shaders.rs:200-226`) appends it after the game code for every surface shader, so questions
  of who sees the binding do not arise per author, and `docs/SPARK_SHADERS.md` needs no change. A custom shader must
  not declare group 0 itself; that rule already holds for `lights`, `spark_objects` and the shadow maps.
- No fifth bind group: every slot is bound in the mesh layout, and the post pass slots that are free (2 and 3) are
  not in the mesh layout at all.

### 3. One storage buffer, three regions, indexed as `array<u32>`

The buffer is a flat `array<u32>`, not a struct array, so the layout has no alignment traps and one binding carries
all of it:

| Region | Words | Contents |
|---|---|---|
| header | 8 | grid x, y, z; words per cluster range; range base; index base; kept light count; reserved |
| ranges | `2 * clusters` | (offset, count) into the index page, cluster-major, with offset fixed at `INDEX_BASE + c * 128` |
| index page | `CLUSTER_COUNT * MAX_CLUSTER_LIGHTS` | global light indices of one cluster, a fixed stride of 128 per cluster |

The grid is a **fixed 16x9x24 view-space grid**: 16 x 9 screen tiles across the viewport and 24 logarithmic depth
slices, so 3,456 clusters at every resolution. A fixed grid, not 16x16 pixel tiles scaled to the viewport, is what
keeps the buffer a constant size and pins it by a test: the index page is a fixed stride of `MAX_CLUSTER_LIGHTS = 128`
global light indices per cluster, so cluster `c`'s offset is `INDEX_BASE + c * 128` and its range stays
`(offset, count)`. That is `HEADER_WORDS + 2 * CLUSTER_COUNT + CLUSTER_COUNT * MAX_CLUSTER_LIGHTS` words, 1,797,152
bytes (1,755 KiB) whatever the viewport, and one cluster size for every viewport means one shading path to test.

`CLUSTER_BUFFER_SIZE` is a budget constant in `crates/spark-render/src/clusters.rs`, which `check_storage` reads
through `storage_requirement`; `uniforms::tests::cluster_buffer_fits_the_desktop_binding` pins its value and that it
fits the desktop profile (`max_storage_buffer_binding_size`), the way `frame_block_and_lights_fit_their_bindings` pins
the uniform (`uniforms.rs:130-140`).

A cluster offered more than 128 candidates keeps the 128 that contribute most inside it (brightness times the shader's
range window at the closest point of the cell), so an overflow drops dim / distant lights instead of a rectangular
block of the view. The cut pairs are counted in `cluster_overflow`; a light that no cluster lists is one distinct
entry of `lights_dropped`. A 256-light ring of range 12 over the default grid peaks at about 78 candidates per
cluster, so the budget fits without a cut.

The builder, `build_clusters`, runs on the CPU each frame over the kept list `collect_lights`
(`lighting.rs:23-67`) already produces, and reuses the light buffer path in `scene.rs:217` for the upload. The budget
rule reuses `SelectedLights.dropped` (`:11`) and `FrameStats.lights_dropped` (`stats.rs:25`). A compute cull of the
light grid is deferred to RND-GPU: it needs a fourth storage buffer and the compute limits the skinning pass already
requires (`skinning.rs:205`).

### 4. Fragment cost iterates the index page

`lighting` (`surface.wgsl:154-184`) reads the cluster range for the fragment position and iterates those global light
indices instead of `0..frame.light_count.x`. Light indices stay global, so `light_shadow(i, ...)`, the shared shadow
cube array and the debug views keep their meaning. `frame.light_count.x` keeps its current job: it is the number of
valid entries in the light buffer, used by the shadow debug paths and by any pass that has no cluster grid.

### 5. No fallback: refuse, do not draw a second path

- A device below the new requirement is refused at init with `SPK-1501`, same call sites (`init.rs:52`, `:680`), no
  resource built, editor viewports showing the message (`spark-editor/src/workspace/viewport.rs:521`).
- The old O(256) loop is not kept as a fallback: it is the same shape of dead branch 0011 deleted, it doubles the
  shading paths and their tests, and no shipping target needs it.
- A frame whose cluster geometry does not fit the budget is not silently wrong: the builder keeps each cluster's most
  important lights and counts the cut pairs in `cluster_overflow`, while `lights_dropped` stays the distinct count of
  lights that reached no cluster at all (the rule the light list already uses and tests
  `lights_over_the_budget_are_reported_as_dropped`, `lighting.rs:387`; `a_frame_under_the_budget_drops_nothing`,
  `lighting.rs:399`).

### 6. What the wave must prove

- `init::backend_tests::storage_requirement_needs_three_buffers_and_the_cluster_block` replaces the two-buffer
  boundary test and asserts the message names 3 and the cluster bytes.
- `uniforms::tests::cluster_buffer_fits_the_desktop_binding` pins `CLUSTER_BUFFER_SIZE` and its fit, beside the
  uniform test.
- `clusters::tests` covers the grid: the grid arithmetic (a view-space point lands in the tile and depth slice its
  projection and distance name), a light straddling a tile boundary listed in both clusters, 300 small lights kept to
  their neighbourhoods, 256 lights of range 12 on the tester's ring with no cut, and 200 lights stacked on one cluster
  keeping the 128 brightest with the 72 dimmest in no list and every cut pair in `cluster_overflow`.
- `crates/spark-render/src/tests.rs::clustered_lights_light_the_scene_and_a_boundary_light_does_not_pop` proves the
  scene still renders when it is lit through clusters: a point light lights the wall its range reaches, a pixel no
  light reaches stays dark, a light whose centre sits on a tile boundary lights the pixels on **both** sides of it, the
  far cluster that overflows reports distinct `lights_dropped` and `cluster_overflow`, the frame's `cluster_max` never
  exceeds 128, and the 200-light dense pool has no cluster-shaped step between neighbouring pixels. Adding a GPU test
  raises `gpu_render_tests_min` (`tools/release-matrix.toml:68`), a tools change for qa-agent.
- W4-DEBUG light-complexity heatmap (already on the roadmap) is the proof that a fragment shades bounded lights, not
  256: it counts the lights each pixel evaluated.

## Consequences

- **The promise changes from two storage buffers to three.** ADR 0011 keeps its reasoning and its refusal rule; its
  count, its message text and its boundary test are superseded here. Its web-support list gains one item: a bundle
  that grants fewer than three storage buffers needs either a cluster-free shading path or a different lighting
  scheme, and that is a new decision.
- **A device that grants exactly two storage buffers draws nothing.** It is refused with the numbers, and the editor
  shows the reason instead of an empty viewport. No machine in the gate is known to be in that class; the first one
  that is will say so through `SPK-1501` rather than draw an image it cannot shade.
- **Game authors see no API change.** Cluster lighting is internal: no Luau name, no `game.toml` key, no shader
  guide section. A custom surface shader keeps writing to the same bindings and gets the light result from
  `lighting(...)`, unchanged.
- **The light budget does not move.** `MAX_LIGHTS` stays 256, `lights_dropped` stays the honest distinct counter and
  `cluster_overflow` carries the pair cuts, and the roadmap target (hundreds of lights in the reference scene,
  `ROADMAP.md`) is unchanged; what changes is the per-pixel work and with it the ceiling before the frame budget is
  spent.
- **Snapshot and replay are untouched:** nothing in the grid is stored in a scene or a save; it is derived per frame
  from the light list and the camera.

## Alternatives rejected

- **A fifth bind group for clusters.** All four slots are bound in the mesh layout (`init.rs:386-390`); a fifth needs
  a new pipeline layout, a new limit to check, and it buys nothing over one more binding in a group that is already
  bound.
- **Cluster ranges inside the frame uniform.** 4,016 of 4,096 bytes are used and a test caps the block; ranges are
  per-fragment data and would also re-upload the uniform every frame.
- **Packing clusters into the light buffer.** The light list is exactly `MAX_LIGHTS * 64` bytes and is indexed by
  global light index for shadows; interleaving ranges breaks that contract and makes every light read wider.
- **A storage texture for the light grid.** Fragment-stage storage textures are a separate device limit and a separate
  gate dimension, for no gain over one more read-only buffer binding.
- **Keep two storage buffers and fall back to the 256-light loop.** That is the dead fallback 0011 deleted: two
  shading paths, two sets of images to test, and a silent quality difference instead of a refusal.
- **Per-object light lists in the instance record.** The record is 208 bytes of transform and material data per drawn
  object; a per-light list multiplies memory by object count and still does not bound a fragment work better than a
  screen-space grid.
- **GPU-built cluster grid now.** It needs a fourth storage binding and a compute pass; it is RND-GPU, with its own
  gate change, after this one is measured.
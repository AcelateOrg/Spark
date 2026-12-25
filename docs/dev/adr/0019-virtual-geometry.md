# ADR 0019: virtual geometry

Status: accepted for 1.0.2.

## Context

Levels of detail (`object.lod`, `spark import --lod`) swap whole meshes, and `graphics.meshlet_lod` mixes two levels inside
one draw of a terrain or of a single static import. Neither helps with a scan of several million triangles that fills the
screen on one side and is far away on the other, or with thousands of copies of it: the picture has two million pixels, and
the scene has a thousand times more triangles.

## Decision

A mesh can carry a hierarchy of clusters. The GPU chooses the clusters of every view in every frame, and only pages of
clusters that a view asked for are in its memory.

### Data (`spark_types::virtual_mesh`, built by `spark-clusters`)

- The mesh is cut into clusters of at most 128 triangles and 128 vertices (meshoptimizer). About 16 neighbours form a
  group. A group is simplified to half its triangles with the vertices on its border to other groups locked, and cut into
  new clusters, which are grouped again *differently*: a border that was locked on one level is inside a group on the next.
  This goes on until one group is left or nothing more comes off.
- Vertices that share a place but not a UV or a normal are locked together, so a seam cannot open.
- The error is measured: the largest distance from the vertices of the old surface to the new one. What the simplifier says
  about normals and UVs only counts up to half an edge. Its own number mixes places, normals and UVs, which made
  distant copies many times too fine.
- Each group stores one sphere and one error for its simplified version, both at least as large as those of everything it
  was made from. A cluster is drawn when the simplified version *of* its group is too rough and the version its group was
  made from is good enough. Both sides of that question are asked with the same numbers, so exactly one level covers every
  place of the surface, although every cluster decides alone. Neighbouring groups can be on different levels: their common
  border is the same line of vertices.
- A tree of nodes (eight children) over the groups, with spheres and errors that only grow upwards, lets the GPU skip most
  of the hierarchy.
- Groups lie in pages of about 128 KB. A page knows the pages with the coarser versions of what it holds. Pages with a
  coarse end are pinned: they are loaded first and never leave, so there is always something to draw.
- An import writes the pages, compressed one by one, to a `.spvgm` file beside the `.spmdl` of the model, and the table to
  the head of it. `mesh:virtualize()` does the same work on a worker and keeps the pages in memory.
- The mesh itself is replaced by a simplified ordinary mesh, the stand-in, 32768 triangles by default. Physics, ray casts,
  everything below that cannot use clusters, and devices without support use it. The full mesh is not kept.

### A frame (`spark-render/src/virtual_geometry`)

1. The scene is gathered as always. An object whose mesh has clusters stays a candidate with a flag; batches are formed by
   view and material, so every material and custom shader of the engine works: the vertex stage fetches its vertex from the
   pages, and the pixel stage is the same.
2. Compute, for all views at once (camera, sun cascades, tiles of the lamp atlas): copies are placed, the trees are walked
   level by level, clusters are tested against the frustum, the cone of their normals and the depth pyramid of the last
   frame. Each view has its own allowed error: `graphics.virtual_error` pixels for the camera, two texels for a shadow map, which is less than its filter.
   What is left is written into one index buffer, one run and one indirect draw per batch.
3. Shadow maps and the first half of the picture are drawn.
4. A new depth pyramid is made of that half. What the old one had hidden is tested again and drawn in the second half, so
   something that comes into view is there in the same frame.
5. The GPU writes the largest error it met into a word per page. Read back a few frames later, it orders the loads: the most
   wanted page first, coarser versions before finer ones. A page only gives way to one that is wanted 1.2 times as much.

A cluster whose finer version is not there is drawn itself. Nothing waits for a page, except a screenshot, which repeats
the choice until it has everything it asked for.

Lists on the GPU have a size. The counters say how much a frame needed, and they grow before they are full. At the largest
size (16 million triangles, two million clusters per frame) the allowed error is raised until the frame fits.

### Where the stand-in is drawn

Blended and refracting materials (they are sorted by object), baked light (its UVs belong to the original), captures of
reflection probes, cloth and skinned meshes, `graphics.virtual_geometry = false`, and devices without what the passes need:
compute, indirect draws and ten storage buffers per stage. A browser has them on most desktop cards, and there the clusters
of imported models are drawn like anywhere else. `spark-clusters` cannot build in it (it wraps a C++ library), and pages are
unpacked on the frame thread, so only a few come in per frame.

Traced rays start from the clusters that are drawn (`ray_surfaces` draws them too) but cannot choose clusters while they
fly, and an acceleration structure per choice and frame would undo the gain. `raytrace/fine.rs` therefore reads one cut
through the levels per mesh, on another thread: all clusters whose own error is below one number and whose group is rougher.
Such a cut has no cracks. The number is what the nearest copy may be off (1.5 pixels), raised until the mesh has at most
600,000 triangles and all meshes together three million. Until it is there rays hit the stand-in. The error of what they hit
is known, and a ray ignores hits nearer to the plane of a triangle than that, so a surface does not shade itself.

## Why there is no software rasterizer

Nanite draws triangles of about a pixel in a compute shader, which needs a 64-bit atomic maximum on depth and payload.

- wgpu has it only as native extras (`SHADER_INT64_ATOMIC_MIN_MAX`, `TEXTURE_INT64_ATOMIC`), so it could only be a second
  path beside the one described above, which would have to stay.
- It writes a visibility buffer. Spark shades forward: materials with alpha test, custom shaders with their own vertex
  stage, and MSAA would each need a second implementation that resolves from that buffer.
- The gain is for triangles of a pixel and less. At the default error of one pixel the clusters on the screen have triangles
  of several pixels, and `graphics.virtual_error` moves that further.

It can be reconsidered when 64-bit atomics are in WebGPU and Spark has a deferred path.

## Consequences

- The cost follows the picture. Measured with `spark bench` at 1920x1080 on a GTX 1660 SUPER (Vulkan), three cascades,
  4x MSAA, GPU time p50: 100 rocks of 517 thousand triangles (51 million on screen) take 79 ms drawn whole and 8.7 ms as
  virtual geometry, with 0.88 million triangles for the camera and 0.84 million in the shadow maps. 2500 of them (1.1 billion
  triangles in view) take 17.6 ms with 3.5 and 2.2 million. Choosing the clusters is 0.3 to 0.6 ms of that.
- Fine relief that is less than a pixel high is still visible in the shading of the full mesh and fades earlier here.
- The lists of a frame take GPU memory beside the budget for pages, about 190 MB in these scenes.
- Building takes time: importing a glTF of two million triangles took 10 seconds with 12 hardware threads.
- Index-pulled vertices do not use the fixed-function vertex fetch, and a simple mesh is faster without clusters. Below 1024
  triangles a mesh is refused.
- `graphics.meshlet_lod` stays for terrain and for models with plain levels.
- There is no depth prepass in Spark. The two halves of the picture and the pyramid do its work for clusters.

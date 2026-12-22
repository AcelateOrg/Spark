# Benchmarks and render counters

> Frame times, resources and what the 3D pass and the 2D canvas drew.

Spark 1.0.1. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Benchmarks and render counters (spark bench, spark report)

```
spark bench path/to/game [--frames N] [--size WxH] [--json]     # draw every frame, report frame times
spark report path/to/game [--frames N] [--size WxH] [--json]    # one run: profile, bench, render and scene
```

`spark bench` runs the game headless, draws every frame and reports `update_ms`, `record_ms`, `gpu_ms` and `frame_ms`
(`p50`, `p95`, `p99`, `max`), `all_frame_ms`, `frames_over_60hz_budget`, the loaded resources and the render counters of the
last frame. `frame_ms` leaves out the first frames (a tenth, at least five: shaders and textures load then);
`all_frame_ms` covers every frame, so its `max` is usually the higher of the two and is not the steady-state cost.
`spark report` returns those same numbers under `bench` and `render`, with the scene of the same frames.
`gpu_ms` is wall time from submission to completion, not a hardware timestamp. `warmup_frames` gives the excluded count;
`steady_frames_over_60hz_budget` excludes those frames, while `frames_over_60hz_budget` includes them.
`warmup_frame_ms` measures only the excluded draws (null if none). `draw_samples.first`, `.worst` and
`.worst_steady` each preserve one actual draw: its one-based `draw` in the capture, `warmup` flag,
`frame_ms`, `update_ms`, `record_ms` and `submit_wait_ms`. Ties select the earliest draw; no draw means null.
These timings exclude process startup. `bench.resources.gpu_profile` identifies the renderer's desktop or
limited path, not the debug/release build or a user-selected graphics preset.
`bench.timing_mode` is `offscreen_cpu_submit_wait`, not presented FPS. `bench.adapter` separates the device name,
backend, type and driver so a fallback device cannot be mistaken for another run's hardware.
`bench.resources.wgpu_allocator` is a single snapshot after the last frame: live `allocated_bytes` and block
`reserved_bytes`, or `null` if unsupported. Neither is peak VRAM. They may include host-visible memory and overlap
the mesh, texture, particle and `bench.scene_residency` buffer counts. Do not sum those fields. The four
`*_upload_bytes` fields of `scene_residency` count CPU writes on the last draw, not GPU-internal copies.
`bench.diffuse_gi` and `render.diffuse_gi` describe the last draw: active volumes and probes, live
traces, remaining live work, request attempts, streamed cells and atlas upload bytes. Normal updates
write only changed 40,960-byte pages. A layout repack can write the entire 1,310,720-byte atlas.
`bench.gi_budget` compares the run's peaks (including startup) to the per-frame trace, request and
streamed-cell limits. Its `cpu_ms` measures frame-thread GI preparation and upload enqueue time
within `record_ms`, not disk worker or GPU time. Only active draws after warmup count; with no such
samples the distribution is null. The atlas byte count excludes the small box uniform.
`bench.probe_refresh` counts submitted, completed, stale, failed and blocking captures and reports whether one is still
pending. Only successful asynchronous refreshes started after warmup contribute to `latency_ms` and `latency_frames`
(capture start to publication). The latest 1024 completions are retained. Check `samples` and `truncated`;
both distributions are null without samples, not a measurement of zero latency.
`bench.stream` is what `world.stream` did during the run (`cells_loaded`, `loads`, `unloads`, `errors`,
`max_cells_per_frame`); `active` is false and every count is 0 when the game streamed no world.

The 3D pass and the 2D canvas are counted separately, so neither kind of game looks empty:

| field | what it counts |
|---|---|
| `draw_calls` | 3D color-pass batches (one per shader, material and blend run) |
| `instances` | objects the 3D color pass drew; `occluded` and `culled` are the ones culling removed |
| `gpu_culled` / `gpu_visible` | what the GPU cull pass itself rejected and kept (one frame old); 0 when the device runs the CPU path |
| `triangles` | triangles the 3D color pass submitted |
| `canvas_draw_calls` | 2D canvas batches, both layers: one per run of vertices that share a texture and filter |
| `canvas_quads` | 2D canvas quads, both layers, six vertices each: a shape, a sprite and one glyph are one; a circle's fan counts one per six vertices |

A game that draws only `draw.rect`, `draw.circle`, `draw.sprite` or `draw.text` reports 0 for `draw_calls`,
`instances` and `triangles` (it has no 3D objects) and its real work in `canvas_draw_calls` / `canvas_quads`. The
same fields appear under `scene.render` from `spark inspect --json` and in the MCP tools `spark_bench`,
`spark_report` and `spark_inspect`.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


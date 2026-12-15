# ADR 0011: desktop-only render target

Status: accepted, with one exception. Spark 1.0 ships to desktop only (Windows today; Linux and macOS unverified).
[ADR 0016](0016-experimental-web-target.md) supersedes the "no web export" part for an *experimental* WebGPU target;
the desktop-only shipping promise and the coded refusal below still hold. This ADR records the target decision behind
the storage-buffer gate in `spark-render` and the removal of the uniform-window instance fallback.

## Context

- Spark 1.0 has one shipping target: a desktop executable. There is no web export: no wasm build, no browser test
  job and no `web` Cargo feature. The gate (`tools/verify.py`, the golden images, the end-to-end script) runs on a
  desktop GPU.
- The 3D scene pass binds two storage buffers in one pipeline layout: the per-object instance records (group 1, a
  whole-buffer binding indexed by `first_instance`) and the frame's light list (group 0, binding 6, 16 KiB). wgpu
  validates that at pipeline creation, so a device that grants fewer storage buffers cannot draw one frame.
- `wgpu::Limits::downlevel_webgl2_defaults()`, the conservative baseline used to classify an adapter, grants
  `max_storage_buffers_per_shader_stage = 0` and a 0-byte storage binding. The renderer used to treat that as a
  supported device: `Renderer::object_storage` was false there and the draw path kept a second layout that put
  `array<Object, 64>` in a 16 KiB uniform window (`MAX_INSTANCES`, `draw_capacity`, `object_offsets`,
  `instance_range`).
- That fallback was never exercised by a target: no web export exists, and every GPU the desktop gate runs on grants
  at least two storage buffers. It was dead code that could only produce a silently different render path, and the
  constructor panicked instead of returning an error when the requirement was not met.

## Decision

- **No uniform-buffer instance fallback.** Everything draws from the storage instance buffer. The dead branch is
  gone: `MAX_INSTANCES` (`consts.rs`), `Renderer::object_storage`, `instances_are_storage`, `draw_capacity`,
  `object_offsets` and `instance_range` (`renderer.rs`) are deleted, and the draw calls in `lighting.rs` (and
  `scene.rs`, in the same change) use the storage-only forms `set_bind_group(1, &self.object_bind_group, &[])`
  and `draw_indexed(0..mesh.index_count, 0, b.first..b.first + b.count)`.
- **A device that cannot meet the storage requirement is refused with an error, never a panic.**
  `Renderer::build` / `build_with` return `Result<Self, String>` and call `check_storage(&device.limits())?` before
  building any GPU resource, so an unsupported device is refused before a single buffer or pipeline exists.
  `new_windowed`, `new_headless`, `from_device` (now also `Result<Self, String>`) and `recover` propagate it.
  `recover` borrows the instance and rebuilds before touching the renderer, so a failed rebuild keeps the old
  instance and surface and a later attempt (or a driver that comes back) can retry.
- **The requirement is exact:** `max_storage_buffers_per_shader_stage >= 2` and
  `max_storage_buffer_binding_size >= max(LIGHTS_BUFFER_SIZE, size_of::<ObjectUniform>())` = max(16 KiB, 208 B) =
  16 KiB. The initial instance buffer is also clamped to one whole-buffer binding (at most 64 KiB, never below one
  record), so the bind group cannot exceed the device limit even before the first frame grows it.
- **Error codes (registered).**
  - **SPK-1501** (device refused): the granted storage buffers or storage binding size are below the requirement.
    The message starts with the code and states granted vs required numbers, that Spark 1.0 targets desktop GPUs,
    and the fix hint (update the GPU driver, use a desktop GPU, run `spark diagnose`).
  - **SPK-1502** (scene exceeds one instance binding): a frame needs more instance records than
    `resources::instance_capacity` allows in a single binding. It is emitted by the companion scene change
    (`resources::INSTANCE_BUDGET_CODE`, checked before the scene draws), not by the init path of this ADR.
  Both codes are registered in `crates/spark-api/src/codes.rs` as `DeviceRefused` (`SPK-1501`) and `InstanceBudget`
  (`SPK-1502`) on the `render` surface; the emitter walk in `crates/spark-api/tests/codes.rs` keeps them honest.
- **No Cargo or CI change is needed.** With no web target there is no `wasm32` build, no browser job and no `web`
  feature to gate; the gate keeps running on desktop.
- `GpuProfile::Downlevel` stays (the post-processing plan reads it) but is documented and logged as the *limited*
  profile: the baseline chosen only when an adapter cannot accept the desktop request. It is not a web target, and
  a device opened with it is refused by `check_storage` when it cannot bind the two storage buffers.

## Consequences

The storage-buffer count in this decision (two per fragment stage) is raised to three by
[ADR 0012](0012-clustered-lighting.md) when clustered lighting lands; the desktop-only rule and the coded
refusal stay.

- **Promise withdrawn:** a device without two storage buffers is not supported, and there is no lower-quality
  instance path. Spark fails early, in `Renderer::new*` / `from_device`, with the numbers and a fix hint, instead of
  panicking in a constructor or silently drawing with uniforms.
- **What is tested:** `init::backend_tests::storage_requirement_needs_two_buffers_and_the_light_list` pins the exact
  boundary: the WebGL2 baseline (0 storage buffers) is refused with a message starting `SPK-1501`; one storage
  buffer fails; two buffers with `required - 1` binding bytes fail; two buffers with `required` bytes pass; the
  message names what was granted next to what is required and points at `spark diagnose`. `limits::tests` still
  covers the desktop vs. limited profile choice and the clamping of both requests to the adapter.
- **Codes:** `SPK-1501` and `SPK-1502` are registered in `spark-api/src/codes.rs` (variant, code table row and the
  `EXPECTED` list in its test); the text in an `Err` is the registered cause and fix.
- **Editor:** the three `Renderer::from_device` call sites in `spark-editor` handle the `Result` and show the message
  in place of the viewport or preview instead of a blank panel; the editor itself keeps running.
- On a supported device nothing changes: `object_storage` was always true there, so the deleted branches were never
  taken, and performance and images are identical.

## What would have to change to support the web later

Supporting WebGL2 or a browser is a separate project, not a fallback switch:

1. A real web export path: a `wasm32` build, a JS bootstrap that creates the surface from a canvas, and asset
   loading over HTTP instead of the VFS.
2. Async device creation: wgpu on the web has no blocking adapter/device request, so `request_adapter` /
   `request_device` (and `Renderer::build`, which currently opens nothing itself but assumes a synchronous device)
   need a web path.
3. A review of the buffer and limit ceilings: `max_storage_buffer_binding_size` (16 KiB lights and the whole
   instance binding), the 256 MiB WebGPU buffer cap, `max_buffer_size`, bind groups and sampled textures. The
   instance buffer growth in `scene.rs` and the 64 KiB initial capacity both assume one whole-buffer binding.
4. Either a uniform-buffer instance fallback (the deleted `MAX_INSTANCES` / `object_offsets` / `instance_range`
   path) or a browser target that really grants two storage buffers (browser WebGPU, not WebGL2). That is a new
   decision with its own tests.
5. A browser CI gate: headless Chrome runs of the golden images and the end-to-end script, plus a case that asserts
   a device below the requirement fails cleanly with SPK-1501.
6. Re-adding the code paths deleted here (the uniform instance window, `draw_capacity`, the `object_storage`
   switch) and testing them on a WebGL2-only device.

Until all of that exists, desktop is the target and the gate stays desktop-only.

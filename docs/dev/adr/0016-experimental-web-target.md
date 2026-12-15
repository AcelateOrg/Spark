# ADR 0016: experimental WebGPU web export

Status: accepted, experimental. This ADR supersedes the "no web export" part of
[ADR 0011](0011-desktop-only-render-target.md) for one target only: a browser page with WebGPU. Spark still ships to
desktop; the web export exists to test the engine in a browser, not as a supported release channel.

## Context

ADR 0011 refused a web target because the 3D pass binds storage buffers that WebGL 2 does not grant, and because
wgpu's browser path cannot block on adapter and device creation. Both objections are about *WebGL 2*, not about the
browser: a browser WebGPU implementation grants the storage buffers the desktop path already requires, and wgpu's
`webgpu` backend is asynchronous by design.

The engine also has assumptions that only hold on a desktop:

- `std::fs` reads every asset (`.luau`, textures, sounds, models, `game.toml`) through `spark_core::vfs`.
- `spark-script` starts threads for asset decoding; a browser has no threads.
- `spark-window` creates a winit window and a surface from a native handle; on the web the surface comes from a canvas.
- Kira opens an audio device through `cpal`; the browser exposes Web Audio instead.

## Decision

- **Path: `wasm32-unknown-unknown` + wgpu's WebGPU backend.** Not Emscripten's `wasm32-unknown-emscripten` target:
  wgpu there is a GLES/WebGL 2 backend only (storage buffers are refused with `SPK-1501`), so the game would not draw.
  Luau is still C++, so it is compiled by Emscripten's clang into the *same* `wasm32-unknown-unknown` module and
  linked with Emscripten's `libc`/`libc++` sysroot objects for wasm; the module is not an Emscripten program.
  - `CC/CXX/AR_wasm32_unknown_unknown` point at `em++`/`emar`, `CRATE_CC_NO_DEFAULTS=1` keeps the `cc` crate from
    adding native flags, `CXXSTDLIB_wasm32_unknown_unknown=c++-legacyexcept`, and the link line adds
    `-Lnative=<emsdk>/cache/sysroot/lib/wasm32-emscripten -lstatic=c -lstatic=c++abi-legacyexcept
    -lstatic=unwind-legacyexcept`. `-C link-arg=--initial-memory=268435456` reserves 256 MiB up front (see below).
- **One allocator for Rust and Luau.** `spark-web` implements the C allocator (`malloc`, `calloc`, `realloc`, `free`,
  `malloc_usable_size`, `posix_memalign`, `memalign`, `aligned_alloc`, the `__libc_*` aliases) over Rust's
  `std::alloc`, with a 16-byte header per block so `free` can rebuild the layout. Both sides then share Rust's wasm
  allocator. Linking Emscripten's `libdlmalloc` and calling it from Rust hung on the second allocation of a module this
  size; the shims also answer the handful of Emscripten runtime calls Luau's libc refers to (`_abort_js`,
  `emscripten_get_now`, `emscripten_date_now`, `__wasi_clock_time_get`, `__wasi_fd_write`, `emscripten_resize_heap`,
  `_gmtime_js`, `_localtime_js`, `_tzset_js`).
- **Global constructors run exactly once.** `wasm-ld` classifies a module as "command-style" when no exported function
  reaches `__wasm_call_ctors`, and then prepends a call to it to *every* export. Luau registers its fast flags from
  global constructors and that registration is not idempotent: the second call turns the registry into a cycle and the
  next `strcmp` spins forever. The runner exports `spark_web_begin` (an `AtomicBool` guard over `__wasm_call_ctors`),
  which the JS bootstrap calls right after `init()`. That marks the module reactor-style, so the linker stops injecting
  the call. `spark_web_begin` is the wasm-bindgen-visible wrapper.
- **Async GPU bring-up on the web.** `spark-render` gains `request_adapter_async` / `request_device_async`, and
  `Renderer::new_web` awaits both and configures the canvas surface itself. Error scopes resolve asynchronously in a
  browser, so `gpu_util::scope_error` returns `None` there; a rejected shader reaches the device's uncaptured-error
  callback instead. Desktop keeps the blocking wrappers (`request_adapter`, `request_device`,
  `Renderer::new_windowed`, `new_headless`, `recover`) behind `cfg(not(target_arch = "wasm32"))`. The event loop is
  started with winit's web extension `spawn_app` (which returns) instead of `run_app` (which is typed `!` and breaks
  out by throwing a JS exception), and the canvas is created with `with_append(true)` so winit inserts it into the page.
- **Assets over HTTP, into the VFS.** There is no filesystem in the page. `spark_core::vfs` gains a web overlay
  (`web_add_file`, `web_file_count`, `from_web`, `web_contains`): `read`, `is_file` and the other queries consult it,
  keyed like the rest of the VFS. `spark build --web` writes `files.json`; the bootstrap fetches each file and calls
  `spark_web_add_file(name, bytes)` before `spark_web_start`. Decoding is synchronous there: the web `spark-script`
  stand-ins run `jobs.fetch`-shaped work inline.
- **Audio through Web Audio.** Kira is built with its Web Audio backend for `wasm32`; a browser starts audio only
  after a click or a key press, and a missing device is a warning, not an error.
- **`spark build --web` compiles in place.** The command is part of `spark-cli`: it runs `cargo rustc -p spark-web
  --target wasm32-unknown-unknown`, then `wasm-bindgen --target web`, then copies the game (minus the usual build
  skips) and writes `index.html`, `bootstrap.js` and `files.json` into `dist/<Name>-web`. It needs
  a source checkout, an Emscripten SDK (`SPARK_EMSDK` / `EMSDK` / `~/.spark-agents/emsdk`) and wasm-bindgen 0.2.129
  (`SPARK_WASM_BINDGEN` / PATH / `target/tmp/wbg`); a missing piece fails before anything is written with a code and
  the paths it tried (`SPK-1406` sources, `SPK-1407` Emscripten, `SPK-1408` wasm-bindgen).
- **No `net.*`.** The browser cannot open raw sockets; the web build refuses `net.host`/`net.connect` with the coded
  error instead of pretending to work. `jobs.fetch`, `storage.*`, native dialogs, threads, hot reload and GPU device
  recovery are likewise unavailable; the runner logs the reason where it can.
- **The desktop gate stays desktop-only.** No wasm job joins `tools/verify.py`; the web build has its own headless
  Chrome check, documented in the "Web (experimental)" section of `docs/SPARK_API.md`.

## Consequences

- The 3D scene draws in Chrome with WebGPU and needs at least three storage buffers per shader stage, exactly like the
  desktop path. A browser without WebGPU shows the bootstrap's message on the page instead of a blank canvas; a WebGPU
  device that cannot grant the storage buffers fails with `SPK-1501`, the same refusal as the desktop.
- The wasm module is about 32 MB (debug). `--initial-memory=268435456` is not a memory *limit*: it reserves 256 MiB so
  the heap does not grow from a tiny page during startup, which some V8 versions stall on for a module this size.
- Memory growth beyond the initial reservation still reloads nothing: the browser aborts the module when it cannot
  grow. This is a known limitation of the experimental target, not a desktop regression.
- `spark build` (desktop) and the editor are untouched; every web-only code path sits behind
  `cfg(target_arch = "wasm32")` or in `crates/spark-web`, which the desktop workspace does not link.
- The web target is not a release promise: no assets, audio formats, gamepads or device recovery matrix is tested
  beyond `tests/fixtures/games/beginner/01-hello` and the headless Chrome check.

## What would make it a supported target

1. A browser CI job on a WebGPU-enabled headless Chrome, with images compared to the desktop goldens.
2. Threads (`SharedArrayBuffer`) for the async asset decoders, or a fully single-threaded decode path measured on a
   large game.
3. Web Audio format and device coverage, plus a resume-on-input test.
4. `storage.*` over IndexedDB, and a decision on `net.*` (WebTransport/WebSocket) that keeps the desktop API.
5. A device-loss story that does not reload the page, and a re-check of the 256 MiB buffer ceiling with real assets.

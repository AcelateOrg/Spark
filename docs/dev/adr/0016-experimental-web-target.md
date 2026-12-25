# ADR 0016: games in the browser

Status: accepted for 1.0.2 (it began as an experiment). This ADR supersedes the "no web export" part of
[ADR 0011](0011-desktop-only-render-target.md) for one target: a browser page with WebGPU.

## Context

ADR 0011 refused a web target because the 3D pass binds storage buffers that WebGL 2 does not have, and because wgpu
cannot block on the creation of a device in a browser. WebGPU has the storage buffers, and it is in Chrome, Edge, Safari
and Firefox. The rest is what a browser does not have: `std::fs`, `std::thread`, `std::time`, sockets, and a native
window.

## Decision

**One engine, not a second one.** The browser runs the same crates. What a browser does differently is behind one
interface per subject, and the code above it does not know where it runs:

| Subject | Interface | Browser |
| --- | --- | --- |
| Files of the game | `spark_core::vfs` | the page fetches them before the start (`web_add_file`) |
| Files of the player | `file_tx`, `vfs`, `paths` | `spark_types::web_disk`: in memory, every change handed to the page, which keeps it in IndexedDB |
| Time | `spark_core::clock` | `web-time` |
| Work in the background | `spark_core::tasks`, `spark-script` `loading` | done when it is asked for, on the only thread |
| `http` | `http_wire.rs` | `http_wire_web.rs`: `fetch` and the browser's `WebSocket` |
| Transport of `net` | `spark_net::transport::Transport` | `spark_net::web`: WebSocket, joined to UDP on the host by `web::Both` |
| `dialogs`, `storage`, `clipboard` | `application_desktop.rs` | `application_web.rs`, `spark-web/src/page.rs` |
| Microphone | `spark_core::audio::microphone::Microphone` | `capture_web.rs`: `getUserMedia` |
| Gamepads, pointer | `spark-window` | `gamepad_web.rs`, `pointer.rs` (shared) |
| Shaders | `gpu_util::wgsl` | the same sources, with the browser's stricter analysis of derivatives off |

New code for the browser goes behind such an interface. A `cfg(target_arch = "wasm32")` in the middle of engine logic is
a sign that one is missing.

- **Path: `wasm32-unknown-unknown` with wgpu's WebGPU backend.** `wasm32-unknown-emscripten` has only WebGL 2 in wgpu.
  Luau is C++, so Emscripten's clang compiles it into the *same* module, linked with Emscripten's `libc`/`libc++`
  archives for wasm; the module is not an Emscripten program. Luau's native code generator is left out: a page cannot
  make machine code.
- **One allocator for Rust and Luau.** `spark-web` implements the C allocator over Rust's `std::alloc`, with a header per
  block so `free` can rebuild the layout. Emscripten's `dlmalloc` next to Rust's allocator hung on a module of this size.
  The same file answers the few Emscripten calls Luau's libc makes (clocks, `localtime`, output).
- **Global constructors run exactly once.** `wasm-ld` prepends `__wasm_call_ctors` to every export of a module that does
  not call it itself. Luau's flag registry is built by such constructors and a second run turns its list into a cycle.
  `spark_web_begin` calls them once, which also stops the linker from doing it.
- **Asynchronous start.** `Renderer::new_web` awaits the adapter and the device. A shader error reaches the uncaptured
  error callback, which logs every distinct one once.
- **The engine is shipped, not compiled by the user.** A release has a `web` folder next to the program with
  `spark_web.js`, `spark_web_bg.wasm.gz` and `engine.json` (version and revision, compared before use). A build from
  sources compiles the folder's content on demand: `cargo rustc -p spark-web --profile web`, `wasm-bindgen`, `wasm-opt`.
  The module is stored compressed and unpacked by the page, because many sites serve `.wasm` as it is.
- **A page cannot be the host of a network game.** It has no listening sockets. The host listens on TCP for browsers when
  the game asks for it (`web = true`), next to UDP for the others. WebTransport would lose no time on lost packets, but
  needs a certificate on every host and is not in every browser.

## Consequences

- A browser without WebGPU shows why on the page. A device without enough storage buffers fails with `SPK-1501`, the same
  refusal as on the desktop.
- Everything is loaded before the start and nothing runs in parallel, so a large game starts slower than on the desktop
  and loading during the game costs frame time. Threads in a page need headers from the server (`COOP`/`COEP`) that game
  sites do not always send; that is a decision of its own.
- The page has 256 MB of memory at the start and grows up to the 4 GB of a 32-bit module.
- A lost graphics device is not brought back: the page asks for a reload.
- `spark web` serves an export on 127.0.0.1 only, for trying it out. It is not a server for players.

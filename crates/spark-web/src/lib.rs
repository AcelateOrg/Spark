//! Experimental browser runner for Spark.
//!
//! `spark build --web` compiles this crate to `wasm32-unknown-unknown`, generates the JS bindings with
//! `wasm-bindgen` and writes a folder that serves the game over plain HTTP. The page fetches every game file into
//! [`spark_core::vfs`] before calling [`spark_web_start`], because the web target has no filesystem: all reads go
//! through the in-memory overlay.
//!
//! What works: the full WebGPU render path (WebGPU grants the storage buffers the 3D pass needs), Luau scripts,
//! winit keyboard/mouse input, physics, kira audio through Web Audio. What does not: `net.*`, `jobs.fetch`,
//! `storage.*`, native dialogs, threads, hot reload and GPU device recovery (reload the page instead).
#![cfg(target_arch = "wasm32")]
#![allow(unsafe_code)] // FFI: the shared C heap and the Emscripten libc shims below.

use std::alloc::Layout;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use spark_core::clock::Instant;
use spark_core::{Game, World, run_frame};
use spark_render::Renderer;
use spark_script::ScriptGame;
use spark_window::winit;
use wasm_bindgen::prelude::*;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::web::{WindowAttributesExtWebSys, WindowExtWebSys};
use winit::window::{Window, WindowId};

/// Virtual folder the fetched game files live in. It must match [`spark_core::vfs::web_add_file`]'s root.
const GAME_ROOT: &str = "/game";

// ---------------------------------------------------------------------------------------------------------------
// Global constructors, exactly once.
//
// `wasm-ld` treats a module as "command-style" when no *exported* function reaches `__wasm_call_ctors`, and then
// injects a call to it at the top of **every** export. Luau registers its fast flags from global constructors and
// that registration is not idempotent: running it twice turns the registry into a cycle and the next `strcmp`
// spins forever. Calling the constructors ourselves from an exported entry point marks the module as reactor-style,
// so the linker stops injecting the call and the constructors run exactly once.

unsafe extern "C" {
    /// Linker-provided: calls every C/C++ global constructor (`.init_array`), including Luau's flag registry.
    fn __wasm_call_ctors();
}

/// Runs the C/C++ global constructors exactly once, right after the page instantiates the module.
///
/// `wasm-ld` classifies a module as "command-style" when no *exported* function reaches `__wasm_call_ctors`, and
/// then prepends a call to it to **every** export. Luau's fast-flag registration prepends to a linked list and is
/// not idempotent, so the second export invocation built a cycle and `strcmp` spun forever. Exporting this call
/// makes the module reactor-style (no prepended calls anywhere) so the page can run the constructors once.
#[unsafe(no_mangle)]
pub extern "C" fn spark_web_init() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static INIT: AtomicBool = AtomicBool::new(false);
    if INIT.swap(true, Ordering::Relaxed) {
        return;
    }
    unsafe { __wasm_call_ctors() };
}

// ---------------------------------------------------------------------------------------------------------------
// One heap for Rust and Luau.
//
// Luau is C++ and allocates with `malloc`/`realloc`/`free`. Rust and Luau objects cross the mlua boundary in both
// directions, so both sides must share one allocator: the functions below are the C allocator, implemented over
// Rust's `std::alloc` (the wasm `dlmalloc` crate, which grows the linear memory itself). Linking Emscripten's
// `libdlmalloc` instead and calling it from Rust hangs on the second allocation of a module this size, so the
// translation happens in this direction. Each block keeps a header C has no room for: the raw pointer and the size
// the block was allocated with, so `free` can rebuild the exact [`Layout`].

/// Bytes reserved in front of every C block. The payload stays 16-byte aligned, as C's `max_align_t` requires.
const HEADER: usize = 16;

fn layout_of(alloc: usize) -> Layout {
    unsafe { Layout::from_size_align_unchecked(alloc.max(HEADER), HEADER) }
}

/// Writes the header of a block and returns its payload.
unsafe fn with_header(raw: *mut u8, alloc: usize) -> *mut u8 {
    unsafe {
        (raw as *mut usize).write(raw as usize);
        (raw as *mut usize).add(1).write(alloc);
        raw.add(HEADER)
    }
}

/// The raw pointer and allocation size of a payload made by this module.
unsafe fn header_of(ptr: *mut u8) -> (*mut u8, usize) {
    unsafe {
        let raw = (ptr.sub(HEADER) as *const usize).read() as *mut u8;
        let alloc = (ptr.sub(HEADER) as *const usize).add(1).read();
        (raw, alloc)
    }
}

/// `malloc`.
#[unsafe(no_mangle)]
pub extern "C" fn malloc(size: usize) -> *mut u8 {
    let alloc = size.max(1).saturating_add(HEADER);
    unsafe {
        let raw = std::alloc::alloc(layout_of(alloc));
        if raw.is_null() {
            return raw;
        }
        with_header(raw, alloc)
    }
}

/// `calloc`: zeroed `count * size` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn calloc(count: usize, size: usize) -> *mut u8 {
    let Some(total) = count.checked_mul(size) else {
        return std::ptr::null_mut();
    };
    let ptr = malloc(total);
    if !ptr.is_null() {
        unsafe { std::ptr::write_bytes(ptr, 0, total) };
    }
    ptr
}

/// `realloc`: keeps the block contents up to the smaller size.
#[unsafe(no_mangle)]
pub extern "C" fn realloc(ptr: *mut u8, size: usize) -> *mut u8 {
    if ptr.is_null() {
        return malloc(size);
    }
    let alloc = size.max(1).saturating_add(HEADER);
    unsafe {
        let (raw, old) = header_of(ptr);
        let moved = std::alloc::realloc(raw, layout_of(old), alloc);
        if moved.is_null() {
            return moved;
        }
        with_header(moved, alloc)
    }
}

/// `free`.
#[unsafe(no_mangle)]
pub extern "C" fn free(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let (raw, alloc) = header_of(ptr);
        std::alloc::dealloc(raw, layout_of(alloc));
    }
}

/// `malloc_usable_size`: the byte count the block was allocated with (libc++ asks for it in a few places).
#[unsafe(no_mangle)]
pub extern "C" fn malloc_usable_size(ptr: *mut u8) -> usize {
    if ptr.is_null() { 0 } else { unsafe { header_of(ptr).1 } }
}

/// `posix_memalign`: a payload aligned to `align` (a power of two, at least 8).
#[unsafe(no_mangle)]
pub extern "C" fn posix_memalign(out: *mut *mut u8, align: usize, size: usize) -> i32 {
    let align = align.max(HEADER).next_power_of_two();
    let alloc = size.max(1).saturating_add(align).saturating_add(HEADER);
    unsafe {
        let raw = std::alloc::alloc(layout_of(alloc));
        if raw.is_null() {
            return 12; // ENOMEM
        }
        let payload = (raw.add(HEADER) as usize).div_ceil(align) * align;
        let payload = payload as *mut u8;
        // The header sits right before the payload; the raw block may start earlier than `payload - HEADER`.
        (payload.sub(HEADER) as *mut usize).write(raw as usize);
        (payload.sub(HEADER) as *mut usize).add(1).write(alloc);
        out.write(payload);
        0
    }
}

/// `memalign` / `aligned_alloc`: [`posix_memalign`] without the error code.
#[unsafe(no_mangle)]
pub extern "C" fn memalign(align: usize, size: usize) -> *mut u8 {
    let mut out: *mut u8 = std::ptr::null_mut();
    if posix_memalign(&mut out, align, size) == 0 { out } else { std::ptr::null_mut() }
}

#[unsafe(no_mangle)]
pub extern "C" fn aligned_alloc(align: usize, size: usize) -> *mut u8 {
    memalign(align, size)
}

/// `__libc_*`: glibc-style aliases Emscripten's libc calls from a few files.
#[unsafe(no_mangle)]
pub extern "C" fn __libc_malloc(size: usize) -> *mut u8 {
    malloc(size)
}

#[unsafe(no_mangle)]
pub extern "C" fn __libc_calloc(count: usize, size: usize) -> *mut u8 {
    calloc(count, size)
}

#[unsafe(no_mangle)]
pub extern "C" fn __libc_realloc(ptr: *mut u8, size: usize) -> *mut u8 {
    realloc(ptr, size)
}

#[unsafe(no_mangle)]
pub extern "C" fn __libc_free(ptr: *mut u8) {
    free(ptr);
}

// ---------------------------------------------------------------------------------------------------------------
// Emscripten libc shims.
//
// `spark-script` pulls Luau in as an Emscripten-built static library. Its libc refers to a handful of Emscripten
// runtime functions that do not exist on `wasm32-unknown-unknown`; the engine only needs allocation, strings and
// formatting, so the clock/errno calls are answered here instead of linking the Emscripten runtime.

#[unsafe(no_mangle)]
pub extern "C" fn _abort_js() {
    std::process::abort()
}

#[unsafe(no_mangle)]
pub extern "C" fn emscripten_get_now() -> f64 {
    now_ms()
}

#[unsafe(no_mangle)]
pub extern "C" fn emscripten_date_now() -> f64 {
    now_ms()
}

fn now_ms() -> f64 {
    // `performance.now()` (milliseconds since the page loaded) is what Emscripten's clock returns on the web.
    web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

/// `__wasi_clock_time_get`: nanoseconds since the epoch. Only the formatting paths of libc ask for it.
#[unsafe(no_mangle)]
pub extern "C" fn __wasi_clock_time_get(_id: i32, _precision: i64, out: *mut u64) -> i32 {
    unsafe { out.write((now_ms() * 1.0e6) as u64) };
    0
}

/// `__wasi_fd_write`: written to the browser console. Luau never writes there; libc's `fprintf` on an error might.
#[unsafe(no_mangle)]
pub extern "C" fn __wasi_fd_write(_fd: i32, iovs: *const u32, iovs_len: usize, written: *mut usize) -> i32 {
    let mut total = 0usize;
    for i in 0..iovs_len {
        let (ptr, len) = unsafe { (*iovs.add(i * 2), *iovs.add(i * 2 + 1)) };
        if len > 0 {
            let text = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
            web_sys::console::log_1(&JsValue::from_str(&String::from_utf8_lossy(text)));
            total += len as usize;
        }
    }
    unsafe { written.write(total) };
    0
}

/// `emscripten_resize_heap`: Emscripten's `sbrk` asks for more linear memory. The Rust allocator grows the memory
/// itself, so this is only a fallback for libc code that still reaches `sbrk`; the `memory.grow` instruction is fine
/// here because the browser runner never grows the heap through this path.
#[unsafe(no_mangle)]
pub extern "C" fn emscripten_resize_heap(requested: usize) -> i32 {
    const PAGE: usize = 65_536;
    let current = core::arch::wasm32::memory_size(0) * PAGE;
    if requested <= current {
        return 1;
    }
    let pages = requested.div_ceil(PAGE) - current / PAGE;
    match core::arch::wasm32::memory_grow(0, pages) {
        usize::MAX => 0,
        _ => 1,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _gmtime_js(_time: i64, _tm: *mut u8) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn _localtime_js(_time: i64, _tm: *mut u8) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn _tzset_js(_a: *mut u8, _b: *mut u8, _c: *mut u8, _d: *mut u8) {}

// ---------------------------------------------------------------------------------------------------------------
// Logging: the browser console.

struct ConsoleLogger;

impl log::Log for ConsoleLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("[{}] {}", record.level(), record.args());
        match record.level() {
            log::Level::Error => web_sys::console::error_1(&JsValue::from_str(&line)),
            log::Level::Warn => web_sys::console::warn_1(&JsValue::from_str(&line)),
            _ => web_sys::console::log_1(&JsValue::from_str(&line)),
        }
    }

    fn flush(&self) {}
}

static LOGGER: ConsoleLogger = ConsoleLogger;

fn install_logger() {
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Info);
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("spark panicked: {info}")));
    }));
}

// ---------------------------------------------------------------------------------------------------------------
// JavaScript entry points.

/// Runs the C/C++ global constructors once. The page calls this immediately after `init()`, before anything else.
#[wasm_bindgen]
pub fn spark_web_begin() {
    spark_web_init();
}

/// Registers one game file (`name` is relative to the game folder: `main.luau`, `assets/hero.png`).
#[wasm_bindgen]
pub fn spark_web_add_file(name: &str, bytes: Vec<u8>) {
    spark_core::vfs::web_add_file(Path::new(GAME_ROOT), name, bytes);
}

/// Number of files the page registered so far (shown in the browser console).
#[wasm_bindgen]
pub fn spark_web_file_count() -> usize {
    spark_core::vfs::web_file_count()
}

/// Starts the game. The page must have registered every game file first, including `entry` (usually `main.luau`).
#[wasm_bindgen]
pub fn spark_web_start(width: u32, height: u32, entry: &str) -> Result<(), JsValue> {
    install_logger();
    let path = Path::new(GAME_ROOT).join(entry);
    if !spark_core::vfs::is_file(&path) {
        return Err(JsValue::from_str(&format!(
            "'{}' was not fetched by the page: spark build --web writes a files.json the bootstrap must load first",
            path.display()
        )));
    }
    let game = ScriptGame::new(path).strict(false).strict_objects(false).hot_reload(false).application_services(false, Vec::new());
    let app = WebApp {
        world: new_world(),
        game: Some(game),
        slot: Rc::default(),
        renderer: None,
        window: None,
        last: Instant::now(),
        failed: None,
        size: (width.max(1), height.max(1)),
    };
    let event_loop = EventLoop::new().map_err(|e| JsValue::from_str(&format!("cannot start the browser event loop: {e}")))?;
    event_loop.set_control_flow(ControlFlow::Poll);
    // `run_app` cannot return on the web: winit starts the requestAnimationFrame loop and throws a control-flow
    // exception to unwind the synchronous call. `spawn_app` starts the same loop and returns, so the page gets a
    // resolved promise and only a loop that really cannot start is an error.
    use winit::platform::web::EventLoopExtWebSys;
    event_loop.spawn_app(app);
    Ok(())
}

fn new_world() -> World {
    let mut world = World::new();
    world.time.fixed_dt = 1.0 / 60.0;
    spark_physics::install(&mut world);
    spark_audio::install(&mut world);
    match spark_audio::KiraBackend::new() {
        Some(audio) => world.audio.set_backend(Box::new(audio)),
        None => log::warn!("no audio device: browsers start audio after a click or a key press"),
    }
    world
}

// ---------------------------------------------------------------------------------------------------------------
// The runner.

type InitSlot = Rc<RefCell<Option<Result<Renderer, String>>>>;

struct WebApp {
    world: World,
    game: Option<ScriptGame>,
    /// The async GPU bring-up finishes here; the event handler is synchronous, so it polls this slot.
    slot: InitSlot,
    renderer: Option<Renderer>,
    window: Option<std::sync::Arc<Window>>,
    last: Instant,
    failed: Option<String>,
    size: (u32, u32),
}

impl WebApp {
    fn fail(&mut self, message: String) {
        log::error!("{message}");
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            let _ = document.set_title(&format!("Spark: {message}"));
        }
        self.failed = Some(message);
    }

    fn create_surface(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let (w, h) = self.size;
        let attributes = Window::default_attributes()
            .with_title("Spark")
            .with_inner_size(LogicalSize::new(w, h))
            // winit creates the canvas but does not insert it: without `append`, the game renders off-document.
            .with_append(true);
        let window = std::sync::Arc::new(event_loop.create_window(attributes).map_err(|e| format!("cannot create the canvas: {e}"))?);
        // winit sizes the canvas while it is still detached, and its size setter bails on a detached element. Ask
        // again now that `with_append` inserted it, and give the element the physical backing store the WebGPU
        // surface configures against (the CSS size stays in logical pixels).
        let _ = window.request_inner_size(LogicalSize::new(w, h));
        let scale = window.scale_factor();
        let (pw, ph) = ((f64::from(w) * scale).round().max(1.0) as u32, (f64::from(h) * scale).round().max(1.0) as u32);
        let canvas = window.canvas().ok_or("the browser window has no canvas")?;
        canvas.set_width(pw);
        canvas.set_height(ph);
        let (w, h) = (pw, ph);
        self.world.canvas.set_output_size(w, h);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| format!("cannot create the WebGPU canvas surface: {e}"))?;
        let slot = self.slot.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = Renderer::new_web(instance, surface, w, h).await;
            *slot.borrow_mut() = Some(result);
        });
        self.window = Some(window);
        Ok(())
    }

    fn frame(&mut self) {
        if self.failed.is_some() {
            return;
        }
        // The GPU arrives asynchronously; install it and start the game on the first frame after it is ready.
        if self.renderer.is_none() {
            let ready = self.slot.borrow_mut().take();
            if let Some(result) = ready {
                match result {
                    Ok(renderer) => {
                        log::info!("Spark {} | GPU: {}", spark_core::VERSION, renderer.info());
                        renderer.configure_skinning(&mut self.world);
                        let (w, h) = renderer.size();
                        self.world.canvas.set_output_size(w, h);
                        self.renderer = Some(renderer);
                        if let Some(game) = self.game.as_mut() {
                            log::info!("starting {GAME_ROOT}");
                            game.start(&mut self.world);
                        }
                        self.last = Instant::now();
                    }
                    Err(e) => return self.fail(e),
                }
            }
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let now = Instant::now();
        // A tab that was in the background comes back with a huge delta: clamp it like the desktop frame limiter does.
        let real = (now - self.last).as_secs_f32().min(0.1);
        self.last = now;
        let (w, h) = renderer.size();
        self.world.canvas.set_output_size(w, h);
        if let Some(game) = self.game.as_mut() {
            run_frame(game, &mut self.world, real);
            if let Some(error) = game.error().map(str::to_string) {
                return self.fail(format!("script error: {error}"));
            }
        }
        if let Err(e) = renderer.render(&self.world) {
            self.fail(format!("render: {e}"));
        }
    }
}

impl ApplicationHandler for WebApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() || self.failed.is_some() {
            return;
        }
        if let Err(e) = self.create_surface(event_loop) {
            self.fail(e);
            return;
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if spark_window::handle_input_event(&mut self.world.input, &event) {
            return;
        }
        match event {
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    self.world.canvas.set_output_size(size.width, size.height);
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.resize(size.width, size.height);
                    }
                }
            }
            WindowEvent::RedrawRequested => self.frame(),
            WindowEvent::CloseRequested => event_loop.exit(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.failed.is_some() {
            return;
        }
        // Browsers drive `ControlFlow::Poll` with requestAnimationFrame, so this asks for the next frame.
        event_loop.set_control_flow(ControlFlow::Poll);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

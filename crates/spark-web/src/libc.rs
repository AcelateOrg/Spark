//! The C runtime Luau needs: global constructors, one heap for Rust and C++, and the few system calls of its libc.
#![allow(unsafe_code)]

use std::alloc::Layout;

use wasm_bindgen::prelude::*;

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
    js_sys::Date::now()
}

fn now_ms() -> f64 {
    // `performance.now()` (milliseconds since the page loaded) is what Emscripten's clock returns on the web.
    web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

/// `__wasi_clock_time_get`: nanoseconds, since the epoch for clock 0 (`os.time`) and since the page loaded for others.
#[unsafe(no_mangle)]
pub extern "C" fn __wasi_clock_time_get(id: i32, _precision: i64, out: *mut u64) -> i32 {
    let ms = if id == 0 { js_sys::Date::now() } else { now_ms() };
    unsafe { out.write((ms * 1.0e6) as u64) };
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

/// `struct tm` of musl: nine `int`s, then the offset from UTC in seconds and the name of the zone.
#[repr(C)]
pub struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    gmtoff: i32,
    zone: *const u8,
}

const DAY: f64 = 86_400_000.0;

/// `os.date("!...")`.
#[unsafe(no_mangle)]
pub extern "C" fn _gmtime_js(time: i64, tm: *mut Tm) -> i32 {
    fill(time as f64 * 1000.0, 0.0, tm)
}

/// `os.date`: the time zone of the player.
#[unsafe(no_mangle)]
pub extern "C" fn _localtime_js(time: i64, tm: *mut Tm) -> i32 {
    let ms = time as f64 * 1000.0;
    fill(ms, js_sys::Date::new(&ms.into()).get_timezone_offset(), tm)
}

/// `behind` = minutes the zone is behind UTC, as JavaScript counts it.
fn fill(ms: f64, behind: f64, tm: *mut Tm) -> i32 {
    let there = js_sys::Date::new(&(ms - behind * 60_000.0).into());
    if there.get_time().is_nan() {
        return 61; // EOVERFLOW
    }
    let new_year = js_sys::Date::utc(f64::from(there.get_utc_full_year()), 0.0);
    let value = Tm {
        sec: there.get_utc_seconds() as i32,
        min: there.get_utc_minutes() as i32,
        hour: there.get_utc_hours() as i32,
        mday: there.get_utc_date() as i32,
        mon: there.get_utc_month() as i32,
        year: there.get_utc_full_year() as i32 - 1900,
        wday: there.get_utc_day() as i32,
        yday: ((there.get_time() - new_year) / DAY).floor() as i32,
        isdst: 0,
        gmtoff: (-behind * 60.0) as i32,
        zone: c"".as_ptr().cast(),
    };
    unsafe { tm.write(value) };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn _tzset_js(_a: *mut u8, _b: *mut u8, _c: *mut u8, _d: *mut u8) {}

//! Platform clock.
//!
//! `std::time::Instant::now()` and `std::time::SystemTime::now()` panic on `wasm32-unknown-unknown` with "time not
//! implemented on this platform": the bare wasm target has no clock syscalls. The browser runner still needs
//! monotonic time for frame deltas and script deadlines, so on that target the engine reads `web-time`, which asks
//! the page for `performance.now()` / `Date.now()`. Every other target gets `std::time` back unchanged, so
//! `clock::Instant` *is* `std::time::Instant` on the desktop.

#[cfg(not(target_arch = "wasm32"))]
pub use std::time::{Instant, SystemTime, UNIX_EPOCH};
#[cfg(target_arch = "wasm32")]
pub use web_time::{Instant, SystemTime, UNIX_EPOCH};

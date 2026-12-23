//! The calls into the libraries. What makes them sound:
//!
//! - The functions have the signatures of the C headers (`fmod_studio.h`, `fmod.h` of FMOD 2.02 and 2.03; our own
//!   `sdk/spark_wwise.h`), and only the few whose signature is the same in those releases are here. The version is
//!   checked before anything else is called.
//! - A library is never unloaded, so its functions and what it still runs on its own threads stay valid.
//! - Handles are opaque. The Studio API of FMOD looks every handle up and answers `FMOD_ERR_INVALID_HANDLE` for one that is
//!   gone; the bridge to Wwise takes numbers. So a stale handle is an error and not a crash.
//! - Text goes in with a zero at its end and is copied by the callee; what comes out is copied before the call returns.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::sync::Mutex;

use libloading::Library;

pub(crate) mod studio;
pub(crate) mod wwise;

/// Text for a C function.
pub(crate) fn text(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("{s:?} has a zero in it"))
}

/// Copies a text a library shows; none for a null pointer.
///
/// # Safety
/// `p` is null or points to text with a zero at its end that stays there during the call.
unsafe fn copied(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller promised it.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// Loads a library for good.
fn load(path: &Path) -> Result<&'static Library, String> {
    // SAFETY: this runs the start code of the library. The user put it into the game and allowed it
    // (`spark_core::native::Libraries`).
    let library = unsafe { Library::new(path) }.map_err(|e| {
        let mut why = e.to_string();
        if let Some(cause) = std::error::Error::source(&e) {
            why = format!("{why}: {cause}");
        }
        format!("cannot load '{}': {why}", path.file_name().unwrap_or_default().to_string_lossy())
    })?;
    Ok(Box::leak(Box::new(library)))
}

/// A table of the functions of a library, by the names they have there.
macro_rules! functions {
    ($(#[$note:meta])* $name:ident, $abi:literal { $($field:ident = $symbol:literal: ($($arg:ty),*) $(-> $out:ty)?;)* }) => {
        $(#[$note])*
        #[derive(Clone, Copy)]
        struct $name { $($field: unsafe extern $abi fn($($arg),*) $(-> $out)?,)* }

        impl $name {
            fn find(library: &'static Library) -> Result<Self, String> {
                Ok(Self { $($field: {
                    // SAFETY: the type is that of the function of this name in the header.
                    *unsafe { library.get::<unsafe extern $abi fn($($arg),*) $(-> $out)?>(concat!($symbol, "\0").as_bytes()) }
                        .map_err(|_| concat!("it has no function '", $symbol, "': another version of the library").to_string())?
                },)* })
            }
        }
    };
}
use functions;

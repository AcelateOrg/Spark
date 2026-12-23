//! FMOD Studio and Wwise beside Spark's own sound.
//!
//! Both are licensed products. Nothing of them is in this repository: the user brings the libraries, and they are looked
//! up by name while the game runs. FMOD has a C interface of its own. Wwise has only a C++ one, different in every
//! release, so the user compiles the small bridge in `sdk/` against their copy.
//!
//! Every unsafe line is in `ffi`; [`fmod`] and [`wwise`] turn its calls into a [`Backend`].
#![cfg(not(target_arch = "wasm32"))]
#![deny(unsafe_code, unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

use std::path::Path;

use spark_core::audio::middleware::{Backend, Engine, Settings};

#[allow(unsafe_code)]
mod ffi;
mod fmod;
mod wwise;

/// The bridge to Wwise that the user compiles.
pub const WWISE_HEADER: &str = include_str!("../sdk/spark_wwise.h");
pub const WWISE_SOURCE: &str = include_str!("../sdk/spark_wwise.cpp");

/// What the game adds to its settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct Run<'a> {
    /// No speakers: a run without a window or sound. Everything else works as usual.
    pub silent: bool,
    /// A game somebody plays, not one that is being made.
    pub built: bool,
    /// Folder of the banks when they lie on the disk. What an engine streams it reads from there.
    pub banks: Option<&'a Path>,
}

/// Names of the libraries an engine needs, without what the system adds to them. In the order they are loaded.
pub fn libraries(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Fmod => &["fmod", "fmodstudio"],
        Engine::Wwise => &["spark_wwise"],
    }
}

/// Starts an engine from its libraries in `folder`. The user decided to trust what lies there: a library can do anything
/// the program can.
pub fn open(folder: &Path, settings: &Settings, run: Run<'_>) -> Result<Box<dyn Backend>, String> {
    Ok(match settings.engine {
        Engine::Fmod => Box::new(fmod::Fmod::open(folder, settings, run)?),
        Engine::Wwise => Box::new(wwise::Wwise::open(folder, settings, run)?),
    })
}

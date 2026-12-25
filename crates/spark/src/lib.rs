//! Spark Engine - code-first game engine library. No editor: your game depends on this crate.
//!
//! ```no_run
//! use spark::prelude::*;
//!
//! struct Hello;
//! impl Game for Hello {
//!     fn start(&mut self, world: &mut World) {
//!         let cube = world.add_mesh(MeshData::cube(1.0));
//!         world.spawn(cube, Material::color(Color::ORANGE));
//!     }
//! }
//!
//! fn main() {
//!     App::new("Hello").run(Hello);
//! }
//! ```
//!
//! Conventions: Y-up, right-handed, meters, radians, sRGB colors.
// Unsafe only for the Win32 crash message box (`app::report_fatal`), allowed there.
#![deny(unsafe_code, unsafe_op_in_unsafe_fn)]

mod accessibility;
mod app;
pub mod bench;
mod crash_window;
mod debug_host;
mod devtools;
mod extra_windows;
pub mod input_script;
mod recorder;

pub use app::{App, HELP, RunArgs, THIRD_PARTY_LICENSES, with_sim_state};
pub use crash_window::run_if_asked as show_crash_report;
/// `graphics.debug_view` values (the `spark_core::render` module is shadowed here by the renderer crate).
pub use spark_core::render::DebugView;
pub use spark_core::*;
pub use spark_render::{FrameStats, GpuInfo, Renderer};

/// Source commit embedded by the desktop release gate.
pub const BUILD_REVISION: Option<&str> = option_env!("SPARK_BUILD_REVISION");

/// Is in every program with the engine: `spark build --for` recognizes the player of another system by it.
pub const PLAYER_MARK: &str = concat!("spark-player/", env!("CARGO_PKG_VERSION"), ";");

pub use spark_audio as audio;
pub use spark_physics as physics;
pub use spark_render as render;
pub use spark_script as script;
pub use spark_window as window;

/// Everything a typical game needs: `use spark::prelude::*;`
pub mod prelude {
    pub use crate::App;
    pub use spark_core::{
        Aabb, Assets, Body, Body2d, BodyKind, Camera, Collision, Color, EulerRot, Fog, Game, ImageData, Input, Key, Mat4, Material,
        MeshData, MeshId, MouseButton, Object, ObjectId, PassSize, PlayParams, PostPass, Quat, RayHit, RenderSettings, ReverbPreset,
        ReverbZoneId, Scene, ShaderData, ShaderId, ShaderKind, Shape, Shape2d, SoundId, Sun, TextureFilter, TextureId, Time, VERSION, Vec2,
        Vec3, Vec4, World, vec2, vec3, vec4,
    };
}

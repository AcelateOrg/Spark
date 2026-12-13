//! Spark Engine - Rendering: wgpu backend (DX12 / Vulkan / Metal), custom WGSL shaders, screenshots.
//!
//! The renderer is a *view* of [`World`]: it uploads new assets automatically and draws the scene.
//! Games never touch GPU objects. Force a backend with the `WGPU_BACKEND` env var (`dx12`, `vulkan`, `metal`).
//!
//! Frame = scene pass at the internal resolution (surface shaders) -> 2D canvas "scene" layer -> post
//! passes (game shaders, or a plain upscale) -> 2D canvas "ui" layer -> window/screenshot.
//! The engine has no looks of its own; see `spark_core::shader`.
//!
//! Module map:
//! - `renderer`     - the [`Renderer`] type, window surface, device recovery, frame entry points
//! - `init`         - adapter / device selection, building the long-lived GPU resources
//! - `limits`       - the GPU capability profile (desktop vs limited limits and features) chosen from the adapter
//! - `assets`       - mesh / texture / cubemap upload
//! - `scene`        - 3D pass: culling, batching, shadow passes, main color pass
//! - `occlusion`    - culling phase 2: the previous frame's depth as a Hi-Z pyramid, reduced on the GPU and read back
//! - `lighting`     - light collection, sun and point-light shadow maps
//! - `scene_target` - scene color / depth targets, MSAA, sky pipeline
//! - `ibl`          - the scene sky prefiltered into irradiance / specular cubes and the BRDF LUT
//! - `gi_probes`    - diffuse irradiance probe grid (`graphics.gi_probes`): off-screen light bounce
//! - `probes`       - reflection probes: captures of the scene prefiltered into cube-array layers
//! - `pass_graph`   - the frame's passes as data: order, resources, lifetimes and per-pass timings
//! - `post`         - post chain and the final 2D "ui" layer
//! - `motion`       - temporal object transforms and vertex history for TAA
//! - `clusters`     - clustered lighting: the view-space grid a frame's lights are binned into (ADR 0012)
//! - `canvas`       - 2D canvas drawing
//! - `shaders`      - game / built-in shader modules and pipelines
//! - `capture`      - screenshots and frame readback
//! - `uniforms`, `consts`, `resources`, `stats`, `gpu_util`, `culling` - shared types and helpers
#![forbid(unsafe_code)]

mod assets;
mod canvas;
mod capture;
mod clusters;
mod consts;
mod culling;
mod decals;
mod diagnostics;
mod exposure;
mod gi_probes;
mod gpu_cull;
mod gpu_util;
mod ibl;
mod init;
mod lighting;
mod limits;
mod meshlet_lod;
mod mips;
mod motion;
mod occlusion;
mod particle_compute;
mod pass_graph;
mod post;
mod probes;
mod renderer;
mod residency;
mod resources;
mod scene;
mod scene_target;
mod shaders;
mod skinning;
mod ssgi;
mod ssr;
mod stats;
mod transmission;
mod uniforms;

pub use gi_probes::{bake_gi, bake_gi_room};
pub use limits::GpuProfile;
pub use pass_graph::{ViewGpuSample, ViewProfiler};
pub use renderer::Renderer;
pub use stats::{DiffuseGi, FrameStats, GpuInfo, MeshletStats, ProbeRefresh, SceneResidency};
pub use wgpu;

#[cfg(test)]
pub(crate) mod test_support {
    use crate::Renderer;

    thread_local! {
        static GPU_LOCKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(crate) struct GpuGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for GpuGuard {
        fn drop(&mut self) {
            GPU_LOCKED.with(|f| f.set(false));
        }
    }

    pub(crate) fn gpu_guard() -> GpuGuard {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        GPU_LOCKED.with(|f| f.set(true));
        GpuGuard { _lock: lock }
    }

    pub(crate) fn unavailable(reason: &str) {
        assert!(std::env::var_os("SPARK_REQUIRE_GPU_TESTS").is_none(), "required GPU test unavailable: {reason}");
        eprintln!("skipping GPU test: {reason}");
    }

    pub(crate) fn gpu_renderer(width: u32, height: u32) -> Option<Renderer> {
        debug_assert!(GPU_LOCKED.with(|f| f.get()), "gpu_renderer called without gpu_guard()");
        match Renderer::new_headless(width, height) {
            Ok(renderer) => {
                eprintln!("Spark GPU test initialized");
                Some(renderer)
            }
            Err(error) => {
                unavailable(&error.to_string());
                None
            }
        }
    }
}

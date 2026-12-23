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
//! - `layers`       - see-through surfaces sorted for every pixel
//! - `mirrors`      - the scene seen in flat mirrors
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
mod backdrop;
mod canvas;
mod capture;
mod clouds;
mod clusters;
mod compute;
mod consts;
mod culling;
mod decals;
mod diagnostics;
mod exposure;
mod gi_probes;
mod gpu_cull;
mod gpu_util;
mod hair;
mod hdr;
mod ibl;
mod images;
mod init;
mod instancing;
mod lamp_shadows;
mod layers;
mod lighting;
mod lightmap;
mod limits;
mod meshlet_lod;
mod mips;
mod mirrors;
mod motion;
mod occlusion;
mod outline;
mod particle_compute;
mod pass_graph;
mod post;
mod probes;
mod raytrace;
mod renderer;
mod residency;
mod resolution;
mod resources;
mod scene;
mod scene_target;
mod shaders;
mod skinning;
mod ssgi;
mod ssr;
mod stats;
mod texture_stream;
mod transmission;
mod uniforms;
mod views;
mod virtual_geometry;
mod windows;

pub use gi_probes::{bake_gi, bake_gi_room};
pub use limits::{GpuProfile, shared_device_features};
pub use pass_graph::{ViewGpuSample, ViewProfiler};
pub use renderer::Renderer;
pub use stats::{DiffuseGi, FrameStats, GpuInfo, MeshletStats, ProbeRefresh, SceneResidency, VirtualStats};
pub use wgpu;

//! Which device profile Spark asks an adapter for, and the limits and features that profile implies.
//!
//! Spark targets desktop GPUs and has an experimental WebGPU export. A native GPU must not be opened
//! with the WebGL2 baseline: that pins the uniform binding to 16 KiB, the buffer size to 256 MiB, sampled textures to
//! 16 and bind groups to 4, which caps every later feature. The baseline is only the floor of the limited profile (an
//! adapter that cannot accept the desktop request), and a GL adapter must not be asked for storage buffers or 64 KiB
//! bindings it does not have, because an unsatisfiable request fails device creation. A device is then checked for the
//! storage buffers the 3D pass binds (see `init::check_storage`): one that cannot grant them is refused, not drawn
//! with a fallback. The decision here is made from the adapter that was actually selected (backend, limits and
//! features), never from a compile-time cfg, and the result is pure data so it can be tested without a GPU.

use std::fmt;

/// How much of the GPU Spark asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuProfile {
    /// A native DX12 / Vulkan / Metal adapter: the WebGPU defaults, with the ceilings that matter (uniform and
    /// storage binding sizes, buffer size, sampled textures, bind groups) raised to the adapter's own maxima when
    /// Spark opens the device itself.
    Desktop,
    /// The minimum / limited profile: the conservative WebGL2 baseline, used only when the adapter cannot accept
    /// the desktop request (a GL / ANGLE adapter, or one whose reported limits are below that baseline). It is not a
    /// web target: Spark 1.0 has no web export, and a device that cannot grant the three storage buffers of the
    /// 3D pass (`init::STORAGE_BUFFERS`) is refused by `init::check_storage` whatever profile it was opened with. GPU skinning is still enabled
    /// when the adapter happens to offer storage buffers and compute.
    Downlevel,
}

impl GpuProfile {
    /// The profile an adapter (or an already-open device) belongs to. `limits` is `adapter.limits()` or
    /// `device.limits()`.
    ///
    /// The probe is the WebGL2 baseline itself: an adapter that cannot even accept the conservative request is
    /// downlevel (the limited profile) by definition. That is a limits floor, not a web target. Every other adapter
    /// gets the desktop profile, with its limits clamped to what it reports, so "weaker than the WebGPU defaults"
    /// alone is not a reason to stay downlevel.
    pub fn of(backend: wgpu::Backend, limits: &wgpu::Limits) -> Self {
        // The GL backend is the one path whose adapter report cannot be trusted to mean "native capability"
        // (ANGLE / WebGL2 adapters expose GLES limits); it always gets the conservative profile.
        if backend == wgpu::Backend::Gl || !wgpu::Limits::downlevel_webgl2_defaults().check_limits(limits) {
            Self::Downlevel
        } else {
            Self::Desktop
        }
    }

    /// Short name for logs and `spark diagnose`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Downlevel => "limited",
        }
    }
}

impl fmt::Display for GpuProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The adapter properties the profile decision needs. Plain data, so the selection can be exercised with made-up
/// adapters in unit tests.
#[derive(Clone, Debug)]
pub(crate) struct AdapterCaps {
    pub backend: wgpu::Backend,
    pub features: wgpu::Features,
    pub limits: wgpu::Limits,
}

impl AdapterCaps {
    pub(crate) fn of(adapter: &wgpu::Adapter) -> Self {
        Self { backend: adapter.get_info().backend, features: adapter.features(), limits: adapter.limits() }
    }
}

/// What to pass to `Adapter::request_device`.
#[derive(Clone, Debug)]
pub(crate) struct DeviceRequest {
    pub profile: GpuProfile,
    pub features: wgpu::Features,
    pub limits: wgpu::Limits,
}

/// Features the renderer already relied on: adapter-specific MSAA sample counts on a format (2x / 8x, not only the
/// spec's 1x / 4x) and BC compressed uploads. They are requested on both profiles when supported.
fn base_features() -> wgpu::Features {
    wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES | wgpu::Features::TEXTURE_COMPRESSION_BC
}

/// Features that unlock later renderer work and are free to hold on a capable device: GPU timings (RD-06/28),
/// indirect draws with a first-instance offset (RD-01), layered shadow passes (RD-08/09) and persisted pipeline
/// caches (RD-27). `TIMESTAMP_QUERY` alone can only create and resolve a query set; the inside-encoders flag is what
/// allows `CommandEncoder::write_timestamp` between passes, which is how per-pass timings are measured. Feature flags
/// do not allocate anything, and the intersection in [`select`] keeps them safe.
fn desktop_features() -> wgpu::Features {
    wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
        | wgpu::Features::INDIRECT_FIRST_INSTANCE
        | wgpu::Features::MULTIVIEW
        | wgpu::Features::PIPELINE_CACHE
}

/// The profile, features and limits to open a device with. Nothing here is requested from the adapter unchecked:
/// features are intersected with `caps.features` and every limit is clamped to `caps.limits`, because requesting
/// either beyond the adapter fails device creation.
pub(crate) fn select(caps: &AdapterCaps) -> DeviceRequest {
    request_for(GpuProfile::of(caps.backend, &caps.limits), caps)
}

fn request_for(profile: GpuProfile, caps: &AdapterCaps) -> DeviceRequest {
    let features = match profile {
        GpuProfile::Desktop => (base_features() | desktop_features()) & caps.features,
        GpuProfile::Downlevel => base_features() & caps.features,
    };
    let limits = match profile {
        GpuProfile::Desktop => desktop_limits(&caps.limits),
        GpuProfile::Downlevel => downlevel_limits(&caps.limits),
    };
    DeviceRequest { profile, features, limits }
}

/// The WebGPU defaults with the limits the renderer actually runs into raised to the adapter maxima. Everything
/// else is clamped down to the adapter, which also covers the few limits where an adapter may report less than the
/// WebGPU default. Limits gated by features Spark does not request (immediates, binding arrays, mesh/task shaders,
/// ray tracing) keep their defaults of 0.
fn desktop_limits(adapter: &wgpu::Limits) -> wgpu::Limits {
    let wanted = wgpu::Limits {
        max_texture_dimension_1d: adapter.max_texture_dimension_1d,
        max_texture_dimension_2d: adapter.max_texture_dimension_2d,
        max_texture_dimension_3d: adapter.max_texture_dimension_3d,
        max_texture_array_layers: adapter.max_texture_array_layers,
        max_bind_groups: adapter.max_bind_groups,
        max_bind_groups_plus_vertex_buffers: adapter.max_bind_groups_plus_vertex_buffers,
        max_bindings_per_bind_group: adapter.max_bindings_per_bind_group,
        max_dynamic_uniform_buffers_per_pipeline_layout: adapter.max_dynamic_uniform_buffers_per_pipeline_layout,
        max_dynamic_storage_buffers_per_pipeline_layout: adapter.max_dynamic_storage_buffers_per_pipeline_layout,
        max_sampled_textures_per_shader_stage: adapter.max_sampled_textures_per_shader_stage,
        max_samplers_per_shader_stage: adapter.max_samplers_per_shader_stage,
        max_storage_buffers_per_shader_stage: adapter.max_storage_buffers_per_shader_stage,
        max_storage_textures_per_shader_stage: adapter.max_storage_textures_per_shader_stage,
        max_uniform_buffers_per_shader_stage: adapter.max_uniform_buffers_per_shader_stage,
        max_uniform_buffer_binding_size: adapter.max_uniform_buffer_binding_size,
        max_storage_buffer_binding_size: adapter.max_storage_buffer_binding_size,
        max_vertex_buffers: adapter.max_vertex_buffers,
        max_buffer_size: adapter.max_buffer_size,
        max_vertex_attributes: adapter.max_vertex_attributes,
        max_vertex_buffer_array_stride: adapter.max_vertex_buffer_array_stride,
        max_inter_stage_shader_variables: adapter.max_inter_stage_shader_variables,
        max_color_attachments: adapter.max_color_attachments,
        max_color_attachment_bytes_per_sample: adapter.max_color_attachment_bytes_per_sample,
        max_compute_workgroup_storage_size: adapter.max_compute_workgroup_storage_size,
        max_compute_invocations_per_workgroup: adapter.max_compute_invocations_per_workgroup,
        max_compute_workgroup_size_x: adapter.max_compute_workgroup_size_x,
        max_compute_workgroup_size_y: adapter.max_compute_workgroup_size_y,
        max_compute_workgroup_size_z: adapter.max_compute_workgroup_size_z,
        max_compute_workgroups_per_dimension: adapter.max_compute_workgroups_per_dimension,
        max_buffers_and_acceleration_structures_per_shader_stage: adapter.max_buffers_and_acceleration_structures_per_shader_stage,
        max_multiview_view_count: adapter.max_multiview_view_count,
        ..wgpu::Limits::default()
    };
    wanted.or_worse_values_from(adapter)
}

/// The conservative WebGL2 baseline the limited profile starts from, with the storage-buffer and compute limits
/// raised only when the adapter really offers them (that is what keeps GPU skinning available on a GL adapter with
/// SSBO support).
fn downlevel_limits(adapter: &wgpu::Limits) -> wgpu::Limits {
    let mut limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.clone());
    if adapter.max_storage_buffers_per_shader_stage >= 4
        && adapter.max_compute_invocations_per_workgroup >= 64
        && adapter.max_compute_workgroup_size_x >= 64
    {
        limits.max_storage_buffers_per_shader_stage = 4;
        limits.max_storage_buffer_binding_size = adapter.max_storage_buffer_binding_size.min(128 * 1024 * 1024);
        limits.max_compute_workgroup_size_x = 64;
        limits.max_compute_workgroup_size_y = 1;
        limits.max_compute_workgroup_size_z = 1;
        limits.max_compute_invocations_per_workgroup = 64;
        limits.max_compute_workgroups_per_dimension = adapter.max_compute_workgroups_per_dimension;
    }
    limits.or_worse_values_from(adapter)
}

/// Logs the profile that was chosen and the features it asks for, before the device exists. The limits it actually
/// granted are logged by [`log_limits`] once the device is open.
pub(crate) fn log_request(request: &DeviceRequest) {
    log::info!("GPU profile {}: requesting features [{}]", request.profile, features_list(request.features));
}

/// Logs the limits the device actually granted, at info level: the one line that tells a bug report whether the
/// renderer is running with desktop or limited ceilings.
pub(crate) fn log_limits(profile: GpuProfile, granted: &wgpu::Limits) {
    log::info!(
        "GPU profile {}: uniform binding {} KiB, storage binding {} MiB, buffer {} MiB, \
         sampled textures {}, storage buffers {}, bind groups {}, texture {}x{} x{} layers",
        profile,
        granted.max_uniform_buffer_binding_size / 1024,
        granted.max_storage_buffer_binding_size / (1024 * 1024),
        granted.max_buffer_size / (1024 * 1024),
        granted.max_sampled_textures_per_shader_stage,
        granted.max_storage_buffers_per_shader_stage,
        granted.max_bind_groups,
        granted.max_texture_dimension_1d,
        granted.max_texture_dimension_2d,
        granted.max_texture_array_layers,
    );
}

/// Feature names for the log line (`Features` has no Display and its Debug is not stable enough to read at a
/// glance). Only the flags Spark asks about are listed.
fn features_list(features: wgpu::Features) -> String {
    const KNOWN: &[(wgpu::Features, &str)] = &[
        (wgpu::Features::TIMESTAMP_QUERY, "timestamps"),
        (wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS, "encoder-timestamps"),
        (wgpu::Features::INDIRECT_FIRST_INSTANCE, "indirect-first-instance"),
        (wgpu::Features::MULTIVIEW, "multiview"),
        (wgpu::Features::PIPELINE_CACHE, "pipeline-cache"),
        (wgpu::Features::TEXTURE_COMPRESSION_BC, "bc-textures"),
        (wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES, "adapter-format-features"),
    ];
    let names: Vec<&str> = KNOWN.iter().filter(|(f, _)| features.contains(*f)).map(|(_, name)| *name).collect();
    if names.is_empty() { "none".into() } else { names.join(", ") }
}

// ---------------------------------------------------------------------------------------------------------
// Centralized GPU & render-pipeline budgets/bindings (imported by clusters, gi_probes, ibl, occlusion,
// uniforms, and stats so host-side allocations and WGSL bindings stay in one place).

// --- Clustered forward lighting (clusters.rs) ---
pub(crate) const GRID_X: u32 = 16;
pub(crate) const GRID_Y: u32 = 9;
pub(crate) const GRID_Z: u32 = 24;
pub(crate) const CLUSTER_COUNT: usize = (GRID_X * GRID_Y) as usize * GRID_Z as usize;
pub(crate) const MAX_CLUSTER_LIGHTS: usize = 128;
/// A probe uses one conservative cluster for all six faces. Bound the direct-light work per captured fragment.
pub(crate) const MAX_CAPTURE_LIGHTS: usize = 16;
const _: () = assert!(MAX_CAPTURE_LIGHTS > 0 && MAX_CAPTURE_LIGHTS <= MAX_LIGHTS && MAX_CAPTURE_LIGHTS <= MAX_CLUSTER_LIGHTS);
pub(crate) const HEADER_WORDS: usize = 8;
pub(crate) const RANGE_WORDS: usize = 2;
pub(crate) const INDEX_BASE: usize = HEADER_WORDS + RANGE_WORDS * CLUSTER_COUNT;
pub(crate) const INDEX_WORDS: usize = CLUSTER_COUNT * MAX_CLUSTER_LIGHTS;
pub(crate) const CLUSTER_BUFFER_WORDS: usize = INDEX_BASE + INDEX_WORDS;
pub(crate) const CLUSTER_BUFFER_SIZE: u64 = CLUSTER_BUFFER_WORDS as u64 * 4;

// --- GI probe volume (gi_probes.rs) ---
pub(crate) const PROBE_BUDGET: usize = 64;
pub(crate) const MAX_PROBE_AXIS: usize = spark_core::render::GiVolumes::MAX_AXIS;
pub(crate) const PROBES_BINDING: u32 = 17;
pub(crate) const GI_BOXES_BINDING: u32 = 20;

// --- Image-based lighting (ibl.rs) ---
pub(crate) const IBL_DIFFUSE_SIZE: u32 = 8;
pub(crate) const IBL_SPECULAR_SIZE: u32 = 64;
pub(crate) const IBL_SPECULAR_MIPS: u32 = 7;
pub(crate) const IBL_LIVE_SPECULAR_SIZE: u32 = 32;
pub(crate) const IBL_LIVE_SPECULAR_MIPS: u32 = 6;
pub(crate) const IBL_LUT_SIZE: u32 = 32;

// --- Hi-Z occlusion culling (occlusion.rs) ---
pub(crate) const OCCLUSION_TILE: u32 = 16;
pub(crate) const OCCLUSION_MAX_TILES: u32 = 512;
pub(crate) const OCCLUSION_QUERY_SPAN: u32 = 4;
pub(crate) const OCCLUSION_MARGIN_BASE: f32 = 0.05;
pub(crate) const OCCLUSION_MARGIN_FRACTION: f32 = 0.01;

// --- Scene lights, shadows, and indirect draws (uniforms.rs) ---
pub(crate) const MAX_CASCADES: usize = 4;
pub(crate) const MAX_LIGHTS: usize = spark_core::Light::MAX_VISIBLE;
pub(crate) const LIGHT_BINDING: u32 = 6;
pub(crate) const MAX_SHADOWED: usize = spark_core::Light::MAX_SHADOWED;
pub(crate) const SHADOW_FACES: usize = MAX_SHADOWED * 6;
pub(crate) const LIGHT_SHADOW_NEAR: f32 = 0.05;
pub(crate) const CLUSTER_BINDING: u32 = 10;
pub(crate) const INDIRECT_ARGS_WORDS: usize = 5;
pub(crate) const INDIRECT_ARGS_BYTES: u64 = (INDIRECT_ARGS_WORDS * std::mem::size_of::<u32>()) as u64;

// --- Frame pass timing ring (stats.rs) ---
pub const MAX_PASS_TIMINGS: usize = 32;

#[cfg(test)]
mod tests {
    use super::*;

    fn caps_of(backend: wgpu::Backend, features: wgpu::Features, limits: wgpu::Limits) -> AdapterCaps {
        AdapterCaps { backend, features, limits }
    }

    /// A made-up native adapter: WebGPU defaults plus the values a discrete GPU usually reports.
    fn desktop_adapter(backend: wgpu::Backend) -> AdapterCaps {
        let limits = wgpu::Limits {
            max_uniform_buffer_binding_size: 256 * 1024,
            max_storage_buffer_binding_size: 2 << 30,
            max_buffer_size: 4 << 30,
            max_sampled_textures_per_shader_stage: 1_000_000,
            max_bind_groups: 8,
            max_texture_dimension_2d: 16384,
            max_multiview_view_count: 4,
            ..wgpu::Limits::default()
        };
        caps_of(backend, base_features() | desktop_features(), limits)
    }

    #[test]
    fn desktop_adapters_get_the_desktop_profile() {
        for backend in [wgpu::Backend::Vulkan, wgpu::Backend::Dx12, wgpu::Backend::Metal] {
            let request = select(&desktop_adapter(backend));
            assert_eq!(request.profile, GpuProfile::Desktop, "{backend:?}");
            assert!(request.features.contains(desktop_features()), "{backend:?}");
        }
    }

    #[test]
    fn gl_adapters_stay_on_the_limited_profile() {
        // Even an unusually generous GL adapter keeps the conservative profile: its reported limits are not a
        // trustworthy statement about native capability.
        let request = select(&desktop_adapter(wgpu::Backend::Gl));
        assert_eq!(request.profile, GpuProfile::Downlevel);
        assert_eq!(request.limits.max_uniform_buffer_binding_size, 16 * 1024);
        assert!(!request.features.contains(desktop_features()));
    }

    #[test]
    fn downlevel_native_adapters_take_the_limited_profile() {
        // A Vulkan adapter on a GLES-class device: the backend is native but the adapter cannot accept the WebGL2
        // baseline (8 sampled textures where every other adapter reports at least 16).
        let limits = wgpu::Limits { max_sampled_textures_per_shader_stage: 8, ..wgpu::Limits::downlevel_webgl2_defaults() };
        let request = select(&caps_of(wgpu::Backend::Vulkan, wgpu::Features::empty(), limits));
        assert_eq!(request.profile, GpuProfile::Downlevel);
        assert_eq!(request.limits.max_sampled_textures_per_shader_stage, 8);
        assert_eq!(request.limits.max_uniform_buffer_binding_size, 16 * 1024);
    }

    #[test]
    fn native_adapters_below_the_webgpu_defaults_keep_the_desktop_profile() {
        // Some native drivers (Intel Vulkan) expose fewer inter-stage variables than the WebGPU default of 16. That
        // is not a downlevel adapter: the desktop request just clamps the limit.
        let limits = wgpu::Limits { max_inter_stage_shader_variables: 15, ..wgpu::Limits::default() };
        let request = select(&caps_of(wgpu::Backend::Vulkan, wgpu::Features::empty(), limits));
        assert_eq!(request.profile, GpuProfile::Desktop);
        assert_eq!(request.limits.max_inter_stage_shader_variables, 15);
    }

    #[test]
    fn desktop_limits_raise_the_binding_ceilings() {
        let limits = select(&desktop_adapter(wgpu::Backend::Vulkan)).limits;
        assert_eq!(limits.max_uniform_buffer_binding_size, 256 * 1024);
        assert_eq!(limits.max_storage_buffer_binding_size, 2 << 30);
        assert_eq!(limits.max_buffer_size, 4 << 30);
        assert_eq!(limits.max_bind_groups, 8);
        assert_eq!(limits.max_sampled_textures_per_shader_stage, 1_000_000);
        assert_eq!(limits.max_texture_dimension_2d, 16384);
        // Limits that did not need raising keep the WebGPU default.
        assert_eq!(limits.max_storage_buffers_per_shader_stage, 8);
    }

    #[test]
    fn desktop_limits_never_exceed_the_adapter() {
        // An adapter worse than the WebGL2 baseline (512-byte uniform offsets, where every supported adapter reports
        // at most 256): the profile rule sends it to the downlevel profile, and a forced desktop request still may
        // not exceed what the adapter reports.
        let limits = wgpu::Limits {
            max_texture_dimension_2d: 4096,
            max_bind_groups: 4,
            max_sampled_textures_per_shader_stage: 16,
            min_uniform_buffer_offset_alignment: 512,
            max_compute_workgroup_size_x: 128,
            ..wgpu::Limits::default()
        };
        let caps = caps_of(wgpu::Backend::Dx12, wgpu::Features::empty(), limits);
        assert_eq!(select(&caps).profile, GpuProfile::Downlevel);
        let request = request_for(GpuProfile::Desktop, &caps);
        assert!(request.limits.check_limits(&caps.limits), "{:?}", request.limits);
        assert_eq!(request.limits.max_texture_dimension_2d, 4096);
        assert_eq!(request.limits.min_uniform_buffer_offset_alignment, 512);
        assert_eq!(request.limits.max_compute_workgroup_size_x, 128);
    }

    #[test]
    fn features_are_clamped_to_what_the_adapter_offers() {
        let mut caps = desktop_adapter(wgpu::Backend::Vulkan);
        caps.features = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::PIPELINE_CACHE;
        let request = select(&caps);
        assert_eq!(request.features, caps.features);
        assert!(!request.features.contains(wgpu::Features::MULTIVIEW));

        caps.features = wgpu::Features::empty();
        assert!(select(&caps).features.is_empty());
    }

    #[test]
    fn downlevel_keeps_storage_buffers_when_the_adapter_has_them() {
        // GL with SSBOs and compute: the limited profile's WebGL2 baseline is raised just enough for GPU skinning.
        let limits = wgpu::Limits {
            max_storage_buffers_per_shader_stage: 8,
            max_storage_buffer_binding_size: 128 * 1024 * 1024,
            max_compute_workgroup_storage_size: 16352,
            max_compute_invocations_per_workgroup: 256,
            max_compute_workgroup_size_x: 256,
            max_compute_workgroup_size_y: 256,
            max_compute_workgroup_size_z: 64,
            max_compute_workgroups_per_dimension: 65535,
            ..wgpu::Limits::downlevel_webgl2_defaults()
        };
        let caps = caps_of(wgpu::Backend::Gl, wgpu::Features::empty(), limits);
        let request = select(&caps);
        assert_eq!(request.profile, GpuProfile::Downlevel);
        assert_eq!(request.limits.max_storage_buffers_per_shader_stage, 4);
        assert_eq!(request.limits.max_compute_invocations_per_workgroup, 64);
        assert_eq!(request.limits.max_compute_workgroup_size_y, 1);
        assert_eq!(request.limits.max_uniform_buffer_binding_size, 16 * 1024);
        assert!(request.limits.check_limits(&caps.limits));
    }
}

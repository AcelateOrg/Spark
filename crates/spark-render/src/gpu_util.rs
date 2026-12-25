//! Small wgpu helpers: bind group layouts, buffers, extents.

use std::num::NonZeroU64;

use spark_core::Mat4;

use crate::uniforms::*;

/// Catch validation errors and also failures of a backend shader compiler (e.g. FXC). The latter
/// are Internal errors: a validation-only scope leaves the caller caching an invalid pipeline.
///
/// Desktop resolves it synchronously in [`scope_error`]. The browser resolves error scopes only asynchronously, and
/// dropping the guard would swallow the message, so the web build opens no scope at all: a rejected shader or
/// pipeline surfaces through the device's uncaptured-error callback (`init::watch_device`) instead of replacing it
/// with the default.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn validation_scope(device: &wgpu::Device) -> (wgpu::ErrorScopeGuard, wgpu::ErrorScopeGuard) {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    (validation, internal)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn validation_scope(_device: &wgpu::Device) -> Option<wgpu::ErrorScopeGuard> {
    None
}

/// Closes a scope opened by [`validation_scope`]. Desktop blocks on the result; the web build has no scope and
/// returns `None` (the device callback reports the error).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn scope_error((validation, internal): (wgpu::ErrorScopeGuard, wgpu::ErrorScopeGuard)) -> Option<wgpu::Error> {
    // Both guards must be popped in LIFO order even if the inner scope already returned an error.
    let validation = pollster::block_on(validation.pop());
    let internal = pollster::block_on(internal.pop());
    validation.or(internal)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn scope_error(_scope: Option<wgpu::ErrorScopeGuard>) -> Option<wgpu::Error> {
    None
}

pub(crate) fn bind_group_layout(device: &wgpu::Device, label: &str, entries: &[wgpu::BindGroupLayoutEntry]) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
}

pub(crate) fn uniform_entry(binding: u32, dynamic: bool, size: u64, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: NonZeroU64::new(size),
        },
        count: None,
    }
}

pub(crate) fn texture_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

pub(crate) fn sampler_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }
}

pub(crate) fn uniform_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(crate) fn object_storage(device: &wgpu::Device, label: &'static str, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: capacity as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(crate) fn object_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    objects: &wgpu::Buffer,
    visible: &wgpu::Buffer,
    instances: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("spark objects"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: objects.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: visible.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: instances.as_entire_binding() },
        ],
    })
}

#[allow(clippy::too_many_arguments)] // too many arguments mirror the GPU API: each is a distinct wgpu resource; bundling them into a one-use struct would only move the list
pub(crate) fn frame_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    lights: &wgpu::Buffer,
    clusters: &wgpu::Buffer,
    shadow: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    sky: &wgpu::TextureView,
    sky_sampler: &wgpu::Sampler,
    light_shadow: &wgpu::TextureView,
    ibl_diffuse: &wgpu::TextureView,
    ibl_specular: &wgpu::TextureView,
    ibl_lut: &wgpu::TextureView,
    ssr: (&wgpu::TextureView, &wgpu::TextureView),
    records: &wgpu::Buffer,
    images: &wgpu::TextureView,
    probes: (&wgpu::Buffer, &wgpu::TextureView),
    gi: &wgpu::TextureView,
    transmission: (&wgpu::TextureView, &wgpu::TextureView),
    gi_probes: (&wgpu::TextureView, &wgpu::Buffer),
    mirrors: &wgpu::TextureView,
    cloud_shadow: &wgpu::TextureView,
    lightmap: &wgpu::TextureView,
    layers: Option<&wgpu::Buffer>,
    rays: Option<(&wgpu::Buffer, &wgpu::TextureView)>,
) -> wgpu::BindGroup {
    let mut entries = vec![
        wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(shadow) },
        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(sky) },
        wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(sky_sampler) },
        wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(light_shadow) },
        wgpu::BindGroupEntry { binding: LIGHT_BINDING, resource: lights.as_entire_binding() },
        wgpu::BindGroupEntry { binding: CLUSTER_BINDING, resource: clusters.as_entire_binding() },
        wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(ibl_diffuse) },
        wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(ibl_specular) },
        wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(ibl_lut) },
        wgpu::BindGroupEntry { binding: crate::ssr::SSR_COLOR_BINDING, resource: wgpu::BindingResource::TextureView(ssr.0) },
        wgpu::BindGroupEntry { binding: crate::ssr::SSR_DEPTH_BINDING, resource: wgpu::BindingResource::TextureView(ssr.1) },
        wgpu::BindGroupEntry { binding: RECORDS_BINDING, resource: records.as_entire_binding() },
        wgpu::BindGroupEntry { binding: IMAGES_BINDING, resource: wgpu::BindingResource::TextureView(images) },
        wgpu::BindGroupEntry { binding: crate::probes::PROBE_BUFFER_BINDING, resource: probes.0.as_entire_binding() },
        wgpu::BindGroupEntry { binding: crate::probes::PROBE_CUBE_BINDING, resource: wgpu::BindingResource::TextureView(probes.1) },
        wgpu::BindGroupEntry { binding: crate::ssgi::GI_BINDING, resource: wgpu::BindingResource::TextureView(gi) },
        wgpu::BindGroupEntry {
            binding: crate::transmission::TRANSMISSION_BINDING,
            resource: wgpu::BindingResource::TextureView(transmission.0),
        },
        wgpu::BindGroupEntry {
            binding: crate::transmission::OPAQUE_DEPTH_BINDING,
            resource: wgpu::BindingResource::TextureView(transmission.1),
        },
        wgpu::BindGroupEntry { binding: crate::gi_probes::PROBES_BINDING, resource: wgpu::BindingResource::TextureView(gi_probes.0) },
        wgpu::BindGroupEntry { binding: crate::gi_probes::GI_BOXES_BINDING, resource: gi_probes.1.as_entire_binding() },
        wgpu::BindGroupEntry { binding: crate::mirrors::MIRRORS_BINDING, resource: wgpu::BindingResource::TextureView(mirrors) },
        wgpu::BindGroupEntry { binding: crate::clouds::CLOUD_SHADOW_BINDING, resource: wgpu::BindingResource::TextureView(cloud_shadow) },
        wgpu::BindGroupEntry { binding: crate::lightmap::LIGHTMAP_BINDING, resource: wgpu::BindingResource::TextureView(lightmap) },
    ];
    if let Some(buffer) = layers {
        entries.push(wgpu::BindGroupEntry { binding: crate::layers::LAYERS_BINDING, resource: buffer.as_entire_binding() });
    }
    if let Some((info, image)) = rays {
        entries.push(wgpu::BindGroupEntry { binding: crate::raytrace::INFO_BINDING, resource: info.as_entire_binding() });
        entries.push(wgpu::BindGroupEntry { binding: crate::raytrace::IMAGE_BINDING, resource: wgpu::BindingResource::TextureView(image) });
    }
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("spark frame"), layout, entries: &entries })
}

pub(crate) fn vertex_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark canvas vertices"),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(crate) fn extent(size: (u32, u32)) -> wgpu::Extent3d {
    wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 }
}

pub(crate) fn flag(value: bool) -> f32 {
    if value { 1.0 } else { 0.0 }
}

/// Turns normals like the surface of a scaled object turns: the inverse transpose, but for its length, which no shader
/// relies on. The cross products need no division, so tiny and flattened objects are lit right as well.
pub(crate) fn normal_matrix(model: &Mat4) -> Mat4 {
    let axes = [model.x_axis, model.y_axis, model.z_axis].map(|a| a.truncate());
    let most = axes.iter().map(|a| a.abs().max_element()).fold(0.0, f32::max);
    if !(most > 0.0 && most.is_finite()) {
        return Mat4::IDENTITY;
    }
    let [x, y, z] = axes.map(|a| a / most);
    let side = if x.cross(y).dot(z) < 0.0 { -1.0 } else { 1.0 };
    let normals = [y.cross(z), z.cross(x), x.cross(y)].map(|n| (n * side).extend(0.0));
    Mat4::from_cols(normals[0], normals[1], normals[2], spark_core::Vec4::W)
}

/// A shader module. Browsers refuse what other drivers take: a texture read whose level of detail comes from the
/// neighbour pixels, in a branch that these pixels may not share. The picture is the same as on a computer, where nobody
/// asks; so the check is off, for the shaders of games too.
pub(crate) fn wgsl(device: &wgpu::Device, label: &str, source: impl AsRef<str>) -> wgpu::ShaderModule {
    let source = source.as_ref();
    let source =
        if cfg!(target_arch = "wasm32") { format!("diagnostic(off, derivative_uniformity); {source}").into() } else { source.into() };
    device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source) })
}

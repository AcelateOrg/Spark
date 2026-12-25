//! CPU mirrors of the blocks declared in the WGSL shaders (layout must match).
//!
//! The frame block is a uniform buffer; the per-light array is a storage buffer (group 0, binding 6), so a frame
//! with 256 lights no longer needs 16 KiB of uniform space or a full uniform re-upload when one light moves.

use bytemuck::{Pod, Zeroable};

/// Matches `struct Frame` in spark-core/src/shaders/common.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct FrameUniform {
    pub(crate) view_proj: [[f32; 4]; 4],
    pub(crate) view: [[f32; 4]; 4],
    pub(crate) proj: [[f32; 4]; 4],
    pub(crate) inv_view_proj: [[f32; 4]; 4],
    pub(crate) camera_pos: [f32; 4],
    pub(crate) camera: [f32; 4],
    pub(crate) screen: [f32; 4],
    pub(crate) time: [f32; 4],
    pub(crate) sun_dir: [f32; 4],
    pub(crate) sun_color: [f32; 4],
    pub(crate) ambient: [f32; 4],
    pub(crate) fog_color: [f32; 4],
    pub(crate) fog: [f32; 4],
    /// x = light count (binding 6), y = decals, z = reflection probes, w = local GI volumes (binding 20).
    pub(crate) light_count: [u32; 4],
    pub(crate) shadow_view_proj: [[f32; 4]; 4],
    /// enabled, 1 / map size, normal offset, shadow distance
    pub(crate) shadow: [f32; 4],
    pub(crate) prev_view_proj: [[f32; 4]; 4],
    /// x,y = clip-space translation that turns `prev_view_proj` into the matrix the history image and depth were drawn
    /// with (the difference between last frame's and this frame's TAA jitter). z,w = this frame's jitter.
    pub(crate) history_shift: [f32; 4],
    pub(crate) sky_top: [f32; 4],
    pub(crate) sky_bottom: [f32; 4],
    /// enabled, cubemap blend, lighting strength, cubemap mip count
    pub(crate) sky: [f32; 4],
    /// Lamp shadow maps: enabled, size of a texture footprint (below 1 when the image is upscaled), soft, -
    pub(crate) light_shadow: [f32; 4],
    pub(crate) shadow_cascades: [[[f32; 4]; 4]; MAX_CASCADES],
    pub(crate) shadow_splits: [f32; 4],
    pub(crate) shadow_offsets: [f32; 4],
    pub(crate) shadow_count: [u32; 4],
    /// x = prefiltered specular mip count (0 = no image-based lighting maps), y = SSR strength, z = SSR distance,
    /// w = debug view.
    pub(crate) ibl: [f32; 4],
    /// x = screen-space GI strength (0 until a frame is in the history), y = its ray length (m), z = contact shadow
    /// strength (0 = off), w = contact shadow length (m).
    pub(crate) gi: [f32; 4],
    /// x = height fog falloff per metre (0 = the fog is the same at every height), y = height (m) where it is at full
    /// strength, z/w reserved.
    pub(crate) fog_height: [f32; 4],
    /// xyz = min corner of the irradiance probe grid (m), w = its strength (0 = off).
    pub(crate) probes: [f32; 4],
    /// xyz = number of probes per axis, w = distance between probes (m).
    pub(crate) probes_info: [f32; 4],
    /// The nearest drawn water volume; see `common.wgsl`.
    pub(crate) water_min: [f32; 4],
    pub(crate) water_max: [f32; 4],
    pub(crate) water_color: [f32; 4],
    pub(crate) water_absorb: [f32; 4],
    /// The shadow of the clouds; see `common.wgsl`.
    pub(crate) clouds: [f32; 4],
    pub(crate) clouds_layer: [f32; 4],
}

/// Cascades of the sun shadow map. Must match `shadow_cascades` in `common.wgsl`.
pub(crate) use crate::limits::MAX_CASCADES;

/// Group-0 binding of the per-frame light storage buffer (`array<Light>` in `common.wgsl`).
pub(crate) use crate::limits::LIGHT_BINDING;
pub(crate) use crate::limits::MAX_LIGHTS;
/// Byte size of the light storage buffer: one `Light` per visible slot.
pub(crate) const LIGHTS_BUFFER_SIZE: u64 = (MAX_LIGHTS * std::mem::size_of::<LightUniform>()) as u64;
pub(crate) use crate::limits::IMAGES_BINDING;
/// Near plane of a light's shadow cube, meters.
pub(crate) use crate::limits::LIGHT_SHADOW_NEAR;
/// Most lamps with a shadow map.
pub(crate) use crate::limits::MAX_SHADOWED;
/// Group-0 binding of the lamp face and decal records.
pub(crate) use crate::limits::RECORDS_BINDING;
/// Bytes of the lamp face table; the decal records follow it.
pub(crate) const LAMP_FACE_BYTES: u64 = (crate::limits::MAX_LAMP_FACES * std::mem::size_of::<crate::lamp_shadows::LampFace>()) as u64;
/// Bytes of the whole record buffer.
pub(crate) const RECORDS_BUFFER_SIZE: u64 = LAMP_FACE_BYTES + crate::decals::DECAL_BYTES + crate::decals::FOG_BYTES;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LightUniform {
    /// xyz = world position, w = range.
    pub(crate) position: [f32; 4],
    /// rgb = linear color * intensity, w = 0 for a point, 1 for a spot, 2 for a rectangle.
    pub(crate) color: [f32; 4],
    /// xyz = direction, w = cos(outer half angle).
    pub(crate) direction: [f32; 4],
    /// x = cos(inner half angle), y = first shadow face + 1 (0 = none), z = 1 when the shadow is a cube of six faces.
    pub(crate) params: [f32; 4],
    /// xyz = the light's own X axis (turns cookies, profiles and rectangles), w = half width of a rectangle (m).
    pub(crate) right: [f32; 4],
    /// Render layers, cookie image + 1, profile image + 1, bits of a rectangle's half height (f32).
    pub(crate) extra: [u32; 4],
}

/// Layout entry of the light storage buffer (group 0, binding [`LIGHT_BINDING`]).
///
/// The shader declares `array<Light>` with no length, so the buffer only has to hold one element.
pub(crate) fn light_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: LIGHT_BINDING,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<LightUniform>() as u64),
        },
        count: None,
    }
}

/// Layout entry of the record buffer (group 0, binding [`RECORDS_BINDING`]).
pub(crate) fn records_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: RECORDS_BINDING,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: std::num::NonZeroU64::new(16),
        },
        count: None,
    }
}

/// The record buffer, [`RECORDS_BUFFER_SIZE`] bytes.
pub(crate) fn records_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark records"),
        size: RECORDS_BUFFER_SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Group-0 binding of the cluster grid storage buffer (`array<u32>` in `surface.wgsl`; the layout and the
/// builder are in [`crate::clusters`]). Bindings 0 to 9 of group 0 were taken and all four bind groups of the mesh
/// pipeline are bound, so the third storage buffer lives here instead of in a fifth group.
pub(crate) use crate::limits::CLUSTER_BINDING;

/// Layout entry of the cluster grid (group 0, binding [`CLUSTER_BINDING`]).
///
/// The shader declares `array<u32>` with no length, so the buffer only has to hold one word.
pub(crate) fn cluster_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: CLUSTER_BINDING,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: std::num::NonZeroU64::new(4),
        },
        count: None,
    }
}

/// The cluster grid, [`crate::clusters::CLUSTER_BUFFER_SIZE`] bytes. Uploaded once per frame: its header carries the
/// grid size, so an unwritten buffer would mean "no light anywhere" rather than "no clusters".
pub(crate) fn cluster_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark clusters"),
        size: crate::clusters::CLUSTER_BUFFER_SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The light storage buffer, [`LIGHTS_BUFFER_SIZE`] bytes. Upload the kept lights once per frame.
pub(crate) fn light_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark lights"),
        size: LIGHTS_BUFFER_SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Matches `struct Object` in spark-core/src/shaders/object.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct ObjectUniform {
    pub(crate) model: [[f32; 4]; 4],
    pub(crate) normal_matrix: [[f32; 4]; 4],
    pub(crate) color: [f32; 4],
    pub(crate) data: [f32; 4],
    /// tiling x, tiling y, unlit, pbr
    pub(crate) info: [f32; 4],
    /// Metallic, roughness, has normal map, flags (1 ORM, 2 emissive, 4 BC5, 8 RGB sheen, 16/32 sheen maps, 64 mapped UVs, 128 leaf)
    pub(crate) pbr: [f32; 4],
    /// rgb (linear), alpha cutoff
    pub(crate) emissive: [f32; 4],
    /// clear coat amount, clear coat roughness, sheen amount, sheen roughness
    pub(crate) coat: [f32; 4],
    /// transmission amount, index of refraction, thickness (m), linear sheen red
    pub(crate) glass: [f32; 4],
    /// rgb = per-metre Beer-Lambert absorption of the transmission tint, a = linear sheen green
    pub(crate) glass_tint: [f32; 4],
    /// subsurface amount (0 = none), its mean free path, the thickness light crosses, linear sheen blue
    pub(crate) subsurface: [f32; 4],
    /// rgb of the scattered light (linear), the texture offset packed by [`pack_offset`]
    pub(crate) subsurface_tint: [f32; 4],
    /// terrain layer count (0 = not a terrain chunk), max_height, has splat, has normal atlas
    pub(crate) terrain: [f32; 4],
    /// Depth of the height map (0 = none), anisotropy, its rotation (radians), render layers.
    pub(crate) relief: [f32; 4],
    /// Detail maps: tiling, strength of the color (0 = none), strength of the relief (0 = none), two-channel normal map.
    pub(crate) detail: [f32; 4],
    /// Sway of the wind along x and z per metre of height, its clock, views of an impostor (0 = none).
    pub(crate) extra: [f32; 4],
    /// Thin film: amount (0 = none), thickness in nanometres, index of refraction; picture of a flat mirror + 1 (0 = none) plus 8 x its axis.
    pub(crate) film: [f32; 4],
    /// Baked light: size of its picture as a share of the page (0 = none), page + left edge, upper edge.
    pub(crate) light: [f32; 4],
}

/// A texture offset as two 12-bit parts of a repeat in one exact float (`spark_texture_offset` in surface.wgsl).
pub(crate) fn pack_offset(offset: spark_core::Vec2) -> f32 {
    let part = |v: f32| if v.is_finite() { ((v - v.floor()) * 4096.0).round() % 4096.0 } else { 0.0 };
    part(offset.x) * 4096.0 + part(offset.y)
}

impl ObjectUniform {
    /// Called only for a built-in non-terrain surface. Normals use the top-left 3x3 with
    /// direction.w = 0, leaving seven lanes; a non-terrain draw has another three free.
    /// This keeps the resident stride, object.data, vertex layout and batch key.
    /// A game shader always receives the original matrix and owns Fragment.custom.
    pub(crate) fn set_sheen_uv(&mut self, uv: [spark_core::material::TextureTransform; 2], alternate: bool) {
        if self.terrain[0] != 0.0
            || (!alternate && uv == [spark_core::material::TextureTransform::IDENTITY; 2])
            || !uv.iter().all(|t| t.is_finite())
        {
            return;
        }
        let [color, rough] = uv;
        self.normal_matrix[3] = [color.offset.x, color.offset.y, color.scale.x, color.scale.y];
        self.normal_matrix[0][3] = rough.offset.x;
        self.normal_matrix[1][3] = rough.offset.y;
        self.normal_matrix[2][3] = rough.scale.x;
        self.terrain = [0.0, rough.scale.y, color.rotation, rough.rotation];
        self.pbr[3] += 64.0;
    }
}

/// Matches `struct PassInfo` in spark-core/src/shaders/post.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct PassUniform {
    pub(crate) input_size: [f32; 4],
    pub(crate) output_size: [f32; 4],
    pub(crate) display: [f32; 4],
}

/// Matches `struct CullParams` in spark-render/src/shaders/gpu_cull.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct GpuCullParams {
    pub(crate) view_proj: [[f32; 4]; 4],
    /// xyz camera position, w near plane.
    pub(crate) camera: [f32; 4],
    /// xyz camera forward axis, w far plane.
    pub(crate) forward: [f32; 4],
    /// x scale, y scale (scene size / tile edge), z tiles x, w tiles y.
    pub(crate) grid: [f32; 4],
    /// occlusion on (0 / 1), nearest surface, margin base, margin fraction.
    pub(crate) flags: [f32; 4],
    /// The view-projection that rendered the pyramid (the previous frame's).
    pub(crate) prev_view_proj: [[f32; 4]; 4],
    /// Color record count, batch count, 0, 0.
    pub(crate) counters: [u32; 4],
}

/// Matches `struct CullRecord` in spark-render/src/shaders/gpu_cull.wgsl: the local bounds of one color-pass record,
/// and its batch / flags / object index / draw list address.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct GpuCullRecord {
    pub(crate) min: [f32; 4],
    pub(crate) max: [f32; 4],
    /// Batch, flags (1 = opaque), object slot, then opaque list base or exact blended
    /// destination (u32::MAX for a clipped blended instance).
    pub(crate) info: [u32; 4],
}

/// Bytes of one `DrawIndexedIndirect` argument block.
pub(crate) use crate::limits::INDIRECT_ARGS_BYTES;
/// Words of one `DrawIndexedIndirect` argument block: index count, instance count, first index, base vertex,
/// first instance.
pub(crate) use crate::limits::INDIRECT_ARGS_WORDS;

/// One `DrawIndexedIndirect` argument block, four bytes each.
pub(crate) fn indirect_args(index_count: u32, instance_count: u32, first_instance: u32) -> [u32; INDIRECT_ARGS_WORDS] {
    [index_count, instance_count, 0, 0, first_instance]
}

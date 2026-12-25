//! Formats and limits shared by the whole renderer.

/// Scene depth: float, reversed (near = 1, far = 0, see `Camera::render_projection`).
pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub(crate) const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Normal and ORM maps: numbers, not colors.
pub(crate) const DATA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Scene and intermediate post images when the GPU supports it (see `Renderer::scene_format`).
pub(crate) const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(crate) const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 5] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x4];
pub(crate) const CANVAS_ATTRIBUTES: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Uint32];
/// Glyph atlas: coverage in alpha, not sRGB-encoded.
pub(crate) const GLYPH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub(crate) const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Texels around one 2D shadow light: the polar resolution of its row in the canvas shadow map.
pub(crate) const CANVAS_SHADOW_ANGULAR: u32 = 512;
/// The shadow map has one row per 2D light (`spark_core::canvas::MAX_LIGHTS_2D`); only shadow lights use theirs.
pub(crate) const CANVAS_SHADOW_LIGHTS: u32 = 64;
/// Bytes before the light array in the canvas uniform: transform, ambient and counts, three 16-byte rows.
pub(crate) const CANVAS_HEADER_BYTES: u64 = 48;
/// Bytes of one light record in the canvas uniform buffer: a uniform array element must be 16-byte aligned.
pub(crate) const CANVAS_LIGHT_BYTES: u64 = 64;
/// Smallest falloff exponent a light can use: `pow(0, 0)` is undefined, so a zero falloff becomes a hard edge.
pub(crate) const CANVAS_MIN_FALLOFF: f32 = 0.1;

/// Pipeline variant bits: blend mode (0 opaque, 1 alpha, 2 additive) | double-sided.
pub(crate) const VARIANT_ALPHA: u16 = 1;
pub(crate) const VARIANT_ADDITIVE: u16 = 2;
pub(crate) const VARIANT_DOUBLE_SIDED: u16 = 4;
pub(crate) const VARIANT_WIREFRAME: u16 = 8;
pub(crate) const VARIANT_OVERDRAW: u16 = 16;
/// A second vertex stream for the built-in fabric shader only; no binding changes.
pub(crate) const VARIANT_SHEEN_UVS: u16 = 32;
/// The mesh's second UV set as one more vertex stream.
pub(crate) const VARIANT_UV2: u16 = 64;
/// Maps with coordinates of their own (`SPARK_UV_MAPS` in surface.wgsl).
pub(crate) const VARIANT_UV_MAPS: u16 = 128;
/// Mirrored by its transform: what was counterclockwise is clockwise on screen.
pub(crate) const VARIANT_MIRRORED: u16 = 256;
/// Blended into the layers of a pixel instead of the picture (see `layers.rs`).
pub(crate) const VARIANT_LAYERED: u16 = 512;
/// Baked light; its vertex stream brings the second UV set along.
pub(crate) const VARIANT_LIGHTMAP: u16 = 1024;
/// Reads what rays found for its pixel (see `raytrace`).
pub(crate) const VARIANT_TRACED: u16 = 2048;
/// Draws normal and roughness for the rays to start from.
pub(crate) const VARIANT_TRACE_SURFACE: u16 = 4096;
/// Drawn from the clusters of virtual geometry (see `virtual_geometry.rs`).
pub(crate) const VARIANT_VIRTUAL: u16 = 8192;

pub(crate) fn geometry_variant(view: spark_core::render::DebugView) -> u16 {
    use spark_core::render::DebugView;
    match view {
        DebugView::Wireframe => VARIANT_WIREFRAME,
        DebugView::Overdraw => VARIANT_OVERDRAW,
        _ => 0,
    }
}

/// Pipeline cache key: output format, variant bits, MSAA sample count.
pub(crate) type PipelineKey = (wgpu::TextureFormat, u16, u32);

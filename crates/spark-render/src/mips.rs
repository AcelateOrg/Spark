//! Mip chains made on the GPU: level 0 is uploaded, every smaller level is drawn from the one above it. The frame thread
//! only records a few draws instead of filtering the whole image on the CPU (a large texture used to stall the load).

use crate::consts::{COLOR_FORMAT, DATA_FORMAT, HDR_FORMAT};

/// How four texels become one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MipMode {
    /// Colors (sRGB textures, decoded and encoded by the GPU), weighted by alpha so transparent texels leave no dark fringe.
    Color,
    /// Independent numbers per channel.
    Data,
    /// Tangent-space normals: averaged as vectors and normalized.
    Normal,
}

const SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;

struct Out { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: Out;
    o.pos = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

fn texel(p: vec2<i32>) -> vec4<f32> {
    let d = vec2<i32>(textureDimensions(src));
    return textureLoad(src, clamp(p, vec2<i32>(0), d - vec2<i32>(1)), 0);
}

fn corner(pos: vec4<f32>, k: i32) -> vec4<f32> {
    return texel(vec2<i32>(pos.xy) * 2 + vec2<i32>(k & 1, k >> 1));
}

@fragment
fn fs_color(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    var rgb = vec3<f32>(0.0);
    var a = 0.0;
    var w = 0.0;
    for (var k = 0; k < 4; k++) {
        let t = corner(pos, k);
        let wa = max(t.a, 1e-4);
        rgb += t.rgb * wa;
        a += t.a;
        w += wa;
    }
    return vec4<f32>(rgb / w, a * 0.25);
}

@fragment
fn fs_data(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return (corner(pos, 0) + corner(pos, 1) + corner(pos, 2) + corner(pos, 3)) * 0.25;
}

@fragment
fn fs_normal(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let m = (corner(pos, 0) + corner(pos, 1) + corner(pos, 2) + corner(pos, 3)) * 0.25;
    let v = m.xyz * 2.0 - 1.0;
    var n = vec3<f32>(0.0, 0.0, 1.0);
    if (dot(v, v) > 1e-12) {
        n = normalize(v);
    }
    return vec4<f32>(n * 0.5 + 0.5, m.a);
}
"#;

pub(crate) struct MipGen {
    layout: wgpu::BindGroupLayout,
    color: wgpu::RenderPipeline,
    /// [`MipMode::Color`] of pictures with light above white.
    color_hdr: wgpu::RenderPipeline,
    data: wgpu::RenderPipeline,
    data_srgb: wgpu::RenderPipeline,
    normal: wgpu::RenderPipeline,
    /// [`MipMode::Data`] into the scene image's format (the transmission chain), not the RGBA8 data format of
    /// material maps: a render pipeline's target format must equal the texture it draws into.
    data_scene: wgpu::RenderPipeline,
    scene_format: wgpu::TextureFormat,
}

/// Number of levels of a full chain down to 1x1.
pub(crate) fn mip_levels(width: u32, height: u32) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

impl MipGen {
    /// `scene_format`: the color format of the 3D scene image, for the transmission mip chain.
    pub(crate) fn new(device: &wgpu::Device, scene_format: wgpu::TextureFormat) -> Self {
        let module = crate::gpu_util::wgsl(device, "spark mips", SHADER);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spark mips"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark mips"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("spark mips"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            color: pipeline("fs_color", COLOR_FORMAT),
            color_hdr: pipeline("fs_color", HDR_FORMAT),
            data: pipeline("fs_data", DATA_FORMAT),
            data_srgb: pipeline("fs_data", COLOR_FORMAT),
            normal: pipeline("fs_normal", DATA_FORMAT),
            data_scene: pipeline("fs_data", scene_format),
            scene_format,
            layout,
        }
    }

    /// Fills levels 1.. of every layer of `texture` from its level 0. The texture needs `RENDER_ATTACHMENT` and
    /// `TEXTURE_BINDING`, and the format of `mode` (sRGB color for [`MipMode::Color`], plain RGBA8 for the others,
    /// or sRGB / the scene image format for [`MipMode::Data`]).
    pub(crate) fn generate(&self, device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture, mode: MipMode) {
        if texture.mip_level_count() <= 1 {
            return;
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark mips") });
        self.generate_in(device, &mut encoder, texture, mode);
        queue.submit([encoder.finish()]);
    }

    /// [`Self::generate`] into the caller's encoder, without submitting: the transmission chain is drawn in the
    /// frame's own encoder right after the opaque pass, so its copy and mips stay ordered with the frame.
    pub(crate) fn generate_in(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture, mode: MipMode) {
        let levels = texture.mip_level_count();
        if levels <= 1 {
            return;
        }
        let pipeline = match mode {
            MipMode::Color if texture.format() == HDR_FORMAT => &self.color_hdr,
            MipMode::Color => &self.color,
            MipMode::Data if texture.format() == self.scene_format => &self.data_scene,
            MipMode::Data if texture.format() == COLOR_FORMAT => &self.data_srgb,
            MipMode::Data => &self.data,
            MipMode::Normal => &self.normal,
        };
        for layer in 0..texture.depth_or_array_layers() {
            let view = |level: u32| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("spark mip"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            };
            for level in 1..levels {
                let src = view(level - 1);
                let dst = view(level);
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("spark mip"),
                    layout: &self.layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src) }],
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("spark mip"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &dst,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // mirrors the GPU call: size, format, mode and data are each needed
/// A texture with a full mip chain: level 0 from `pixels` (RGBA8, `layers` images one after the other), the rest drawn
/// by `mips`.
pub(crate) fn texture_with_mips(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mips: &MipGen,
    label: &str,
    (width, height, layers): (u32, u32, u32),
    format: wgpu::TextureFormat,
    mode: MipMode,
    pixels: &[u8],
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: layers },
        mip_level_count: mip_levels(width, height),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // COPY_SRC: levels can be read back (tests, tools).
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: format.block_copy_size(None).map(|b| b * width),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: layers },
    );
    mips.generate(device, queue, &texture, mode);
    texture
}

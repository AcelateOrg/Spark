//! The blurred picture behind translucent panels of the 2D "ui" layer.
//!
//! The first blurred panel of a group stops the UI pass, copies what is on the screen and blurs the copy; the panel
//! then samples it. A picture that cannot be copied (a window surface without `COPY_SRC`) leaves panels unblurred.

use crate::assets::bind_texture;
use crate::gpu_util::*;
use crate::renderer::*;
use crate::resources::GpuTexture;

/// Steps down at the strongest blur.
const MAX_STEPS: usize = 6;
/// Copies of the screen one frame may take; later panels reuse the last one.
pub(crate) const MAX_GRABS: usize = 4;

struct Step {
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// Images of one screen size and format.
struct Images {
    key: (u32, u32, wgpu::TextureFormat, wgpu::TextureFormat),
    copy: wgpu::Texture,
    copy_group: wgpu::BindGroup,
    steps: Vec<Step>,
    /// The half-size result as the canvas samples it.
    result: GpuTexture,
}

pub(crate) struct Backdrop {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    shader: wgpu::ShaderModule,
    pipelines: Option<(wgpu::TextureFormat, wgpu::RenderPipeline, wgpu::RenderPipeline)>,
    images: Option<Images>,
    warned: bool,
}

impl Backdrop {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let layout = bind_group_layout(
            device,
            "spark backdrop",
            &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("spark backdrop"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark backdrop"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/backdrop.wgsl").into()),
        });
        Self { layout, sampler, shader, pipelines: None, images: None, warned: false }
    }

    /// The last blurred picture.
    pub(crate) fn result(&self) -> Option<&GpuTexture> {
        self.images.as_ref().map(|i| &i.result)
    }

    fn pipeline(&self, device: &wgpu::Device, format: wgpu::TextureFormat, entry: &str) -> wgpu::RenderPipeline {
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark backdrop"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spark backdrop"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    fn group(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark backdrop"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }
}

impl Renderer {
    /// Copies `view` (drawn with `format`) and blurs the copy by `radius` real pixels. False when it cannot be copied.
    pub(crate) fn blur_backdrop(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        radius: u8,
    ) -> bool {
        let screen = view.texture();
        if !screen.usage().contains(wgpu::TextureUsages::COPY_SRC) {
            if !std::mem::replace(&mut self.backdrop.warned, true) {
                log::warn!("this window cannot be read back: panels with a blurred background are drawn without the blur");
            }
            return false;
        }
        let (w, h) = (screen.width(), screen.height());
        let key = (w, h, screen.format(), format);
        if self.backdrop.pipelines.as_ref().is_none_or(|p| p.0 != format) {
            let down = self.backdrop.pipeline(&self.device, format, "fs_down");
            let up = self.backdrop.pipeline(&self.device, format, "fs_up");
            self.backdrop.pipelines = Some((format, down, up));
        }
        if self.backdrop.images.as_ref().is_none_or(|i| i.key != key) {
            let make = |label, size: (u32, u32), texture_format, usage, views: &[wgpu::TextureFormat]| {
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent(size),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: texture_format,
                    usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: views,
                })
            };
            let views: &[_] = if format == screen.format() { &[] } else { &[format] };
            let copy = make("spark backdrop copy", (w, h), screen.format(), wgpu::TextureUsages::COPY_DST, views);
            let copy_view = copy.create_view(&wgpu::TextureViewDescriptor { format: Some(format), ..Default::default() });
            let half = |n: usize| ((w >> (n + 1)).max(1), (h >> (n + 1)).max(1));
            let mut textures: Vec<_> =
                (0..MAX_STEPS).map(|n| make("spark backdrop blur", half(n), format, wgpu::TextureUsages::RENDER_ATTACHMENT, &[])).collect();
            let steps = textures
                .iter()
                .map(|t| {
                    let view = t.create_view(&Default::default());
                    Step { group: self.backdrop.group(&self.device, &view), view }
                })
                .collect();
            let result =
                bind_texture(&self.device, &self.texture_layout, &self.texture_samplers, &self.flat_normal, textures.swap_remove(0));
            let copy_group = self.backdrop.group(&self.device, &copy_view);
            self.backdrop.images = Some(Images { key, copy, copy_group, steps, result });
        }
        let (Some(images), Some((_, down, up))) = (&self.backdrop.images, &self.backdrop.pipelines) else { return false };
        encoder.copy_texture_to_texture(screen.as_image_copy(), images.copy.as_image_copy(), extent((w, h)));
        // A radius of 2^n takes n steps; what is left of it widens the taps.
        let radius = f32::from(radius.max(1));
        let steps = (radius.log2().floor() as usize).clamp(1, MAX_STEPS);
        let offset = ((radius / (1 << steps) as f32).clamp(0.5, 2.0) * 256.0) as u32;
        let mut pass = |pipeline: &wgpu::RenderPipeline, from: &wgpu::BindGroup, to: &wgpu::TextureView| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark backdrop blur"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: to,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, from, &[]);
            pass.draw(0..3, offset..offset + 1);
        };
        for n in 0..steps {
            let from = if n == 0 { &images.copy_group } else { &images.steps[n - 1].group };
            pass(down, from, &images.steps[n].view);
        }
        for n in (1..steps).rev() {
            pass(up, &images.steps[n].group, &images.steps[n - 1].view);
        }
        true
    }
}

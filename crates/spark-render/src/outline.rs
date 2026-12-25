//! Lines around objects (`Material::outline_width`). The outlined objects are drawn once more into a mask at the size of
//! the output; two passes find the closest mask pixel of every pixel around them and draw the line over the finished
//! picture, before the 2D "ui" layer. Costs nothing while nothing has an outline.

use bytemuck::{Pod, Zeroable};
use spark_core::Vertex;
use wgpu::util::DeviceExt;

use crate::consts::*;
use crate::gpu_util::*;
use crate::renderer::Renderer;

/// `REACH` in outline.wgsl.
const REACH: f32 = 48.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    model: [[f32; 4]; 4],
    /// Square root of the linear color (more precision in the dark), width as a share of [`REACH`].
    color: [f32; 4],
    through: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OutlineUniform {
    view_proj: [[f32; 4]; 4],
    size: [f32; 4],
}

struct Targets {
    size: (u32, u32),
    mask: wgpu::TextureView,
    steps: wgpu::TextureView,
}

pub(crate) struct Outlines {
    layout: wgpu::BindGroupLayout,
    corner_layout: wgpu::BindGroupLayout,
    module: wgpu::ShaderModule,
    mask: wgpu::RenderPipeline,
    /// The mask from the clusters of virtual geometry, once one of them is outlined.
    clusters: Option<wgpu::RenderPipeline>,
    rows: wgpu::RenderPipeline,
    lines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    targets: Option<Targets>,
}

impl Outlines {
    fn new(device: &wgpu::Device) -> Self {
        let module = crate::gpu_util::wgsl(device, "spark outline", include_str!("shaders/outline.wgsl"));
        let texture = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let plain = wgpu::TextureSampleType::Float { filterable: false };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spark outline"),
            entries: &[uniform(0), texture(1, wgpu::TextureSampleType::Depth), texture(2, plain), texture(3, plain)],
        });
        let corner_layout = device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("spark outline corner"), entries: &[uniform(0)] });
        const POSITION: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
        const INSTANCE: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
            1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4
        ];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &POSITION,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &INSTANCE,
            }),
        ];
        let mask = pipeline(device, &module, &[Some(&layout)], ("mask_vs", "mask_fs"), &buffers, DATA_FORMAT, None);
        let rows = pipeline(device, &module, &[Some(&layout)], ("full_vs", "rows_fs"), &[], DATA_FORMAT, None);
        Self { layout, corner_layout, module, mask, clusters: None, rows, lines: Vec::new(), targets: None }
    }

    fn line(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> usize {
        self.lines.iter().position(|(f, _)| *f == format).unwrap_or_else(|| {
            let made = pipeline(
                device,
                &self.module,
                &[Some(&self.layout), Some(&self.corner_layout)],
                ("full_vs", "line_fs"),
                &[],
                format,
                Some(wgpu::BlendState::ALPHA_BLENDING),
            );
            self.lines.push((format, made));
            self.lines.len() - 1
        })
    }
}

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    entries: (&str, &str),
    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("spark outline"),
        bind_group_layouts: layouts,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spark outline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module, entry_point: Some(entries.0), compilation_options: Default::default(), buffers },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entries.1),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Color and width of the line around an object as the mask keeps them; w = 0 without one.
pub(crate) fn mask_color(c: &crate::resources::Candidate, pixel: f32) -> [f32; 4] {
    let [r, g, b, width] = c.outline;
    if width <= 0.0 {
        return [0.0; 4];
    }
    [r.max(0.0).sqrt(), g.max(0.0).sqrt(), b.max(0.0).sqrt(), ((width * pixel).max(1.0) / REACH).min(1.0)]
}

impl Renderer {
    /// Whether a visible object of this frame has an outline.
    pub(crate) fn has_outlines(&self) -> bool {
        self.candidates.iter().any(|c| c.in_view && c.outline[3] > 0.0)
    }

    /// Draws the outlines of this frame's objects over the finished picture in `output`.
    pub(crate) fn draw_outlines(&mut self, encoder: &mut wgpu::CommandEncoder, output: &wgpu::TextureView, format: wgpu::TextureFormat) {
        if !self.has_outlines() {
            return;
        }
        let Some(depth) = self.scene_target.as_ref().map(|t| t.depth_view.clone()) else { return };
        let size = (self.width, self.height);
        let mut tool = self.outlines.take().unwrap_or_else(|| Outlines::new(&self.device));
        if tool.targets.as_ref().is_none_or(|t| t.size != size) {
            let make = |label| {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent(size),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DATA_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                texture.create_view(&Default::default())
            };
            tool.targets = Some(Targets { size, mask: make("spark outline mask"), steps: make("spark outline steps") });
        }
        if tool.clusters.is_none()
            && self.has_virtual_outlines()
            && let Some(group) = self.virtual_group_layout()
        {
            let module = crate::gpu_util::wgsl(&self.device, "spark outline of clusters", crate::virtual_geometry::outline_source());
            let layouts = [Some(&tool.layout), None, Some(group)];
            tool.clusters = Some(pipeline(&self.device, &module, &layouts, ("virtual_mask_vs", "mask_fs"), &[], DATA_FORMAT, None));
        }
        // One run of instances per batch that has outlined objects.
        let pixel = size.1 as f32 / 1080.0;
        let mut instances: Vec<Instance> = Vec::new();
        let mut runs = Vec::new();
        for (index, batch) in self.batches.iter().enumerate() {
            let start = instances.len() as u32;
            for slot in batch.first..batch.first + batch.count {
                let c = &self.candidates[self.order[slot as usize] as usize];
                if !c.in_view || c.outline[3] <= 0.0 {
                    continue;
                }
                instances.push(Instance {
                    model: c.uniform.model,
                    color: mask_color(c, pixel),
                    through: [flag(c.outline_through), 0.0, 0.0, 0.0],
                });
            }
            if instances.len() as u32 > start {
                runs.push((index, start..instances.len() as u32));
            }
        }
        let buffer = |label, contents: &[u8], usage| {
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
        };
        let models = buffer("spark outlined objects", bytemuck::cast_slice(&instances), wgpu::BufferUsages::VERTEX);
        let uniform = OutlineUniform {
            view_proj: self.plain_view_proj.to_cols_array_2d(),
            // An orthographic depth is linear: a share of it means nothing there.
            size: [size.0 as f32, size.1 as f32, if self.plain_ortho { 0.0 } else { 0.02 }, if self.plain_ortho { 5e-4 } else { 1e-6 }],
        };
        let uniform = buffer("spark outline", bytemuck::bytes_of(&uniform), wgpu::BufferUsages::UNIFORM);
        let region = self.shot.region.unwrap_or([0, 0, size.0, size.1]);
        let corner = buffer(
            "spark outline corner",
            bytemuck::cast_slice(&[region[0] as f32, region[1] as f32, 0.0, 0.0]),
            wgpu::BufferUsages::UNIFORM,
        );
        let line = tool.line(&self.device, format);
        let Some(targets) = &tool.targets else { return };
        let group = |mask: &wgpu::TextureView, steps: &wgpu::TextureView| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark outline"),
                layout: &tool.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&depth) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(mask) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(steps) },
                ],
            })
        };
        let corner_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark outline corner"),
            layout: &tool.corner_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: corner.as_entire_binding() }],
        });
        // A pass never reads what it writes: the two images it does not need yet are a plain white one.
        let (none, white) = (&self.white.view, &self.white.view);
        for (target, groups) in [
            (&targets.mask, group(none, white)),
            (&targets.steps, group(&targets.mask, white)),
            (output, group(&targets.mask, &targets.steps)),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (target, group))| (target, (i, group)))
        {
            let (step, group) = groups;
            let load = if step == 2 { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark outline"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &group, &[]);
            match step {
                0 => {
                    if !runs.is_empty() {
                        pass.set_pipeline(&tool.mask);
                        pass.set_vertex_buffer(1, models.slice(..));
                    }
                    for (index, run) in &runs {
                        let batch = &self.batches[*index];
                        let Some(mesh) = self.meshes.get(batch.mesh).and_then(|m| m.as_ref()) else { continue };
                        let Some((_, vertices)) = crate::motion::vertex_source(self, batch) else { continue };
                        pass.set_vertex_buffer(0, vertices.slice(..));
                        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..mesh.index_count, 0, run.clone());
                    }
                    if let Some(clusters) = &tool.clusters {
                        self.draw_virtual_outlines(&mut pass, clusters);
                    }
                }
                1 => {
                    pass.set_pipeline(&tool.rows);
                    pass.draw(0..3, 0..1);
                }
                _ => {
                    pass.set_pipeline(&tool.lines[line].1);
                    pass.set_bind_group(1, &corner_group, &[]);
                    let [x, y, w, h] = region.map(|v| v as f32);
                    pass.set_viewport(x, y, w, h, 0.0, 1.0);
                    pass.draw(0..3, 0..1);
                }
            }
        }
        self.outlines = Some(tool);
    }
}

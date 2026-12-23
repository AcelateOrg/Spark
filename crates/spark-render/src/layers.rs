//! See-through surfaces in the right order for every pixel (`graphics.transparent_layers`).
//!
//! Sorting whole objects cannot order surfaces that cross, lie inside each other or belong to one mesh. With layers on,
//! blended surfaces do not go to the picture: each fragment is put into a list of its pixel, and a pass over the
//! screen then sorts every list by depth and lays the result over the opaque scene.
//!
//! One buffer holds a small head, the last layer of every pixel and the layers themselves. When it is full, further
//! fragments are blended the usual way, so a scene that needs more than it was given looks as it does without layers.

/// Group-0 binding of the layers.
pub(crate) const LAYERS_BINDING: u32 = 23;
/// Bytes of one layer: depth, two halves of the color, the layer before.
const LAYER_BYTES: u64 = 16;
/// The largest buffer the layers may take, bytes.
const MAX_BYTES: u64 = 1 << 30;

/// The entry point added to every surface shader.
pub(crate) const SURFACE: &str = include_str!("shaders/surface_layers.wgsl");

/// What the pass needs for as long as the device lives. `None` where a fragment shader has no room for one more buffer.
pub(crate) struct Layers {
    /// Group 0 of the frame with the layers in it.
    pub(crate) frame_layout: wgpu::BindGroupLayout,
    pub(crate) mesh_layout: wgpu::PipelineLayout,
    group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    buffer: Option<(wgpu::Buffer, wgpu::BindGroup)>,
}

/// Whether a surface shader may write one more storage buffer than the frame reads.
pub(crate) fn supported(limits: &wgpu::Limits) -> bool {
    limits.max_storage_buffers_per_shader_stage >= crate::init::STORAGE_BUFFERS + 4
}

impl Layers {
    pub(crate) fn new(
        device: &wgpu::Device,
        frame_layout: wgpu::BindGroupLayout,
        mesh_layout: wgpu::PipelineLayout,
        format: wgpu::TextureFormat,
    ) -> Self {
        let group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("spark layers"), entries: &[entry(true)] });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark layers"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/layers.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark layers"),
            bind_group_layouts: &[Some(&group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spark layers"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { frame_layout, mesh_layout, group_layout, pipeline, buffer: None }
    }

    /// Makes room for `layers` surfaces over each pixel of a picture. True when the buffer is a new one.
    pub(crate) fn reserve(&mut self, device: &wgpu::Device, size: (u32, u32), layers: u32) -> bool {
        let limits = device.limits();
        let most = MAX_BYTES.min(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        let pixels = u64::from(size.0) * u64::from(size.1);
        let wanted = (head_bytes(size) + pixels * u64::from(layers) * LAYER_BYTES).min(most) & !15;
        let held = self.buffer.as_ref().map_or(0, |(b, _)| b.size());
        // A smaller picture (another camera, a lower resolution) shares what is there; much too large a buffer is let go.
        if held >= wanted && held <= wanted.saturating_mul(16) {
            return false;
        }
        self.buffer = None;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark layers"),
            size: wanted,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark layers"),
            layout: &self.group_layout,
            entries: &[wgpu::BindGroupEntry { binding: LAYERS_BINDING, resource: buffer.as_entire_binding() }],
        });
        self.buffer = Some((buffer, group));
        true
    }

    pub(crate) fn release(&mut self) {
        self.buffer = None;
    }

    pub(crate) fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref().map(|(b, _)| b)
    }

    /// Forgets the layers of the picture before.
    pub(crate) fn clear(&self, encoder: &mut wgpu::CommandEncoder, size: (u32, u32)) {
        if let Some((buffer, _)) = &self.buffer {
            encoder.clear_buffer(buffer, 0, Some(head_bytes(size).min(buffer.size())));
        }
    }

    /// Lays the sorted layers over the picture.
    pub(crate) fn compose(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        let Some((_, group)) = &self.buffer else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("spark layers"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The buffer as a shader sees it: written by surfaces, only read when the layers are put together.
pub(crate) fn entry(read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: LAYERS_BINDING,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// Four words, then one for every pixel.
fn head_bytes(size: (u32, u32)) -> u64 {
    16 + u64::from(size.0) * u64::from(size.1) * 4
}

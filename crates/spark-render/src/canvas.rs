//! The 2D canvas: vertex upload, pipelines and layer drawing.

use spark_core::canvas::{MAX_LIGHTS_2D, MAX_OCCLUDERS_2D};
use spark_core::{Batch, Canvas, CanvasTexture, Layer, Vertex2D, World};

use crate::assets::*;
use crate::consts::*;
use crate::gpu_util::*;
use crate::renderer::*;

/// Vertices in one 2D quad: two triangles. `canvas_quads` in [`FrameStats`](crate::FrameStats) is the canvas vertex
/// count divided by this, so text glyphs, sprites, rects and a circle fan all report a number of the same unit.
const CANVAS_VERTICES_PER_QUAD: usize = 6;

/// Workgroup size of the canvas shadow compute shader (it writes one angular texel per invocation).
pub(crate) const CANVAS_SHADOW_WORKGROUP: u32 = 64;

/// Bytes of the canvas uniform block: the header, then one record per 2D light.
pub(crate) const CANVAS_UNIFORM_SIZE: u64 = CANVAS_HEADER_BYTES + CANVAS_LIGHT_BYTES * MAX_LIGHTS_2D as u64;
/// Bytes of the occluder storage buffer: one `vec4` (ax, ay, bx, by) per segment.
pub(crate) const CANVAS_OCCLUDER_BYTES: u64 = MAX_OCCLUDERS_2D as u64 * 16;

/// One 2D light as the shaders read it. 64 bytes, the uniform-array element size the GPU requires.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct CanvasLight {
    /// x, y of the center, reach in virtual pixels, falloff exponent.
    pub pos_radius: [f32; 4],
    /// Linear RGB (alpha unused).
    pub color: [f32; 4],
    /// Strength, soft shadow width in virtual pixels.
    pub energy_soft: [f32; 2],
    /// First global vertex index the light reaches (the layer's own index plus the scene layer's vertex count).
    pub at: u32,
    /// 0 = scene, 1 = ui.
    pub layer: u32,
    /// Bit 0: cast shadows from the occluders.
    pub flags: u32,
    pub pad: [u32; 3],
}

/// The canvas uniform block: transform, ambient, counts, then every light of the frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct CanvasUniform {
    /// Virtual px -> clip space: `pos * xy + zw`.
    pub scale_offset: [f32; 4],
    /// Linear RGB the whole canvas starts from.
    pub ambient: [f32; 4],
    /// Light count, occluder count, scene vertex count, first vertex of the pictures in textures.
    pub counts: [u32; 4],
    pub lights: [CanvasLight; MAX_LIGHTS_2D],
}

/// What the 2D canvas draws this frame, for [`FrameStats`](crate::FrameStats)' `canvas_*` fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CanvasDrawStats {
    pub draw_calls: u32,
    pub quads: u32,
}

impl Renderer {
    /// Uploads the frame's canvas vertices, lights and occluders, records the shadow compute pass, and returns what the
    /// two layers will draw. Both layers are always drawn when they hold vertices: "scene" inside the 3D image, "ui"
    /// over the final post image.
    pub(crate) fn prepare_canvas(&mut self, canvas: &Canvas, encoder: &mut wgpu::CommandEncoder) -> CanvasDrawStats {
        let scene = canvas.layer_data(Layer::Scene);
        let ui = canvas.layer_data(Layer::Ui);
        let surfaces = canvas.surfaces();
        let stats = CanvasDrawStats {
            draw_calls: (scene.batches.len() + ui.batches.len() + surfaces.iter().map(|s| s.data.batches.len()).sum::<usize>()) as u32,
            quads: ((scene.vertices.len() + ui.vertices.len() + surfaces.iter().map(|s| s.data.vertices.len()).sum::<usize>())
                / CANVAS_VERTICES_PER_QUAD) as u32,
        };
        let scene_vertices = scene.vertices.len() as u32;
        self.canvas_ui_base = scene_vertices;
        if canvas.is_empty() {
            return stats;
        }

        let size = canvas.size();
        let lights = canvas.lights();
        let occluders = canvas.occluders();
        let mut uniform = CanvasUniform {
            scale_offset: [2.0 / size.x, -2.0 / size.y, -1.0, 1.0],
            ambient: canvas.ambient().to_linear(),
            counts: [lights.len() as u32, occluders.len() as u32, scene_vertices, scene_vertices + ui.vertices.len() as u32],
            lights: [CanvasLight::default(); MAX_LIGHTS_2D],
        };
        let mut shadow_lights = 0;
        for (i, light) in lights.iter().enumerate() {
            // Lights set `at` in their layer's own vertex space; the shader compares a global vertex index.
            let at = if light.layer == Layer::Scene { light.at } else { light.at.saturating_add(scene_vertices) };
            let shadows = light.shadows && light.energy > 0.0 && light.radius > 0.0;
            if shadows {
                shadow_lights += 1;
            }
            uniform.lights[i] = CanvasLight {
                pos_radius: [light.position.x, light.position.y, light.radius, light.falloff.max(CANVAS_MIN_FALLOFF)],
                color: light.color.to_linear(),
                energy_soft: [light.energy, light.soft.max(0.0)],
                at,
                layer: light.layer as u32,
                flags: u32::from(shadows),
                pad: [0; 3],
            };
        }
        self.queue.write_buffer(&self.canvas_buffer, 0, bytemuck::bytes_of(&uniform));
        if !occluders.is_empty() {
            let segments: Vec<[f32; 4]> = occluders.iter().map(|[a, b]| [a.x, a.y, b.x, b.y]).collect();
            self.queue.write_buffer(&self.canvas_occluders, 0, bytemuck::cast_slice(&segments));
        }

        let stride = size_of::<Vertex2D>() as u64;
        let scene_bytes = scene.vertices.len() as u64 * stride;
        let ui_end = scene_bytes + ui.vertices.len() as u64 * stride;
        let total = ui_end + surfaces.iter().map(|s| s.data.vertices.len() as u64 * stride).sum::<u64>();
        if total > self.canvas_vertices.size() {
            self.canvas_vertices = vertex_buffer(&self.device, total.next_power_of_two());
        }
        if !scene.vertices.is_empty() {
            self.queue.write_buffer(&self.canvas_vertices, 0, bytemuck::cast_slice(&scene.vertices));
        }
        if !ui.vertices.is_empty() {
            self.queue.write_buffer(&self.canvas_vertices, scene_bytes, bytemuck::cast_slice(&ui.vertices));
        }

        // One transform serves every target: the vertices of a picture in a texture are put in the space of the screen.
        let mut at = ui_end;
        for surface in surfaces.iter().filter(|s| !s.data.is_empty()) {
            let k = size / surface.size;
            let moved: Vec<Vertex2D> =
                surface.data.vertices.iter().map(|v| Vertex2D { pos: [v.pos[0] * k.x, v.pos[1] * k.y], ..*v }).collect();
            self.queue.write_buffer(&self.canvas_vertices, at, bytemuck::cast_slice(&moved));
            at += moved.len() as u64 * stride;
        }

        let shapes: &[u8] = bytemuck::cast_slice(canvas.shapes());
        let mut runs = canvas.particle_runs().to_vec();
        for (layer, base) in [(scene, 0), (ui, scene_vertices)] {
            for b in &layer.batches {
                if let CanvasTexture::Particles(draw) = b.texture {
                    let draw = canvas.particle_draws()[draw as usize];
                    runs[draw.start as usize..(draw.start + draw.count) as usize].iter_mut().for_each(|r| r.vertex = base + b.start);
                }
            }
        }
        let runs: &[u8] = bytemuck::cast_slice(&runs);
        let grow = |buffer: &mut wgpu::Buffer, bytes: &[u8]| {
            let small = bytes.len() as u64 > buffer.size();
            if small {
                *buffer = shape_buffer(&self.device, (bytes.len() as u64).next_power_of_two());
            }
            small
        };
        if grow(&mut self.canvas_shapes, shapes) | grow(&mut self.canvas_particles, runs) {
            let buffers = [&self.canvas_shapes, &self.canvas_particles];
            self.canvas_bind_group =
                canvas_group(&self.device, &self.canvas_layout, &self.canvas_buffer, &self.canvas_shadow_view, buffers);
        }
        self.queue.write_buffer(&self.canvas_shapes, 0, shapes);
        self.queue.write_buffer(&self.canvas_particles, 0, runs);

        let fonts = &canvas.fonts;
        if fonts.version() != self.glyph_version {
            let atlas = fonts.atlas();
            match &self.glyphs {
                Some(g) if g.texture.width() == atlas.width && g.texture.height() == atlas.height => {
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &g.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &atlas.pixels,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(atlas.width * 4), rows_per_image: Some(atlas.height) },
                        extent((atlas.width, atlas.height)),
                    );
                }
                _ => {
                    self.glyphs = Some(upload_texture(
                        &self.device,
                        &self.queue,
                        &self.texture_layout,
                        &self.texture_samplers,
                        &self.flat_normal,
                        atlas,
                        GLYPH_FORMAT,
                        None,
                    ));
                }
            }
            self.glyph_version = fonts.version();
        }
        self.canvas_draws.clear();
        self.canvas_draws.extend(canvas.particle_draws().iter().map(|d| {
            let runs = &canvas.particle_runs()[d.start as usize..(d.start + d.count) as usize];
            (*d, runs.iter().map(|r| r.count).collect())
        }));
        self.draw_canvas_surfaces(encoder, canvas, ui_end / stride);
        self.encode_canvas_shadows(encoder, lights.len() as u32, shadow_lights, uniform.counts[1]);
        stats
    }

    /// Builds the polar shadow map of this frame on the GPU: one 512-texel row per light, filled from the occluder
    /// segments. Skipped when no light casts shadows or there are no occluders, so stale rows are never read (the
    /// fragment shader treats `occluder_count == 0` as fully lit).
    fn encode_canvas_shadows(&self, encoder: &mut wgpu::CommandEncoder, light_count: u32, shadow_lights: u32, occluders: u32) {
        if light_count == 0 || shadow_lights == 0 || occluders == 0 {
            return;
        }
        let mut pass =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark canvas shadows"), timestamp_writes: None });
        pass.set_pipeline(&self.canvas_shadow_pipeline);
        pass.set_bind_group(0, &self.canvas_shadow_bind_group, &[]);
        pass.dispatch_workgroups(CANVAS_SHADOW_ANGULAR.div_ceil(CANVAS_SHADOW_WORKGROUP), light_count, 1);
    }

    /// Draws 2D batches into an open pass. `base` = offset of the layer in `canvas_vertices`.
    pub(crate) fn draw_canvas_batches(&self, pass: &mut wgpu::RenderPass<'_>, format: wgpu::TextureFormat, batches: &[Batch], base: u32) {
        if batches.is_empty() {
            return;
        }
        let pipelines = &self.canvas_pipelines[&format];
        pass.set_pipeline(&pipelines.plain);
        pass.set_bind_group(0, &self.canvas_bind_group, &[]);
        pass.set_vertex_buffer(0, self.canvas_vertices.slice(..));
        for b in batches {
            let tex = match b.texture {
                CanvasTexture::White => &self.white,
                CanvasTexture::Texture(id) => self.textures.get(id.0 as usize).unwrap_or(&self.white),
                CanvasTexture::Glyphs => self.glyphs.as_ref().unwrap_or(&self.white),
                CanvasTexture::Backdrop(_) => match self.backdrop.result() {
                    Some(blurred) => blurred,
                    None => continue,
                },
                CanvasTexture::Particles(draw) => {
                    let Some((draw, counts)) = self.canvas_draws.get(draw as usize) else { continue };
                    draw.texture.and_then(|id| self.textures.get(id.0 as usize)).unwrap_or(&self.white).bind_canvas(pass, b.nearest);
                    pass.set_pipeline(if draw.additive { &pipelines.glowing } else { &pipelines.particles });
                    for (run, &count) in (draw.start..).zip(counts) {
                        pass.draw(run * 6..run * 6 + 6, 0..count);
                    }
                    pass.set_pipeline(&pipelines.plain);
                    continue;
                }
            };
            tex.bind_canvas(pass, b.nearest);
            pass.draw(base + b.start..base + b.start + b.count, 0..1);
        }
    }

    /// The 2D "ui" layer over a finished picture, in a pass of its own.
    pub(crate) fn draw_ui_layer(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        world: &World,
    ) {
        let batches = &world.canvas.layer_data(Layer::Ui).batches;
        // A blurred panel needs the picture so far: the pass ends before it and goes on over the same image.
        let mut rest = batches.as_slice();
        let mut grabs = 0;
        let mut last = None;
        while !rest.is_empty() {
            let blurred = |b: &Batch| matches!(b.texture, CanvasTexture::Backdrop(_));
            if let CanvasTexture::Backdrop(radius) = rest[0].texture
                && (grabs < crate::backdrop::MAX_GRABS || last.is_none())
            {
                grabs += 1;
                if !self.blur_backdrop(encoder, view, format, radius) {
                    rest = &rest[1..];
                    continue;
                }
                last = Some(radius);
            }
            // The panel itself and everything up to the next one.
            let end = 1 + rest[1..].iter().position(blurred).unwrap_or(rest.len() - 1);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark canvas ui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.draw_canvas_batches(&mut pass, format, &rest[..end], self.canvas_ui_base);
            rest = &rest[end..];
        }
    }

    /// Pictures a game drew into textures this frame (screens in the world).
    fn draw_canvas_surfaces(&mut self, encoder: &mut wgpu::CommandEncoder, canvas: &Canvas, first: u64) {
        let mut base = first as u32;
        for surface in canvas.surfaces() {
            let start = base;
            base += surface.data.vertices.len() as u32;
            let Some(target) = self.textures.get(surface.texture.0 as usize).map(|t| t.texture.clone()) else { continue };
            if !target.usage().contains(wgpu::TextureUsages::RENDER_ATTACHMENT) || target.format() != COLOR_FORMAT {
                continue;
            }
            let view = target.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
            let [r, g, b, a] = surface.background.to_linear().map(f64::from);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark canvas surface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.draw_canvas_batches(&mut pass, COLOR_FORMAT, &surface.data.batches, start);
            drop(pass);
            self.mip_gen.generate_in(&self.device, encoder, &target, crate::mips::MipMode::Color);
        }
    }

    pub(crate) fn ensure_canvas_pipeline(&mut self, format: wgpu::TextureFormat) {
        if !self.canvas_pipelines.contains_key(&format) {
            let p = canvas_pipelines(&self.device, &self.canvas_pipeline_layout, &self.canvas_shader, format);
            self.canvas_pipelines.insert(format, p);
        }
    }

    /// 2D "scene" layer: drawn into the 3D image, so it goes through the post passes. With temporal antialiasing it is
    /// drawn later, into the output of the TAA pass (see `draw_post`): it is not jittered and has no motion of its own,
    /// so blending it with the history of the 3D image smears it.
    ///
    /// This frame's vertices are already uploaded: `draw_scene` calls `prepare_canvas` once per frame, before it runs
    /// the pass graph, because with temporal antialiasing this layer is drawn by the post chain and no 3D pass draws it.
    pub(crate) fn draw_scene_canvas(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World) {
        // The graph schedules this pass only when the effective temporal chain is off.
        let Some(target) = self.scene_target.as_ref() else { return };
        let view = target.color_view.clone();
        self.draw_scene_layer_into(encoder, world, &view);
    }

    /// Draws the 2D "scene" layer over `view` (an image in the scene format).
    pub(crate) fn draw_scene_layer_into(&self, encoder: &mut wgpu::CommandEncoder, world: &World, view: &wgpu::TextureView) {
        let scene_layer = world.canvas.layer_data(Layer::Scene);
        if !scene_layer.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark canvas scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.draw_canvas_batches(&mut pass, self.scene_format, &scene_layer.batches, 0);
        }
    }
}

/// Storage for the looks of shaped boxes.
pub(crate) fn shape_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark canvas shapes"),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(crate) fn canvas_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    shadows: &wgpu::TextureView,
    [shapes, particles]: [&wgpu::Buffer; 2],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("spark canvas"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(shadows) },
            wgpu::BindGroupEntry { binding: 2, resource: shapes.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: particles.as_entire_binding() },
        ],
    })
}

/// The canvas for one kind of picture.
pub(crate) struct CanvasPipelines {
    plain: wgpu::RenderPipeline,
    particles: wgpu::RenderPipeline,
    /// Particles that add their light to what is behind them.
    glowing: wgpu::RenderPipeline,
}

pub(crate) fn canvas_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> CanvasPipelines {
    let blend = wgpu::BlendState::ALPHA_BLENDING;
    let adds = wgpu::BlendState { color: wgpu::BlendComponent { dst_factor: wgpu::BlendFactor::One, ..blend.color }, ..blend };
    let make = |entry, blend| canvas_pipeline(device, layout, shader, format, entry, blend);
    CanvasPipelines { plain: make("vs_main", blend), particles: make("vs_particle", blend), glowing: make("vs_particle", adds) }
}

fn canvas_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    entry: &str,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    let vertices = [Some(wgpu::VertexBufferLayout {
        array_stride: size_of::<Vertex2D>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &CANVAS_ATTRIBUTES,
    })];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spark canvas"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            buffers: if entry == "vs_main" { &vertices } else { &[] },
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

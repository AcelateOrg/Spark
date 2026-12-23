//! Other windows of the game than the main one (`spark_core::windows`): each shows its texture.

use std::collections::BTreeMap;

use crate::renderer::Renderer;
use crate::resources::SurfaceFactory;
use spark_core::World;

struct WindowSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view_format: wgpu::TextureFormat,
    again: SurfaceFactory,
}

#[derive(Default)]
pub(crate) struct WindowSurfaces {
    list: BTreeMap<u64, WindowSurface>,
    /// The pipeline, by the format of the window.
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    sampler: Option<wgpu::Sampler>,
}

impl WindowSurfaces {
    /// The surfaces for a renderer with a new device; what the old one made is dropped.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_surfaces(&mut self, device: &wgpu::Device) -> Self {
        let list = std::mem::take(&mut self.list);
        for w in list.values() {
            w.surface.configure(device, &w.config);
        }
        Self { list, ..Self::default() }
    }
}

impl Renderer {
    /// Shows the texture of the game's window `id` in `window` from now on.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn add_window<W>(&mut self, id: u64, window: std::sync::Arc<W>, width: u32, height: u32) -> Result<(), String>
    where
        W: wgpu::rwh::HasWindowHandle + wgpu::rwh::HasDisplayHandle + std::fmt::Debug + Send + Sync + 'static,
    {
        let Some(main) = &self.surface else { return Err("a renderer without a window cannot have more of them".into()) };
        let surface = self.instance.create_surface(window.clone()).map_err(|e| format!("cannot create window surface: {e}"))?;
        let caps = surface.get_capabilities(&main.adapter);
        let Some(&first) = caps.formats.first() else { return Err("the GPU cannot present to this window".into()) };
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(first);
        let view_format = format.add_srgb_suffix();
        // Only the main window waits for its monitor: waiting for each of them would divide the frame rate.
        let modes = [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Immediate];
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: if view_format != format { vec![view_format] } else { vec![] },
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            width: width.max(1),
            height: height.max(1),
            desired_maximum_frame_latency: 2,
            present_mode: modes.into_iter().find(|m| caps.present_modes.contains(m)).unwrap_or(wgpu::PresentMode::Fifo),
        };
        surface.configure(&self.device, &config);
        let again: SurfaceFactory = Box::new(move |instance| instance.create_surface(window.clone()).ok());
        self.windows.list.insert(id, WindowSurface { surface, config, view_format, again });
        Ok(())
    }

    pub fn remove_window(&mut self, id: u64) {
        self.windows.list.remove(&id);
    }

    /// The window `from` shows the texture of the game's window `to` from now on.
    pub fn rename_window(&mut self, from: u64, to: u64) {
        if let Some(w) = self.windows.list.remove(&from) {
            self.windows.list.insert(to, w);
        }
    }

    pub fn resize_window(&mut self, id: u64, width: u32, height: u32) {
        if let Some(w) = self.windows.list.get_mut(&id).filter(|_| width > 0 && height > 0) {
            (w.config.width, w.config.height) = (width, height);
            w.surface.configure(&self.device, &w.config);
        }
    }

    /// Shows this frame's textures in the other windows.
    pub(crate) fn present_windows(&mut self, world: &World) {
        if self.windows.list.is_empty() {
            return;
        }
        let WindowSurfaces { list, pipelines, sampler } = &mut self.windows;
        let sampler = sampler.get_or_insert_with(|| {
            self.device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("spark window"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        });
        for (id, w) in list {
            let Some(texture) = world.windows.get(*id).and_then(|g| self.textures.get(g.texture.0 as usize)) else { continue };
            let frame = match w.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) => t,
                wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                    drop(t);
                    w.surface.configure(&self.device, &w.config);
                    continue;
                }
                wgpu::CurrentSurfaceTexture::Outdated => {
                    w.surface.configure(&self.device, &w.config);
                    continue;
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    if let Some(surface) = (w.again)(&self.instance) {
                        w.surface = surface;
                        w.surface.configure(&self.device, &w.config);
                    }
                    continue;
                }
                _ => continue,
            };
            let at = pipelines.iter().position(|(f, _)| *f == w.view_format).unwrap_or_else(|| {
                pipelines.push((w.view_format, pipeline(&self.device, w.view_format)));
                pipelines.len() - 1
            });
            let pipeline = &pipelines[at].1;
            let picture = texture.texture.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark window"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&picture) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            });
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(w.view_format), ..Default::default() });
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark window") });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("spark window"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit([encoder.finish()]);
            self.queue.present(frame);
        }
    }
}

fn pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("spark window"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders/window.wgsl").into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spark window"),
        layout: None,
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

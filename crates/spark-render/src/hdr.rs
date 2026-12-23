//! Pictures brighter than white, for monitors that can show them (`graphics.hdr`).
//!
//! The frame is drawn into an image of linear light where 1 is the white of a page or a menu, and only the last pass
//! knows how bright that is on this monitor. So tonemapping, 2D and everything else work as they do without HDR, and
//! only highlights go above 1, up to the headroom.

use crate::renderer::Renderer;
use crate::resources::SurfaceState;
use spark_core::render::Hdr;
use std::time::{Duration, Instant};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The value 1 of the Windows format for HDR means this many nits.
const UNIT_NITS: f32 = 80.0;
/// White on a monitor that does not say how bright it is (ITU-R BT.2408).
const REFERENCE_WHITE: f32 = 203.0;

/// What the monitor of the window can do now.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Monitor {
    /// Nits of the usual white, and of the brightest spot. `None` when the system only speaks of a ratio.
    nits: Option<(f32, f32)>,
    headroom: f32,
}

struct Picture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

pub(crate) struct Output {
    layout: wgpu::BindGroupLayout,
    level: wgpu::Buffer,
    pipeline: Option<wgpu::RenderPipeline>,
    picture: Option<Picture>,
    monitor: Option<Monitor>,
    asked: Option<Instant>,
    /// How many times brighter than white a picture can be; 1 without HDR.
    pub(crate) headroom: f32,
}

impl Output {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let layout = crate::gpu_util::bind_group_layout(
            device,
            "spark hdr output",
            &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        );
        let level = crate::gpu_util::uniform_buffer(device, "spark hdr output", 16);
        Self { layout, level, pipeline: None, picture: None, monitor: None, asked: None, headroom: 1.0 }
    }

    /// The headroom of a picture drawn into `view`: only the window goes above white.
    pub(crate) fn headroom_of(&self, view: &wgpu::TextureView) -> f32 {
        if self.picture.as_ref().is_some_and(|p| p.texture == *view.texture()) { self.headroom } else { 1.0 }
    }
}

/// Asks the system about the monitor the window is on. `None`: not in HDR mode.
fn monitor(state: &SurfaceState) -> Option<Monitor> {
    let info = state.surface.display_hdr_info(&state.adapter);
    if let Some(ratio) = info.headroom {
        // macOS turns the extra range on only once a window uses it, so what is possible counts too.
        let most = ratio.current.unwrap_or(1.0).max(ratio.potential.unwrap_or(1.0));
        return (most > 1.0).then(|| Monitor { nits: None, headroom: ratio.current.filter(|c| *c > 1.0).unwrap_or(most) });
    }
    // For checking a game on a usual monitor. Everything above white is cut off there.
    let forced = std::env::var_os("SPARK_FORCE_HDR").is_some();
    if !forced && !info.coarse.and_then(|c| c.high_dynamic_range).unwrap_or(false) {
        return None;
    }
    let light = info.luminance.unwrap_or_default();
    let known = |v: Option<f32>| v.filter(|v| v.is_finite() && *v > 1.0);
    let white = known(light.sdr_white_nits).unwrap_or(REFERENCE_WHITE);
    let peak = if forced { 1000.0 } else { known(light.max_nits).unwrap_or(1000.0) };
    Some(Monitor { nits: Some((white, peak)), headroom: peak / white })
}

impl Renderer {
    /// How many times brighter than white the window can be right now: 1 without HDR.
    pub fn headroom(&self) -> f32 {
        self.hdr.headroom
    }

    /// Before a frame: switches the window between usual and bright pictures as the game and the monitor want it.
    pub(crate) fn update_hdr(&mut self, wanted: Option<Hdr>) {
        let Some(state) = &mut self.surface else { return };
        // The window can move to another monitor and HDR can be switched in the system at any time.
        if wanted.is_some() && self.hdr.asked.is_none_or(|at| at.elapsed() > Duration::from_secs(1)) {
            self.hdr.asked = Some(Instant::now());
            let able = state.surface.get_capabilities(&state.adapter).color_spaces(FORMAT);
            self.hdr.monitor = monitor(state).filter(|_| able.contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR));
        }
        let now = wanted.zip(self.hdr.monitor);
        let format = if now.is_some() { FORMAT } else { state.usual_format };
        if state.config.format != format {
            state.config.format = format;
            state.config.color_space =
                if now.is_some() { wgpu::SurfaceColorSpace::ExtendedSrgbLinear } else { wgpu::SurfaceColorSpace::Auto };
            state.view_format = format.add_srgb_suffix();
            state.config.view_formats = if state.view_format == format { vec![] } else { vec![state.view_format] };
            state.surface.configure(&self.device, &state.config);
            log::info!("HDR output {}", if now.is_some() { "on" } else { "off" });
        }
        let Some((hdr, monitor)) = now else {
            self.hdr.headroom = 1.0;
            self.hdr.picture = None;
            if wanted.is_none() {
                self.hdr.asked = None;
            }
            return;
        };
        let unit = match monitor.nits {
            Some((white, peak)) => {
                let white = hdr.white.unwrap_or(white);
                self.hdr.headroom = (hdr.peak.unwrap_or(peak) / white).max(1.0);
                white / UNIT_NITS
            }
            None => {
                self.hdr.headroom =
                    hdr.peak.zip(hdr.white).map_or(monitor.headroom, |(peak, white)| monitor.headroom.min(peak / white)).max(1.0);
                1.0
            }
        };
        self.queue.write_buffer(&self.hdr.level, 0, bytemuck::cast_slice(&[unit, self.hdr.headroom, 0.0, 0.0]));
        self.hdr_picture();
    }

    fn hdr_picture(&mut self) {
        let size = (self.width, self.height);
        if self.hdr.picture.as_ref().is_some_and(|p| (p.texture.width(), p.texture.height()) == size) {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark hdr picture"),
            size: crate::gpu_util::extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark hdr output"),
            layout: &self.hdr.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: self.hdr.level.as_entire_binding() },
            ],
        });
        self.hdr.picture = Some(Picture { texture, view, group });
    }

    /// What a frame is drawn into instead of the window itself, and its format.
    pub(crate) fn hdr_target(&self) -> Option<(wgpu::TextureView, wgpu::TextureFormat)> {
        self.hdr.picture.as_ref().map(|p| (p.view.clone(), FORMAT))
    }

    /// Sends the finished picture to the window.
    pub(crate) fn finish_hdr(&mut self, window: &wgpu::TextureView) {
        let Some(picture) = &self.hdr.picture else { return };
        let pipeline = self.hdr.pipeline.get_or_insert_with(|| pipeline(&self.device, &self.hdr.layout));
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark hdr output") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark hdr output"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: window,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &picture.group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
    }
}

fn pipeline(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("spark hdr output"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders/hdr.wgsl").into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("spark hdr output"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spark hdr output"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

//! Automatic exposure: the GPU meter of the frame, and the CPU eye adaptation that follows it.
//!
//! The scene image of a frame is measured on the GPU into a 1x1 `Rgba32Float` target: `exposure.wgsl` takes a
//! 16 x 16 stratified set of texels and writes the mean of their log2 luminance (the geometric mean, so one bright
//! window cannot outvote a dark room). The one texel is copied into a staging buffer and read back at the *start of
//! the next frame*, exactly like the occlusion pyramid: a frame never waits for its own GPU work, and the first
//! frame of a scene uses the exposure the settings started with (0 EV).
//!
//! On the CPU [`AutoExposure::adapt`] moves the EV toward `AutoExposure::target_ev` at most `speed_up` / `speed_down`
//! EV per second of game time, then `draw_scene` writes `2^EV` into the frame block and the `auto_exposure` post
//! pass multiplies the linear scene by it before color grading and tonemapping.
//!
//! - **Off by default**: with no settings nothing is recorded, nothing is read back and the multiplier is 1.
//! - **One frame of lag**: the meter of a frame is applied on the next one. A cut to a new scene is therefore
//!   one frame darker or brighter; adaptation speed hides it, and a still image (`Renderer::still`) settles the EV
//!   before it is saved, so screenshots and goldens show the adapted picture.
//! - **Never blocks**: the readback polls the device once (`PollType::Poll`) and keeps its map across frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use spark_core::render::AutoExposure;

use crate::renderer::Renderer;

/// The one-texel meter target. 32-bit float, so the log average keeps its precision over the whole HDR range.
const METER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
/// The poll every readback uses. Not a wait: waiting for the map would turn the previous frame's GPU latency into this
/// frame's CPU time, and a frame without a measurement adapts by nothing (it keeps its EV), which is exactly the
/// first-frame behaviour.
const READBACK_POLL: wgpu::PollType = wgpu::PollType::Poll;

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

/// The metering pipeline: one fullscreen triangle that writes the log-average luminance to one texel.
struct MeterPipeline {
    /// Group 0: the single-sample scene color.
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

impl MeterPipeline {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark exposure meter"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/exposure.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spark exposure scene"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark exposure"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spark exposure"),
            layout: Some(&pipeline_layout),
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
                targets: &[Some(METER_FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { layout, pipeline }
    }
}

/// The one-texel target and the staging buffer its value is read back from.
struct MeterTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    staging: wgpu::Buffer,
    /// A map of the staging buffer is requested or held, so it cannot take the next copy until it is unmapped.
    mapped: bool,
    /// The map callback's answer: [`MAP_PENDING`], [`MAP_OK`] or [`MAP_FAILED`].
    map_state: Arc<AtomicU8>,
}

impl MeterTarget {
    fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark exposure meter"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: METER_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark exposure readback"),
            // One row of one texel, padded to the copy alignment.
            size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self { texture, view, staging, mapped: false, map_state: Arc::new(AtomicU8::new(MAP_PENDING)) }
    }
}

/// What one readback attempt found.
enum ReadBack {
    /// The copy landed and decoded to a log-average luminance (or did not, for a non-finite value).
    Landed(Option<f32>),
    /// The map is still in flight: keep it and try again next frame.
    InFlight,
}

/// Automatic exposure state: the meter, the last measurement and the current exposure value.
pub(crate) struct Exposure {
    pipeline: Option<MeterPipeline>,
    target: Option<MeterTarget>,
    /// A copy was encoded and its map has not been read yet.
    pending: bool,
    /// The last log2 average luminance the GPU measured.
    average: Option<f32>,
    /// The exposure currently applied, EV (0 = the metered scene shown as it is).
    ev: f32,
    /// The backend was told once that it cannot meter a frame.
    noted: bool,
    /// The adapter can render to [`METER_FORMAT`] and copy from it (probed once at start-up).
    meter_supported: bool,
}

impl Default for Exposure {
    fn default() -> Self {
        Self { pipeline: None, target: None, pending: false, average: None, ev: 0.0, noted: false, meter_supported: false }
    }
}

impl Exposure {
    /// Probes the adapter for the meter target once. A software rasteriser or an old GL device without float
    /// render targets simply renders without automatic exposure instead of taking the frame down.
    pub(crate) fn probe(adapter: &wgpu::Adapter) -> Self {
        let features = adapter.get_texture_format_features(METER_FORMAT);
        let meter_supported = features.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        Self { meter_supported, ..Self::default() }
    }

    /// The same meter for another camera, nothing measured yet.
    pub(crate) fn fresh(&self) -> Self {
        Self { meter_supported: self.meter_supported, ..Self::default() }
    }

    /// The multiplier `draw_scene` writes into the frame block: `2^EV`, or 1 when auto exposure is off.
    pub(crate) fn multiplier(&self) -> f32 {
        AutoExposure::multiplier(self.ev)
    }

    /// Settles the exposure for a still image: reads the meter of the frame just drawn and jumps the EV to what the
    /// scene would adapt to, instead of the first frame's 0 EV. Returns whether the EV changed, so the caller can draw
    /// the post chain again with the settled multiplier. A still may wait for the GPU; a game frame never does.
    pub(crate) fn settle(&mut self, device: &wgpu::Device, settings: Option<&AutoExposure>) -> bool {
        let Some(settings) = settings else { return false };
        let Some(target) = self.target.as_mut() else { return false };
        if !self.pending {
            return false;
        }
        self.pending = false;
        match read_target(device, target, wgpu::PollType::wait_indefinitely()) {
            Ok(ReadBack::Landed(Some(average))) => {
                self.average = Some(average);
                let settled = settings.target_ev(average);
                let changed = (settled - self.ev).abs() > 1e-3;
                self.ev = settled;
                changed
            }
            Ok(_) => false,
            Err(err) => {
                log::warn!("exposure meter readback failed, keeping EV {:.2}: {err}", self.ev);
                false
            }
        }
    }

    /// Turning the meter off or starting a new level discards the previous luminance and adaptation.
    pub(crate) fn forget(&mut self) {
        self.pending = false;
        self.average = None;
        self.ev = 0.0;
        if let Some(target) = self.target.as_mut()
            && target.mapped
        {
            target.staging.unmap();
            target.mapped = false;
            // A late cancellation callback still holds the old status. Never interpret it as the next map.
            target.map_state = Arc::new(AtomicU8::new(MAP_PENDING));
        }
    }

    /// Start of a frame: poll the previous frame's meter without waiting, then adapt the EV. With no settings the
    /// exposure is reset to 0 EV, so turning the effect back on starts from the unexposed image.
    fn begin(&mut self, device: &wgpu::Device, settings: Option<&AutoExposure>, dt: f32) {
        let Some(settings) = settings else {
            self.forget();
            return;
        };
        if !self.pending {
            return;
        }
        let Some(target) = self.target.as_mut() else {
            self.pending = false;
            return;
        };
        match read_target(device, target, READBACK_POLL) {
            Ok(ReadBack::InFlight) => {}
            Ok(ReadBack::Landed(average)) => {
                self.pending = false;
                if let Some(average) = average {
                    self.average = Some(average);
                    let target_ev = settings.target_ev(average);
                    self.ev = settings.adapt(self.ev, target_ev, dt);
                }
            }
            Err(err) => {
                self.pending = false;
                log::warn!("exposure meter readback failed, keeping EV {:.2}: {err}", self.ev);
            }
        }
    }

    /// Encodes this frame's meter on the GPU and queues its readback. Does nothing while the previous readback is
    /// still in flight, or on a backend whose float render target is not guaranteed (the caller gates that).
    fn record(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, scene: &wgpu::TextureView) {
        if self.pipeline.is_none() {
            self.pipeline = Some(MeterPipeline::new(device));
        }
        let Some(pipeline) = self.pipeline.as_ref() else { return };
        let target = self.target.get_or_insert_with(|| MeterTarget::new(device));
        // The staging buffer still holds a map in flight: it cannot take a copy, and the frame it belongs to is still
        // the one `begin` will read.
        if target.mapped {
            return;
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark exposure scene"),
            layout: &pipeline.layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(scene) }],
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark exposure meter"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &target.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        self.pending = true;
    }
}

/// Request the map (once per copy), poll once without waiting, and decode the texel when the copy has landed.
fn read_target(device: &wgpu::Device, target: &mut MeterTarget, poll: wgpu::PollType) -> Result<ReadBack, String> {
    if !target.mapped {
        target.map_state.store(MAP_PENDING, Ordering::Release);
        let state = Arc::clone(&target.map_state);
        target.staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            state.store(if result.is_ok() { MAP_OK } else { MAP_FAILED }, Ordering::Release);
        });
        target.mapped = true;
    }
    if let Err(err) = device.poll(poll) {
        target.staging.unmap();
        target.mapped = false;
        return Err(format!("GPU poll failed: {err}"));
    }
    match target.map_state.load(Ordering::Acquire) {
        MAP_PENDING => Ok(ReadBack::InFlight),
        state => {
            let slice = target.staging.slice(..);
            let mapped = (state == MAP_OK).then(|| slice.get_mapped_range().ok()).flatten();
            let average = mapped.as_deref().and_then(|data| {
                let bytes = data.get(0..4)?;
                let value = f32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                value.is_finite().then_some(value)
            });
            // The view must be dropped before the unmap: wgpu asserts on an unmap with a live mapped view.
            drop(mapped);
            target.staging.unmap();
            target.mapped = false;
            Ok(ReadBack::Landed(average))
        }
    }
}

impl Renderer {
    /// Rewrites the exposure multiplier of this frame's block (see [`Exposure::settle`]): a still draws the post chain
    /// again after the meter landed, and it must see the settled EV. Only `fog_height.z` changes, so the frame data is
    /// not rebuilt.
    pub(crate) fn rewrite_exposure_multiplier(&self) {
        let multiplier = self.exposure.multiplier();
        let plane = std::mem::offset_of!(crate::uniforms::FrameUniform, fog_height);
        let offset = (plane + 2 * std::mem::size_of::<f32>()) as u64;
        self.queue.write_buffer(&self.frame_buffer, offset, bytemuck::bytes_of(&multiplier));
    }

    /// Start-of-frame exposure: poll last frame's meter and adapt. Called from `draw_scene` before the frame block is
    /// written, so this frame uses the adapted value.
    pub(crate) fn exposure_begin(&mut self, settings: Option<&AutoExposure>, dt: f32) {
        let device = self.device.clone();
        self.exposure.begin(&device, settings, dt);
    }

    /// End of the 3D phase: meter this frame's resolved scene for the next frame. Off, or on the OpenGL backend
    /// (whose float render target is not guaranteed), nothing is recorded and the EV stays where it was.
    pub(crate) fn exposure_record(&mut self, encoder: &mut wgpu::CommandEncoder, settings: Option<&AutoExposure>) {
        if settings.is_none() {
            return;
        }
        if !self.exposure.meter_supported {
            if !self.exposure.noted {
                self.exposure.noted = true;
                log::info!("auto exposure off: this adapter cannot render the Rgba32Float meter target");
            }
            return;
        }
        let Some(view) = self.scene_target.as_ref().map(|t| t.color_view.clone()) else { return };
        self.exposure.record(&self.device, encoder, &view);
    }
}

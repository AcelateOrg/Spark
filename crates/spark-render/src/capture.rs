//! Screenshots and frame capture: render into an offscreen target and read the pixels back.

use spark_core::{ImageData, World};

use crate::consts::*;
use crate::gpu_util::*;
use crate::renderer::*;
use crate::resources::*;

impl Renderer {
    pub(crate) fn ensure_capture(&mut self) {
        let size = (self.width, self.height);
        if self.capture.as_ref().is_none_or(|c| c.size != size) {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("spark capture"),
                size: extent(size),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            self.capture = Some(Capture { size, texture, view });
        }
    }

    /// Draws one throwaway frame and waits for it when culling phase 2 has no depth yet. Phase 2 tests a frame against
    /// the depth of the frame before it, and a screenshot is often the only frame a headless run ever draws: without
    /// this, the numbers an agent reads from `spark inspect --json` could never show a rejected object. The picture does
    /// not change - the captured frame is drawn again from the same world state, with the same jitter and history.
    fn warm_occlusion(&mut self, world: &World) -> Result<(), String> {
        if !self.occlusion_enabled() || self.occlusion.has_pyramid() {
            return Ok(());
        }
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark occlusion warm") });
        self.draw_scene(&mut encoder, world, true)?;
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("GPU wait failed: {e}"))?;
        Ok(())
    }

    /// Draws the world and returns the final image (same as what the window shows).
    pub fn screenshot(&mut self, world: &World) -> Result<ImageData, String> {
        self.capture_frame(world, false)
    }

    /// Draws a still image: like [`Self::screenshot`], but eye adaptation settles first (see `Exposure::settle`), so the
    /// picture shows the exposure the scene adapts to instead of the 0 EV of its first frame. A still may wait for the
    /// GPU; the extra post pass only runs while auto exposure is on and changes the EV.
    pub fn still(&mut self, world: &World) -> Result<ImageData, String> {
        self.capture_frame(world, true)
    }

    fn capture_frame(&mut self, world: &World, settle: bool) -> Result<ImageData, String> {
        if self.is_device_lost() {
            return Err("GPU device lost".into());
        }
        self.mirrors.known = None;
        self.draw_texture_views(world)?;
        self.ensure_capture();
        let part = self.begin_main_part(world);
        let image = self.capture_main(world, settle);
        self.end_main_part(part);
        image?;
        let capture = self.capture.take().ok_or_else(|| "capture target was not ensured".to_string())?;
        let views = self.draw_screen_views(world, &capture.view, COLOR_FORMAT);
        self.capture = Some(capture);
        views?;
        let encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark screenshot read") });
        self.read_capture(encoder)
    }

    /// Draws and submits the main camera's picture into the capture target.
    fn capture_main(&mut self, world: &World, settle: bool) -> Result<(), String> {
        self.warm_occlusion(world)?;
        self.ensure_canvas_pipeline(COLOR_FORMAT);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark screenshot") });
        let mut stats = self.draw_scene(&mut encoder, world, true)?;
        // ensure_capture() was just called, so self.capture is Some.
        let capture = self.capture.take().ok_or_else(|| "capture target was not ensured".to_string())?;
        stats.post_passes = self.draw_post(&mut encoder, &capture.view, COLOR_FORMAT, world);
        self.resolve_pass_timings(&mut encoder);
        self.finish_pass_stats(&mut stats);
        self.last_stats = stats;
        self.capture = Some(capture);
        self.queue.submit([encoder.finish()]);
        if !settle {
            return Ok(());
        }
        // A still is not a game frame: after this wait its meter has landed, and the picture can show the exposure the
        // scene adapts to. The post chain is drawn again from the same scene image.
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("GPU wait failed: {e}"))?;
        if !self.exposure.settle(&self.device, self.postfx.auto_exposure.clone().as_ref()) {
            return Ok(());
        }
        self.rewrite_exposure_multiplier();
        self.rewind_post_graph();
        let capture = self.capture.take().ok_or_else(|| "capture target was not ensured".to_string())?;
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark still") });
        self.draw_post(&mut encoder, &capture.view, COLOR_FORMAT, world);
        self.capture = Some(capture);
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Draws the world off-screen and waits for the GPU: the time to prepare and record the frame, and the time from
    /// submitting it until the GPU is done (benchmarks; no pixels are read back).
    pub fn draw_timed(&mut self, world: &World) -> Result<(std::time::Duration, std::time::Duration), String> {
        if self.is_device_lost() {
            return Err("GPU device lost".into());
        }
        let start = spark_core::clock::Instant::now();
        self.ensure_capture();
        self.ensure_canvas_pipeline(COLOR_FORMAT);
        self.draw_texture_views(world)?;
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark bench") });
        let mut stats = self.draw_scene(&mut encoder, world, false)?;
        let capture = self.capture.take().ok_or_else(|| "capture target was not ensured".to_string())?;
        stats.post_passes = self.draw_post(&mut encoder, &capture.view, COLOR_FORMAT, world);
        self.resolve_pass_timings(&mut encoder);
        self.finish_pass_stats(&mut stats);
        self.capture = Some(capture);
        self.last_stats = stats;
        let commands = encoder.finish();
        let recorded = spark_core::clock::Instant::now();
        self.queue.submit([commands]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("GPU wait failed: {e}"))?;
        Ok((recorded - start, recorded.elapsed()))
    }

    /// Submits `encoder` plus a copy of the capture target and reads the pixels back.
    pub(crate) fn read_capture(&mut self, mut encoder: wgpu::CommandEncoder) -> Result<ImageData, String> {
        // caller restores self.capture = Some(...) before invoking read_capture.
        let capture = self.capture.as_ref().ok_or_else(|| "capture target was not ensured".to_string())?;
        let size = capture.size;
        let unpadded = size.0 * 4;
        let padded = unpadded.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark readback"),
            size: padded as u64 * size.1 as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &capture.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(size.1) },
            },
            extent(size),
        );
        self.queue.submit([encoder.finish()]);

        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("GPU wait failed: {e}"))?;
        let data = slice.get_mapped_range().map_err(|e| format!("cannot read screenshot: {e:?}"))?;
        let mut pixels = Vec::with_capacity((unpadded * size.1) as usize);
        for row in 0..size.1 as usize {
            let start = row * padded as usize;
            pixels.extend_from_slice(&data[start..start + unpadded as usize]);
        }
        drop(data);
        buffer.unmap();
        Ok(ImageData::new(size.0, size.1, pixels))
    }

    // ------------------------------------------------------------------------------------------

    // ------------------------------------------------------------------------------------------
}

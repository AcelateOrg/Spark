//! The GPU side of a preview panel: one renderer on egui's device and one texture painted into the panel.
//!
//! The preview panels share no renderer: each owns one, built the first time its panel has a size, exactly like the
//! scene view and the model preview. A panel with no device (or with a device that refuses the storage buffers,
//! `SPK-1501`) shows the reason instead of nothing.

use eframe::egui::{self, Color32, Pos2, Rect};
use eframe::egui_wgpu::{self, wgpu};
use engine::{Renderer, World};

/// What the engine draws a preview into (sRGB, so the panel shows the colors the material has).
pub const VIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

struct Target {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
    size: (u32, u32),
}

/// Leaves the device where a document's own preview finds it.
pub fn share(ctx: &egui::Context, gpu: Option<&egui_wgpu::RenderState>) {
    if let Some(gpu) = gpu {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_insert_with(egui::Id::new("preview-gpu"), || gpu.clone());
        });
    }
}

pub fn shared(ctx: &egui::Context) -> Option<egui_wgpu::RenderState> {
    ctx.data(|d| d.get_temp(egui::Id::new("preview-gpu")))
}

/// A preview's renderer and output texture.
#[derive(Default)]
pub struct Surface {
    gpu: Option<egui_wgpu::RenderState>,
    renderer: Option<Renderer>,
    target: Option<Target>,
    /// The device refused a renderer (`SPK-1501`) or a frame failed: shown in the panel.
    error: Option<String>,
}

impl Surface {
    /// The device every preview shares; the first one seen wins (egui's device outlives the panels).
    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        if self.gpu.is_none() {
            self.gpu = gpu.cloned();
        }
    }

    /// Whether a device is there at all: without one a preview reports [`super::Blocked::NoGpu`].
    pub fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// Builds the renderer and the target on first use, and resizes the target when the panel did.
    fn prepare(&mut self, size: (u32, u32)) -> bool {
        let Some(rs) = self.gpu.clone() else { return false };
        if self.renderer.is_none() {
            match Renderer::from_device(rs.instance.clone(), &rs.adapter, rs.device.clone(), rs.queue.clone(), size.0, size.1) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    log::error!("preview: {e}");
                    self.error = Some(e);
                    return false;
                }
            }
        }
        let Some(renderer) = &mut self.renderer else { return false };
        if let Some(t) = &self.target
            && t.size == size
        {
            return true;
        }
        renderer.resize(size.0, size.1);
        let texture = rs.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark preview"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[VIEW_FORMAT],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor { format: Some(VIEW_FORMAT), ..Default::default() });
        let egui_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut egui_renderer = rs.renderer.write();
        let id = match &self.target {
            Some(old) => {
                egui_renderer.update_egui_texture_from_wgpu_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear, old.id);
                old.id
            }
            None => egui_renderer.register_native_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear),
        };
        self.target = Some(Target { _texture: texture, view, id, size });
        true
    }

    /// Renders `world` into the panel rectangle and paints it. The camera of `world.scene` is used as it is. Returns
    /// the reason when nothing could be drawn (no GPU, a refused device, a failed frame): the panel shows it.
    pub fn draw(&mut self, ui: &egui::Ui, rect: Rect, world: &mut World) -> Option<String> {
        self.paint(ui, rect, world, false)
    }

    /// The same for a world whose frame has run already: what it drew on its canvas is kept.
    pub fn draw_canvas(&mut self, ui: &egui::Ui, rect: Rect, world: &mut World) -> Option<String> {
        self.paint(ui, rect, world, true)
    }

    fn paint(&mut self, ui: &egui::Ui, rect: Rect, world: &mut World, ran: bool) -> Option<String> {
        if self.gpu.is_none() {
            return Some(super::Blocked::NoGpu.text());
        }
        let ppp = ui.ctx().pixels_per_point();
        let size = ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32);
        if rect.width() < 2.0 || rect.height() < 2.0 || !self.prepare(size) {
            return self.error.clone();
        }
        // One frame, in its own scope: the borrows of the renderer and the target end before the panel is painted.
        let frame = {
            let (Some(renderer), Some(target)) = (&mut self.renderer, &self.target) else { return None };
            let (w, h) = target.size;
            if !ran {
                world.canvas.set_output_size(w, h);
                let internal = world.render.internal_size(w, h);
                world.canvas.begin_frame(internal);
            }
            (target.id, crate::workspace::run_guarded(|| renderer.render_to_view(world, &target.view, VIEW_FORMAT)))
        };
        self.error = match frame.1 {
            Ok(Ok(_)) => None,
            Ok(Err(e)) | Err(e) => Some(e),
        };
        ui.painter().image(frame.0, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        if let Some(e) = &self.error {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, e, egui::FontId::proportional(12.0), crate::theme::ERROR);
        }
        self.error.clone()
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        if let (Some(rs), Some(target)) = (&self.gpu, &self.target) {
            rs.renderer.write().free_texture(&target.id);
        }
    }
}

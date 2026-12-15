//! Screen-space reflections from the previous frame.
//!
//! After the 3D passes of a frame, its resolved scene color and depth are copied into a history pair. The next frame's
//! surfaces (`ssr_trace` in `surface.wgsl`) march their reflection ray through that history with the previous frame's
//! view-projection and blend the hit with the prefiltered sky by roughness and hit confidence. Reading last frame's
//! image is what lets a forward renderer reflect without a G-buffer: the pipelines and every custom surface shader stay
//! as they are, and the cost is one copy per frame plus the march on glossy pixels.
//!
//! The history is group 0 bindings 11 (color) and 12 (depth); a 1x1 pair is bound while SSR is off or before the first
//! frame has been copied, and the shader skips the march then (`frame.ibl.y == 0`).

use crate::consts::DEPTH_FORMAT;

/// Group 0 binding of the history color.
pub(crate) const SSR_COLOR_BINDING: u32 = 11;
/// Group 0 binding of the history depth.
pub(crate) const SSR_DEPTH_BINDING: u32 = 12;

struct History {
    size: (u32, u32),
    format: wgpu::TextureFormat,
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth: wgpu::Texture,
    depth_view: wgpu::TextureView,
    /// A frame has been copied in: the textures hold an image, not garbage.
    filled: bool,
}

/// The history pair and the stand-ins bound when there is none.
pub(crate) struct Ssr {
    dummy_color: wgpu::TextureView,
    dummy_depth: wgpu::TextureView,
    history: Option<History>,
    /// Changes whenever the bound views change, so the frame bind group is rebuilt (part of its key).
    pub(crate) generation: u64,
}

fn texture(device: &wgpu::Device, label: &str, size: (u32, u32), format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

impl Ssr {
    pub(crate) fn new(device: &wgpu::Device, scene_format: wgpu::TextureFormat) -> Self {
        let color = texture(device, "spark ssr dummy color", (1, 1), scene_format, wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = texture(device, "spark ssr dummy depth", (1, 1), DEPTH_FORMAT, wgpu::TextureUsages::TEXTURE_BINDING);
        Self {
            dummy_color: color.create_view(&Default::default()),
            dummy_depth: depth.create_view(&Default::default()),
            history: None,
            generation: 0,
        }
    }

    /// Keeps a history the size of the scene target while SSR is on, and drops it when it is off.
    pub(crate) fn sync(&mut self, device: &wgpu::Device, on: bool, size: (u32, u32), format: wgpu::TextureFormat) {
        let fits = self.history.as_ref().is_some_and(|h| h.size == size && h.format == format);
        if on && !fits {
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            let color = texture(device, "spark ssr history color", size, format, usage);
            let depth = texture(device, "spark ssr history depth", size, DEPTH_FORMAT, usage);
            self.history = Some(History {
                size,
                format,
                color_view: color.create_view(&Default::default()),
                depth_view: depth.create_view(&Default::default()),
                color,
                depth,
                filled: false,
            });
            self.generation += 1;
        } else if !on && self.history.is_some() {
            self.history = None;
            self.generation += 1;
        }
    }

    /// The history's views, generation and size, for passes that read it (`ssgi.rs`); `None` before a frame is in it.
    pub(crate) fn history(&self) -> Option<(&wgpu::TextureView, &wgpu::TextureView, u64, (u32, u32))> {
        self.history.as_ref().filter(|h| h.filled).map(|h| (&h.color_view, &h.depth_view, self.generation, h.size))
    }

    /// Whether this frame's surfaces can march: a history with a copied frame in it.
    pub(crate) fn ready(&self) -> bool {
        self.history.as_ref().is_some_and(|h| h.filled)
    }

    /// The views group 0 binds at [`SSR_COLOR_BINDING`] and [`SSR_DEPTH_BINDING`].
    pub(crate) fn views(&self) -> (&wgpu::TextureView, &wgpu::TextureView) {
        match &self.history {
            Some(h) => (&h.color_view, &h.depth_view),
            None => (&self.dummy_color, &self.dummy_depth),
        }
    }

    /// Copies this frame's resolved scene color and depth into the history (after the 3D passes, before post).
    pub(crate) fn record(&mut self, encoder: &mut wgpu::CommandEncoder, color: &wgpu::Texture, depth: &wgpu::Texture, size: (u32, u32)) {
        let Some(h) = self.history.as_mut().filter(|h| h.size == size) else { return };
        let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
        encoder.copy_texture_to_texture(color.as_image_copy(), h.color.as_image_copy(), extent);
        encoder.copy_texture_to_texture(depth.as_image_copy(), h.depth.as_image_copy(), extent);
        h.filled = true;
    }

    /// Forgets the image (a camera cut or a new scene): the next frame reflects only the sky.
    pub(crate) fn forget(&mut self) {
        if let Some(h) = self.history.as_mut() {
            h.filled = false;
        }
    }
}

//! One texture array of small pictures that shaders pick by number: decal images, light cookies and light profiles.
//!
//! Every picture is resized on the CPU to [`LAYER_SIZE`] once and keeps its layer while something uses it. The array
//! starts small and doubles when a frame needs more pictures than it holds, up to [`MAX_LAYERS`].

use std::collections::HashMap;

use spark_core::{Assets, ImageData, TextureId};

/// Layers of a new array: a few bullet holes, footprints and signs fit in 4 MiB.
const FIRST_LAYERS: u32 = 16;
/// Most different pictures at once.
pub(crate) const MAX_LAYERS: u32 = 256;
/// Side of one layer (px). Decals are seen small; a sharper one is a texture on a mesh.
pub(crate) const LAYER_SIZE: u32 = 256;

pub(crate) struct ImageLayers {
    texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    /// Layer of each texture (by its uid) and the frame it was last used, to evict the least recent.
    used: HashMap<u64, (u32, u64)>,
    /// `texture_edits` when the layers were filled: an edited texture keeps its uid, so every layer is redone.
    edits: u64,
    frame: u64,
    /// Bumped whenever the array is a new one: the frame bind group must follow.
    pub(crate) generation: u64,
    warned: bool,
}

impl ImageLayers {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let (texture, view) = create(device, FIRST_LAYERS);
        Self { texture, view, used: HashMap::new(), edits: 0, frame: 0, generation: 0, warned: false }
    }

    /// Once per frame, before the first [`Self::layer`]. `true` when every layer handed out before is void.
    pub(crate) fn begin(&mut self, assets: &Assets) -> bool {
        self.frame += 1;
        let edited = assets.texture_edits() != self.edits;
        if edited {
            self.edits = assets.texture_edits();
            self.used.clear();
        }
        edited
    }

    /// The layer holding texture `id`, uploading it first when it is new. `None` = no such image, or every layer is
    /// taken by other pictures of this frame.
    pub(crate) fn layer(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, assets: &Assets, id: TextureId) -> Option<u32> {
        let uid = assets.texture_uid(id);
        let frame = self.frame;
        if let Some(entry) = self.used.get_mut(&uid) {
            entry.1 = frame;
            return Some(entry.0);
        }
        let image = assets.texture(id)?;
        let layers = self.texture.depth_or_array_layers();
        let layer = if (self.used.len() as u32) < layers {
            (0..layers).find(|l| !self.used.values().any(|(used, _)| used == l))?
        } else {
            // Only a layer nothing of this frame uses may be replaced.
            let (&old, &(layer, used)) = self.used.iter().min_by_key(|(_, (_, used))| *used)?;
            if used != frame {
                self.used.remove(&old);
                layer
            } else if layers < MAX_LAYERS.min(device.limits().max_texture_array_layers) {
                self.grow(device, queue, layers * 2);
                layers
            } else {
                if !std::mem::replace(&mut self.warned, true) {
                    log::warn!("decals and lights use more than {layers} different images at once; the extra ones are left out");
                }
                return None;
            }
        };
        let pixels = if image.is_hdr() { resize(&image.clone().into_rgba8(), LAYER_SIZE) } else { resize(image, LAYER_SIZE) };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(LAYER_SIZE * 4), rows_per_image: Some(LAYER_SIZE) },
            wgpu::Extent3d { width: LAYER_SIZE, height: LAYER_SIZE, depth_or_array_layers: 1 },
        );
        self.used.insert(uid, (layer, frame));
        Some(layer)
    }

    /// A larger array with the same pictures in the same layers.
    fn grow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, layers: u32) {
        let (texture, view) = create(device, layers);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark image layers") });
        encoder.copy_texture_to_texture(self.texture.as_image_copy(), texture.as_image_copy(), self.texture.size());
        queue.submit([encoder.finish()]);
        self.texture = texture;
        self.view = view;
        self.generation += 1;
    }
}

fn create(device: &wgpu::Device, layers: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark image layers"),
        size: wgpu::Extent3d { width: LAYER_SIZE, height: LAYER_SIZE, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view =
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
    (texture, view)
}

/// Bilinear resize of an RGBA8 image to `side` x `side` (a decal stretches its image over the box anyway).
fn resize(image: &ImageData, side: u32) -> Vec<u8> {
    let (w, h) = (image.width.max(1), image.height.max(1));
    let px = |x: u32, y: u32, c: usize| -> f32 {
        let i = ((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize + c;
        image.pixels.get(i).copied().unwrap_or(0) as f32
    };
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        let fy = ((y as f32 + 0.5) * h as f32 / side as f32 - 0.5).max(0.0);
        let (y0, ty) = (fy.floor() as u32, fy.fract());
        for x in 0..side {
            let fx = ((x as f32 + 0.5) * w as f32 / side as f32 - 0.5).max(0.0);
            let (x0, tx) = (fx.floor() as u32, fx.fract());
            for c in 0..4 {
                let top = px(x0, y0, c) * (1.0 - tx) + px(x0 + 1, y0, c) * tx;
                let bottom = px(x0, y0 + 1, c) * (1.0 - tx) + px(x0 + 1, y0 + 1, c) * tx;
                out.push((top * (1.0 - ty) + bottom * ty).round() as u8);
            }
        }
    }
    out
}

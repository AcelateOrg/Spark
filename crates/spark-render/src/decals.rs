//! Projected decals on the GPU (see `spark_core::decal`).
//!
//! All decals of the world sit in one uniform buffer (group 0 binding 13) and their images in one texture array
//! (binding 14) of [`LAYERS`] layers of [`LAYER_SIZE`] pixels; the surface shader (`apply_decals` in `surface.wgsl`)
//! tests every opaque pixel against each box. Both bindings have a fixed size, so adding decals never rebuilds the frame
//! bind group. An image is resized on the CPU into its layer once and kept while a decal uses it; a decal whose image
//! does not fit (more than [`LAYERS`] different images at once) is drawn as its plain color, and the log says why.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use spark_core::decal::MAX_DECALS;
use spark_core::{Assets, ImageData, World};

/// Group 0 binding of the decal records.
pub(crate) const DECAL_BUFFER_BINDING: u32 = 13;
/// Group 0 binding of the decal images.
pub(crate) const DECAL_TEXTURE_BINDING: u32 = 14;
/// Distinct decal images at once: bullet holes, footprints and a few signs fit, and the array stays 4 MiB.
pub(crate) const LAYERS: u32 = 16;
/// Side of one image layer (px). Decals are seen small; a sharper one is a texture on a mesh.
pub(crate) const LAYER_SIZE: u32 = 256;

/// Matches `struct Decal` in spark-core/src/shaders/surface.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct DecalRecord {
    /// World to box (the unit box -0.5..0.5).
    box_from_world: [[f32; 4]; 4],
    /// Linear color times alpha coverage.
    color: [f32; 4],
    /// xyz = the facing direction, w = image layer (-1 = no image).
    normal: [f32; 4],
}

pub(crate) const BUFFER_SIZE: u64 = (MAX_DECALS * std::mem::size_of::<DecalRecord>()) as u64;
// Every GPU grants a 16 KiB uniform binding (wgpu's minimum `max_uniform_buffer_binding_size`); more decals need more.
const _: () = assert!(BUFFER_SIZE <= 16 * 1024);

pub(crate) struct Decals {
    pub(crate) buffer: wgpu::Buffer,
    array: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    /// Image layer of each texture (by its uid), and the frame it was last used, to evict the least recent.
    layers: HashMap<u64, (u32, u64)>,
    uploaded: Option<(u64, u64)>,
    /// `texture_edits` when the layers were filled: an edited texture keeps its uid, so every layer is redone.
    layers_edits: u64,
    frame: u64,
    /// Decals drawn this frame (the shader's loop bound).
    pub(crate) count: u32,
}

impl Decals {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark decals"),
            size: BUFFER_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let array = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark decal images"),
            size: wgpu::Extent3d { width: LAYER_SIZE, height: LAYER_SIZE, depth_or_array_layers: LAYERS },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view =
            array.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        Self { buffer, array, view, layers: HashMap::new(), uploaded: None, layers_edits: 0, frame: 0, count: 0 }
    }

    /// Uploads the decal records (and any new image) when the world's decals or textures changed.
    pub(crate) fn sync(&mut self, queue: &wgpu::Queue, world: &World) {
        self.frame += 1;
        let decals = &world.decals;
        self.count = decals.len().min(MAX_DECALS) as u32;
        let key = (decals.version(), world.assets.texture_edits());
        if self.uploaded == Some(key) {
            return;
        }
        self.uploaded = Some(key);
        if key.1 != self.layers_edits {
            self.layers_edits = key.1;
            self.layers.clear();
        }
        let mut records = Vec::with_capacity(decals.len());
        for d in decals.iter() {
            let layer = d.texture.and_then(|t| self.layer(queue, &world.assets, t));
            let n = d.normal.try_normalize().unwrap_or(spark_core::Vec3::Y);
            records.push(DecalRecord {
                box_from_world: d.box_from_world().to_cols_array_2d(),
                color: d.color.to_linear(),
                normal: [n.x, n.y, n.z, layer.map_or(-1.0, |l| l as f32)],
            });
        }
        if !records.is_empty() {
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&records));
        }
    }

    /// The layer holding texture `id`, uploading it into a free (or the least recently used) layer if needed.
    fn layer(&mut self, queue: &wgpu::Queue, assets: &Assets, id: spark_core::TextureId) -> Option<u32> {
        let uid = assets.texture_uid(id);
        let frame = self.frame;
        if let Some(entry) = self.layers.get_mut(&uid) {
            entry.1 = frame;
            return Some(entry.0);
        }
        let image = assets.texture(id)?;
        let layer = if (self.layers.len() as u32) < LAYERS {
            (0..LAYERS).find(|l| !self.layers.values().any(|(used, _)| used == l))?
        } else {
            // Only a layer no decal of this frame uses may be replaced.
            let (&old, &(layer, used)) = self.layers.iter().min_by_key(|(_, (_, used))| *used)?;
            if used == frame {
                log::warn!("decals use more than {LAYERS} different images at once; the extra ones are drawn as plain color");
                return None;
            }
            self.layers.remove(&old);
            layer
        };
        let pixels = resize(image, LAYER_SIZE);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.array,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(LAYER_SIZE * 4), rows_per_image: Some(LAYER_SIZE) },
            wgpu::Extent3d { width: LAYER_SIZE, height: LAYER_SIZE, depth_or_array_layers: 1 },
        );
        self.layers.insert(uid, (layer, frame));
        Some(layer)
    }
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

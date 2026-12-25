//! Keeps only the texture levels on the GPU that the picture needs.
//!
//! A large texture starts as a small copy. While the objects of a frame are listed, each says how fine a level its
//! textures need at its size on the screen, and the copies that are too coarse are made again from the image in memory
//! before anything is drawn. Levels nobody needs stay until the budget is full (`RenderSettings::texture_budget`).

use std::collections::HashMap;

use spark_core::texture_import::{self, TextureMips};
use spark_core::{Assets, ImageData, TextureId, World};
use wgpu::util::DeviceExt;

use crate::gpu_util::extent;
use crate::renderer::Renderer;
use crate::resources::{GpuTexture, MapRole};

/// Textures with a smaller side than this are always whole.
const SMALLEST: u32 = 512;
/// Longest side of the copy a large texture starts with.
const START: u32 = 64;
/// Bytes of sharper copies one frame may upload. A frame that is captured waits for all of them.
const FRAME_BYTES: u64 = 64 << 20;
/// Levels everything gets coarser at most when even the needed ones do not fit the budget.
const MAX_BIAS: f32 = 4.0;

/// A texture in one role; `None` = as a color.
type Key = (usize, Option<MapRole>);

/// The finest level of each texture that a part of the scene needs.
#[derive(Default)]
pub(crate) struct Wants(HashMap<Key, f32, crate::residency::Mixed>);

impl Wants {
    pub(crate) fn add(&mut self, texture: usize, role: Option<MapRole>, level: f32) {
        let level = if level.is_nan() { 0.0 } else { level };
        self.0.entry((texture, role)).and_modify(|l| *l = l.min(level)).or_insert(level);
    }
}

#[derive(Default)]
pub(crate) struct Stream {
    /// The finest level each texture needs, in this frame so far and in the one before.
    now: HashMap<Key, f32>,
    before: HashMap<Key, f32>,
    /// What the levels are made coarser by because the budget is too small.
    bias: f32,
    /// Frames until the bias may change again.
    rest: u32,
}

impl Stream {
    pub(crate) fn want(&mut self, texture: usize, role: Option<MapRole>, level: f32) {
        self.now.entry((texture, role)).and_modify(|l| *l = l.min(level)).or_insert(level);
    }

    /// Adds what a part of the scene needs.
    pub(crate) fn join(&mut self, wants: Wants) {
        for (key, level) in wants.0 {
            self.now.entry(key).and_modify(|l| *l = l.min(level)).or_insert(level);
        }
    }

    /// Asks for the whole texture where nobody said how much of it is needed.
    pub(crate) fn want_unknown(&mut self, texture: usize, role: Option<MapRole>) {
        self.now.entry((texture, role)).or_insert(f32::NEG_INFINITY);
    }
}

/// How large a surface is on the screen: enough to choose a texture level.
#[derive(Clone, Copy)]
pub(crate) struct OnScreen {
    /// Pixels per metre at the nearest point of the object.
    pub(crate) pixels: f32,
    /// Smallest share of a texture's sides per metre of the surface.
    pub(crate) density: f32,
}

impl OnScreen {
    /// The level at which a texel is about as large as a pixel, a half finer to be safe.
    pub(crate) fn level(self, assets: &Assets, texture: usize, tiling: spark_core::Vec2) -> f32 {
        let Some(image) = assets.texture(TextureId(texture as u32)) else { return 0.0 };
        let texels = (image.width as f32 * tiling.x.abs()).min(image.height as f32 * tiling.y.abs()) * self.density;
        (texels / self.pixels).log2() - 0.5
    }
}

/// Smallest share of a texture that covers a metre of the mesh, leaving out a tenth of the area with the most stretched
/// coordinates. 0 when a part of the surface shows a single texel: such a texture is a palette and must stay whole.
pub(crate) fn uv_density(data: &spark_core::mesh::MeshData, uv: impl Fn(usize) -> [f32; 2]) -> f32 {
    let step = (data.indices.len() / 3 / 2048).max(1);
    let mut parts: Vec<(f32, f32)> = Vec::new();
    for t in data.indices.as_chunks::<3>().0.iter().step_by(step) {
        let [a, b, c] = t.map(|i| i as usize);
        if a.max(b).max(c) >= data.vertices.len() {
            return 0.0;
        }
        let at = |i: usize| spark_core::Vec3::from(data.vertices[i].position);
        let uv = |i: usize| spark_core::Vec2::from(uv(i));
        let area = (at(b) - at(a)).cross(at(c) - at(a)).length() * 0.5;
        if area <= 0.0 || !area.is_finite() {
            continue;
        }
        let covered = (uv(b) - uv(a)).perp_dot(uv(c) - uv(a)).abs() * 0.5;
        parts.push(((covered / area).sqrt(), area));
    }
    parts.sort_by(|a, b| a.0.total_cmp(&b.0));
    if parts.first().is_none_or(|p| p.0 <= 0.0) {
        return 0.0;
    }
    let mut left = parts.iter().map(|p| p.1).sum::<f32>() * 0.1;
    for (density, area) in &parts {
        left -= area;
        if left <= 0.0 {
            return *density;
        }
    }
    parts.last().map_or(0.0, |p| p.0)
}

/// The coarsest level a copy may begin with: 0 for an image that is always whole.
fn start_level(image: &ImageData, blocks: bool) -> u32 {
    let (w, h) = (image.width, image.height);
    if image.is_hdr() || w.max(h) < SMALLEST || w.min(h) < 4 {
        return 0;
    }
    let mut level = 0;
    // Blocks need sides of whole blocks at the first level of a texture.
    while w.max(h) >> level > START
        && (!blocks || (w >> (level + 1)).is_multiple_of(4) && (h >> (level + 1)).is_multiple_of(4))
        && w.min(h) >> (level + 1) > 0
    {
        level += 1;
    }
    level
}

/// Where the images of level `level` and below begin in a chain that starts with the full image.
fn chain_offset(width: u32, height: u32, level: u32, block: Option<usize>) -> usize {
    texture_import::levels(width, height)
        .take(level as usize)
        .map(|(w, h)| match block {
            Some(bytes) => w.div_ceil(4) as usize * h.div_ceil(4) as usize * bytes,
            None => w as usize * h as usize * 4,
        })
        .sum()
}

/// A small picture of `image`: one texel per square of `1 << level`, the mean of a few of its texels.
fn thumbnail(image: &ImageData, level: u32) -> ImageData {
    let (w, h) = ((image.width >> level).max(1), (image.height >> level).max(1));
    let step = 1u32 << level;
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            for i in 0..16 {
                let (u, v) = (x * step + (i % 4) * step / 4, y * step + (i / 4) * step / 4);
                let p = image.pixel(u.min(image.width - 1), v.min(image.height - 1));
                for c in 0..4 {
                    sum[c] += u32::from(p[c]);
                }
            }
            pixels.extend(sum.map(|s| ((s + 8) / 16) as u8));
        }
    }
    ImageData::new(w, h, pixels)
}

impl Renderer {
    /// Whether textures may be on the GPU in part, and the level a new one starts with.
    pub(crate) fn first_level(&self, assets: &Assets, id: TextureId, role: Option<MapRole>) -> u32 {
        if !self.streaming || assets.is_render_target(id) {
            return 0;
        }
        let Some(image) = assets.texture(id).filter(|i| i.validate().is_ok()) else { return 0 };
        let max = self.device.limits().max_texture_dimension_2d;
        if image.width.max(image.height) > max {
            return 0;
        }
        let blocks = match role {
            None | Some(MapRole::SheenColor) => assets.texture_mips(id),
            Some(_) => assets.texture_data_mips(id),
        };
        start_level(image, blocks.is_some_and(|m| m.format != texture_import::Format::None))
    }

    /// A texture from a chain of levels in memory, without its `level` finest ones.
    pub(crate) fn chain_texture(
        &self,
        label: &str,
        image: &ImageData,
        format: wgpu::TextureFormat,
        mips: &TextureMips,
        level: u32,
    ) -> wgpu::Texture {
        let block = format.is_compressed().then(|| format.block_copy_size(None).unwrap_or(16) as usize);
        let (w, h) = ((image.width >> level).max(1), (image.height >> level).max(1));
        let at = chain_offset(image.width, image.height, level, block);
        let whole;
        let bytes = if block.is_some() {
            &mips.blocks[at..]
        } else if level == 0 {
            whole = [&image.pixels[..], &mips.rgba_tail[..]].concat();
            &whole[..]
        } else {
            &mips.rgba_tail[at - image.pixels.len()..]
        };
        self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                label: Some(label),
                size: extent((w, h)),
                mip_level_count: texture_import::levels(w, h).count() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytes,
        )
    }

    /// A texture whose levels the GPU makes, without its `level` finest ones. `start` = a rough small copy will do.
    pub(crate) fn drawn_texture(
        &self,
        label: &str,
        image: &ImageData,
        format: wgpu::TextureFormat,
        mode: crate::mips::MipMode,
        level: u32,
        start: bool,
    ) -> wgpu::Texture {
        let small;
        let (image, level) = if start && level > 0 {
            small = thumbnail(image, level);
            (&small, 0)
        } else {
            (image, level)
        };
        let whole = crate::mips::texture_with_mips(
            &self.device,
            &self.queue,
            &self.mip_gen,
            label,
            (image.width, image.height, 1),
            format,
            mode,
            &image.pixels,
        );
        if level == 0 { whole } else { self.without_levels(&whole, level) }
    }

    /// A copy of a texture without its `count` finest levels.
    fn without_levels(&self, texture: &wgpu::Texture, count: u32) -> wgpu::Texture {
        let (w, h) = ((texture.width() >> count).max(1), (texture.height() >> count).max(1));
        let small = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark texture"),
            size: extent((w, h)),
            mip_level_count: texture.mip_level_count() - count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: texture.format(),
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let (bw, bh) = texture.format().block_dimensions();
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark texture levels") });
        for level in 0..small.mip_level_count() {
            let at = |texture, mip_level| wgpu::TexelCopyTextureInfo {
                texture,
                mip_level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            };
            let size = extent(((w >> level).max(1).next_multiple_of(bw), (h >> level).max(1).next_multiple_of(bh)));
            encoder.copy_texture_to_texture(at(texture, level + count), at(&small, level), size);
        }
        self.queue.submit([encoder.finish()]);
        small
    }

    /// The copy a role uses, if there is one, and how many of its finest levels are missing.
    fn copy_level(&self, assets: &Assets, (t, role): Key) -> Option<(&wgpu::Texture, u32)> {
        let texture = match role {
            None => &self.textures.get(t)?.texture,
            Some(role) => self.data_textures.get(&(*self.texture_uids.get(t)?, role))?.texture(),
        };
        let image = assets.texture(TextureId(t as u32))?;
        Some((texture, (image.width / texture.width().max(1)).max(1).ilog2()))
    }

    fn put_color(&mut self, t: usize, texture: wgpu::Texture) {
        let old = &self.textures[t];
        let (has_alpha, fallback) = (old.has_alpha, old.fallback);
        let new = crate::assets::bind_texture(&self.device, &self.texture_layout, &self.texture_samplers, &self.flat_normal, texture);
        self.textures[t] = GpuTexture { has_alpha, fallback, ..new };
        for s in self.shaders.iter_mut().filter(|s| s.textures.contains(&Some(TextureId(t as u32)))) {
            // Bound again by `sync_shaders`.
            s.textures = [Some(TextureId(u32::MAX)); 2];
        }
        self.lut_bound = None;
    }

    /// Textures whose use on the screen is unknown: those of the 2D canvas and of custom shaders. They are whole.
    pub(crate) fn whole_textures(&mut self, world: &World) {
        if !self.streaming {
            return;
        }
        use spark_core::canvas::Layer;
        let mut ids: Vec<TextureId> = Vec::new();
        for layer in [Layer::Scene, Layer::Ui] {
            ids.extend(world.canvas.layer_data(layer).batches.iter().filter_map(|b| match b.texture {
                spark_core::canvas::CanvasTexture::Texture(id) => Some(id),
                _ => None,
            }));
        }
        ids.extend(world.canvas.particle_draws().iter().filter_map(|d| d.texture));
        for i in 0..world.assets.shader_count() {
            ids.extend(world.assets.shader(spark_core::ShaderId(i as u32)).into_iter().flat_map(|s| s.textures).flatten());
        }
        ids.sort_unstable_by_key(|id| id.0);
        ids.dedup();
        for id in ids {
            self.whole_texture(&world.assets, id);
        }
    }

    pub(crate) fn whole_texture(&mut self, assets: &Assets, id: TextureId) {
        let key = (id.0 as usize, None);
        if self.streaming && self.copy_level(assets, key).is_some_and(|(_, level)| level > 0) {
            self.sharpen(assets, key, 0);
            self.material_groups_changed();
        }
        self.stream.want(key.0, None, f32::NEG_INFINITY);
    }

    fn material_groups_changed(&mut self) {
        self.normal_mapped_groups.clear();
        self.sheen_groups.clear();
    }

    fn sharpen(&mut self, assets: &Assets, (t, role): Key, level: u32) {
        let id = TextureId(t as u32);
        match role {
            None => {
                let Some(image) = assets.texture(id) else { return };
                self.uploads += 1;
                let (texture, _) = self.color_texture(assets, id, image, level, false);
                self.put_color(t, texture);
            }
            Some(role) => {
                self.data_textures.remove(&(self.texture_uids[t], role));
                self.make_data_texture(assets, t, role, level, false);
            }
        }
    }

    /// Brings the copies in line with what this view needs. `still`: a picture is taken, nothing may be missing.
    pub(crate) fn stream_textures(&mut self, world: &World, still: bool) {
        let assets = &world.assets;
        let bias = if still { 0.0 } else { self.stream.bias };
        let mut changed = false;
        // The largest gap first; of equals the one asked for by the lower number, so that runs repeat.
        let mut coarse: Vec<(u32, Key, u32)> = Vec::new();
        for (&key, &level) in &self.stream.now {
            let first = self.first_level(assets, TextureId(key.0 as u32), key.1);
            let level = ((level + bias).floor().max(0.0) as u32).min(first);
            match self.copy_level(assets, key) {
                Some((_, has)) if has > level => coarse.push((has - level, key, level)),
                None if key.1.is_some() => coarse.push((u32::MAX, key, level)),
                _ => {}
            }
        }
        let role = |r: Option<MapRole>| r.map_or(0, |r| r as u32 + 1);
        coarse.sort_unstable_by_key(|&(gap, key, _)| (std::cmp::Reverse(gap), key.0, role(key.1)));
        let mut bytes = 0;
        for (gap, key, level) in coarse {
            let full = !still && bytes >= FRAME_BYTES;
            if full && gap != u32::MAX {
                continue;
            }
            if full {
                // Something has to be there. The rest comes in the next frames.
                let level = self.first_level(assets, TextureId(key.0 as u32), key.1);
                if let (Some(role), false) = (key.1, self.texture_uids.get(key.0).is_none()) {
                    self.make_data_texture(assets, key.0, role, level, true);
                }
            } else {
                self.sharpen(assets, key, level);
                bytes += self.copy_level(assets, key).map_or(0, |(t, _)| crate::assets::texture_payload(t));
            }
            changed = true;
        }
        if !self.shot.extra {
            changed |= self.keep_budget(world);
        }
        if changed {
            self.material_groups_changed();
        }
    }

    /// Drops levels nobody needs while the textures take more than the budget. Ends the frame of [`Stream`].
    fn keep_budget(&mut self, world: &World) -> bool {
        let assets = &world.assets;
        let budget = u64::from(world.render.texture_budget) << 20;
        let now = std::mem::take(&mut self.stream.now);
        let before = std::mem::replace(&mut self.stream.before, now);
        self.stream.rest = self.stream.rest.saturating_sub(1);
        if !self.streaming {
            return false;
        }
        let colors = self.textures.iter().map(|t| crate::assets::texture_payload(&t.texture));
        let data = self.data_textures.values().map(|v| crate::assets::texture_payload(v.texture()));
        let mut used: u64 = colors.chain(data).sum();
        if used <= budget {
            if used * 10 < budget * 7 && self.stream.bias > 0.0 && self.stream.rest == 0 {
                self.stream.bias = (self.stream.bias - 0.25).max(0.0);
                self.stream.rest = 30;
            }
            return false;
        }
        let uids: HashMap<u64, usize> = self.texture_uids.iter().enumerate().map(|(t, uid)| (*uid, t)).collect();
        let keys = (0..self.textures.len()).map(|t| (t, None));
        let keys = keys.chain(self.data_textures.keys().filter_map(|(uid, role)| Some((*uids.get(uid)?, Some(*role)))));
        let mut spare: Vec<(u32, u64, Key)> = keys
            .filter_map(|key| {
                let (texture, has) = self.copy_level(assets, key)?;
                let first = self.first_level(assets, TextureId(key.0 as u32), key.1);
                let need = [&self.stream.before, &before].into_iter().filter_map(|w| w.get(&key)).fold(f32::INFINITY, |a, b| a.min(*b));
                let need = ((need + self.stream.bias).floor().clamp(0.0, 16.0) as u32).min(first);
                (need > has).then(|| (need - has, crate::assets::texture_payload(texture), key))
            })
            .collect();
        spare.sort_unstable_by_key(|&(levels, bytes, key)| (std::cmp::Reverse(levels), std::cmp::Reverse(bytes), key.0));
        let changed = !spare.is_empty();
        for (levels, bytes, key) in spare {
            if used <= budget / 10 * 9 {
                break;
            }
            let Some((texture, _)) = self.copy_level(assets, key) else { continue };
            let small = self.without_levels(texture, levels);
            used = used - bytes + crate::assets::texture_payload(&small);
            match key.1 {
                None => self.put_color(key.0, small),
                Some(role) => {
                    self.data_textures.insert((self.texture_uids[key.0], role), small.create_view(&Default::default()));
                }
            }
        }
        // Everything left is needed: be content with less of it.
        if used > budget && self.stream.rest == 0 && self.stream.bias < MAX_BIAS {
            self.stream.bias += 0.25;
            self.stream.rest = 8;
        }
        changed
    }
}

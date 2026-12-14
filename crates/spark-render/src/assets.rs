//! Uploads `Assets` (meshes, textures, cubemaps) to the GPU and keeps them in sync.

use std::collections::HashMap;

use spark_core::texture_import::{self, TextureMips};
use spark_core::{Assets, Color, CubemapId, ImageData, MeshId, TextureId};
use wgpu::util::DeviceExt;

use crate::consts::*;
use crate::gpu_util::*;
use crate::renderer::*;
use crate::resources::*;

impl Renderer {
    /// Asset generations, mesh/texture uids and skin sources are local to a world. Reusing an editor renderer for a
    /// different world must not feed its first capture the old world's geometry, cubemap or material bindings.
    pub(crate) fn forget_world_assets(&mut self) {
        self.meshes.clear();
        self.wire_edges.clear();
        self.mesh_uids.clear();
        self.textures.clear();
        self.texture_uids.clear();
        self.cubemaps.clear();
        self.cubemap_uids.clear();
        self.data_textures.clear();
        self.normal_mapped_groups.clear();
        self.sheen_groups.clear();
        self.shaders.clear();
        self.skinning = None;
        self.ibl.key = None;
        self.ibl.last_frame = None;
        self.frame_group_stale = true;
    }

    /// GPU payload bytes currently owned for game meshes and textures, including mip levels.
    /// Render targets, pipeline state and device allocator overhead are tracked separately.
    pub fn asset_memory_bytes(&self) -> (u64, u64) {
        let meshes = self
            .meshes
            .iter()
            .flatten()
            .map(|mesh| mesh.vertices.size() + mesh.indices.size() + mesh.sheen_uvs.as_ref().map_or(0, wgpu::Buffer::size))
            .sum();
        let textures = self
            .textures
            .iter()
            .map(|texture| &texture.texture)
            .chain(self.cubemaps.iter().map(|cube| cube.view.texture()))
            .chain(self.data_textures.values().map(wgpu::TextureView::texture))
            .map(texture_payload)
            .sum();
        (meshes, textures)
    }

    /// One end-of-run snapshot: live allocations and reserved blocks in this device's wgpu allocator.
    /// This can include host-visible memory. It is not physical VRAM usage, an OS budget or a peak.
    /// Generating the report walks live allocations, so keep it outside the measured frame loop.
    pub fn allocator_memory_bytes(&self) -> Option<(u64, u64)> {
        self.device.generate_allocator_report().map(|report| (report.total_allocated_bytes, report.total_reserved_bytes))
    }

    /// Uploads meshes/textures added to `assets` since the last frame.
    pub(crate) fn sync_assets(&mut self, assets: &Assets, frame: u64) {
        // After a reload the ids are new, but what was loaded from unchanged files is the same data: its GPU copy stays.
        let (mut old_meshes, mut old_textures, mut old_cubemaps) = (HashMap::new(), HashMap::new(), HashMap::new());
        let key = (assets.generation(), assets.binding_rollbacks());
        if key != self.asset_binding_key {
            if key.0 != self.asset_binding_key.0 {
                old_meshes = self.mesh_uids.drain(..).zip(self.meshes.drain(..)).collect();
            }
            old_textures = self.texture_uids.drain(..).zip(self.textures.drain(..)).collect();
            old_cubemaps = self.cubemap_uids.drain(..).zip(self.cubemaps.drain(..)).collect();
            // The shader bindings and the sky refer to the old numbers.
            self.frame_group_key = (None, None, None, 0, 0, 0);
            self.frame_group_stale = true;
            self.normal_mapped_groups.clear();
            self.sheen_groups.clear();
            self.shaders.clear();
            self.asset_binding_key = key;
        }
        // A staged rollback can remove the tail without changing the level generation.
        // Match the CPU slot count now: a later append does not bump mesh_edits, and
        // would otherwise leave a reused slot empty until an unrelated in-place edit.
        self.meshes.truncate(assets.mesh_count());
        self.mesh_uids.truncate(assets.mesh_count());
        while self.meshes.len() < assets.mesh_count() {
            // loop condition guarantees mesh id < assets.mesh_count().
            let id = MeshId(self.meshes.len() as u32);
            let Some(data) = assets.mesh(id) else {
                self.mesh_uids.push(0);
                self.meshes.push(None);
                continue;
            };
            let uid = assets.mesh_uid(id);
            self.mesh_uids.push(uid);
            if let Some(gpu) = old_meshes.remove(&uid) {
                self.meshes.push(gpu);
                continue;
            }
            self.uploads += 1;
            let gpu = upload_mesh(&self.device, data, assets.mesh_version(id), assets.mesh_sheen_uvs(id));
            self.meshes.push(gpu);
        }
        // Meshes edited in place (skinned models, procedural edits): rewrite their buffers, or make new ones when the
        // size changed or the mesh was empty at upload.
        if assets.mesh_edits() != self.mesh_edits {
            self.mesh_edits = assets.mesh_edits();
            for (i, slot) in self.meshes.iter_mut().enumerate() {
                let id = MeshId(i as u32);
                let version = assets.mesh_version(id);
                // A free-list slot can be reused between frames, even for an identically sized mesh.
                let uid = assets.mesh_uid(id);
                let same_mesh = self.mesh_uids[i] == uid;
                self.mesh_uids[i] = uid;
                if same_mesh && slot.as_ref().is_some_and(|g| g.version == version) {
                    continue;
                }
                let Some(data) = assets.mesh(id).filter(|d| !d.vertices.is_empty() && !d.indices.is_empty()) else {
                    *slot = None; // freed or emptied
                    continue;
                };
                match slot {
                    Some(gpu) if gpu.vertex_count == data.vertices.len() && gpu.index_count as usize == data.indices.len() => {
                        // CPU skinning and morphs update a mesh in place. Keep last frame's positions before the upload.
                        if same_mesh && let Some(h) = &mut self.taa {
                            let key = crate::motion::Source::Mesh(uid);
                            h.motion.before_write(&self.device, key, &mut gpu.vertices, frame);
                        }
                        gpu.version = version;
                        gpu.grid = None;
                        // A CPU pose changes positions and normals, not vertex order.
                        // UVs are immutable within a mesh UID; never allocate a new
                        // buffer per animation frame. A resized mesh can lose its stream.
                        let uvs = assets.mesh_sheen_uvs(id);
                        if !same_mesh || gpu.sheen_uvs.is_some() != uvs.is_some() {
                            gpu.sheen_uvs = upload_sheen_uvs(&self.device, uvs);
                        }
                        gpu.has_alpha = data.vertices.iter().any(|v| v.color[3] < 1.0);
                        self.queue.write_buffer(&gpu.vertices, 0, bytemuck::cast_slice(&data.vertices));
                        self.queue.write_buffer(&gpu.indices, 0, bytemuck::cast_slice(&data.indices));
                    }
                    _ => *slot = upload_mesh(&self.device, data, version, assets.mesh_sheen_uvs(id)),
                }
            }
        }
        let max = self.device.limits().max_texture_dimension_2d;
        while self.textures.len() < assets.texture_count() {
            // loop condition guarantees texture id < assets.texture_count().
            let id = TextureId(self.textures.len() as u32);
            let Some(image) = assets.texture(id) else { break };
            let uid = assets.texture_uid(id);
            self.texture_uids.push(uid);
            if let Some(gpu) = old_textures.remove(&uid) {
                self.textures.push(gpu);
                continue;
            }
            let path = assets.texture_path(id);
            let gpu = self.upload_image(image, assets.texture_mips(id), path.as_deref());
            self.textures.push(gpu);
        }
        if assets.texture_edits() != self.texture_edits {
            self.texture_edits = assets.texture_edits();
            self.replace_textures(assets);
        }
        if !old_textures.is_empty() {
            let alive: std::collections::HashSet<u64> = self.texture_uids.iter().copied().collect();
            self.data_textures.retain(|(uid, _), _| alive.contains(uid));
        }
        while self.cubemaps.len() < assets.cubemap_count() {
            // loop condition guarantees cubemap id < assets.cubemap_count().
            let id = CubemapId(self.cubemaps.len() as u32);
            let Some(faces) = assets.cubemap(id) else { break };
            let uid = assets.cubemap_uid(id);
            self.cubemap_uids.push(uid);
            if let Some(gpu) = old_cubemaps.remove(&uid) {
                self.cubemaps.push(gpu);
                continue;
            }
            self.uploads += 1;
            let invalid = faces.iter().find_map(|f| f.validate().err());
            let gpu = if invalid.is_some() || faces[0].width > max {
                match &invalid {
                    Some(e) => log::error!("cubemap is invalid ({e}); using white"),
                    None => log::error!("cubemap faces {0}x{0} are too big (max {1}); using white", faces[0].width, max),
                }
                upload_cube(&self.device, &self.queue, &self.mip_gen, &std::array::from_fn(|_| ImageData::solid(Color::WHITE)))
            } else {
                upload_cube(&self.device, &self.queue, &self.mip_gen, faces)
            };
            self.cubemaps.push(gpu);
        }
    }
}

fn texture_payload(texture: &wgpu::Texture) -> u64 {
    let format = texture.format();
    let (bw, bh) = format.block_dimensions();
    let bytes = u64::from(format.block_copy_size(None).unwrap_or(0));
    let layers = u64::from(texture.depth_or_array_layers());
    (0..texture.mip_level_count())
        .map(|level| {
            let w = (texture.width() >> level).max(1).div_ceil(bw);
            let h = (texture.height() >> level).max(1).div_ceil(bh);
            u64::from(w) * u64::from(h) * bytes * layers
        })
        .sum()
}

/// The GPU upload plan of one imported mip chain, and why it is not the compressed one when the device cannot
/// sample that format.
pub(crate) struct PackedUpload {
    pub(crate) format: wgpu::TextureFormat,
    /// None when the chain is uploaded as stored; otherwise why the pixels go up uncompressed.
    pub(crate) fallback: Option<&'static str>,
}

/// Why an imported block chain is uploaded as uncompressed pixels: the device has no BC sampler at all.
pub(crate) const NO_BC_SUPPORT: &str = "device has no BC texture support";

/// The upload plan for an imported chain: its block format when the device can sample it, the uncompressed pixels
/// otherwise. Pure, so every outcome is unit-tested without a device.
pub(crate) fn packed_upload(format: texture_import::Format, bc_supported: bool) -> PackedUpload {
    use texture_import::Format;
    match (format, bc_supported) {
        (Format::Bc3, true) => PackedUpload { format: wgpu::TextureFormat::Bc3RgbaUnormSrgb, fallback: None },
        (Format::Bc7, true) => PackedUpload { format: wgpu::TextureFormat::Bc7RgbaUnormSrgb, fallback: None },
        // BC5 keeps a normal's x and y: linear data, not sRGB colour.
        (Format::Bc5, true) => PackedUpload { format: wgpu::TextureFormat::Bc5RgUnorm, fallback: None },
        // Nothing was encoded (or no codec covers the size): the stored pixels are sRGB colour.
        (Format::None, _) => PackedUpload { format: wgpu::TextureFormat::Rgba8UnormSrgb, fallback: None },
        // No BC support: the uncompressed chain goes up as stored. A BC5 chain is linear, so is its fallback.
        (Format::Bc5, false) => PackedUpload { format: wgpu::TextureFormat::Rgba8Unorm, fallback: Some(NO_BC_SUPPORT) },
        (Format::Bc3 | Format::Bc7, false) => PackedUpload { format: wgpu::TextureFormat::Rgba8UnormSrgb, fallback: Some(NO_BC_SUPPORT) },
    }
}

impl Renderer {
    /// The shared colour slot feeds albedo, emissive, sprites and custom textures. Linear maps get
    /// separate views via `ensure_data_texture`, even when the material uses the same id twice.
    fn upload_image(&mut self, image: &ImageData, imported: Option<&TextureMips>, path: Option<&str>) -> GpuTexture {
        self.uploads += 1;
        let max = self.device.limits().max_texture_dimension_2d;
        let invalid = image.validate().err();
        if invalid.is_some() || image.width == 0 || image.height == 0 || image.width > max || image.height > max {
            match &invalid {
                Some(e) => log::error!("texture is invalid ({e}); using magenta"),
                None => log::error!("texture {}x{} is not supported (max {max}x{max}); using magenta", image.width, image.height),
            }
            let magenta = ImageData::solid(Color::hex(0xff00ff));
            upload_texture(
                &self.device,
                &self.queue,
                &self.texture_layout,
                &self.texture_samplers,
                &self.flat_normal,
                &magenta,
                COLOR_FORMAT,
                None,
            )
        } else if let Some(mips) = imported {
            let packed = mips.format != texture_import::Format::None && !mips.blocks.is_empty();
            let bc = self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
            let plan = packed_upload(if packed { mips.format } else { texture_import::Format::None }, bc);
            if let Some(reason) = plan.fallback {
                log::warn!(
                    "texture '{}' is stored as {}, but the {reason}: uploading uncompressed pixels",
                    path.unwrap_or("<runtime image>"),
                    mips.format.label()
                );
            }
            // Neither the XY blocks nor the normalized vector tail are colour. Keep the original
            // blue and alpha and build sRGB mips as for a source image without an import cache.
            if mips.format.two_channel() {
                let mut color = self.upload_color(image);
                color.fallback = plan.fallback;
                return color;
            }
            let compressed = packed && plan.fallback.is_none();
            let rgba;
            let format = plan.format;
            let bytes = if compressed {
                mips.blocks.as_slice()
            } else {
                rgba = [&image.pixels[..], &mips.rgba_tail[..]].concat();
                rgba.as_slice()
            };
            let texture = self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: Some("spark imported texture"),
                    size: extent((image.width, image.height)),
                    mip_level_count: texture_import::levels(image.width, image.height).count() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                bytes,
            );
            let mut gpu = bind_texture(&self.device, &self.texture_layout, &self.texture_samplers, &self.flat_normal, texture);
            gpu.fallback = plan.fallback;
            gpu
        } else {
            self.upload_color(image)
        }
    }

    fn upload_color(&self, image: &ImageData) -> GpuTexture {
        upload_texture(
            &self.device,
            &self.queue,
            &self.texture_layout,
            &self.texture_samplers,
            &self.flat_normal,
            image,
            COLOR_FORMAT,
            Some(&self.mip_gen),
        )
    }

    /// Textures that were freed: their GPU copy goes, with everything that holds on to it.
    fn replace_textures(&mut self, assets: &Assets) {
        // A replaced or freed cubemap (a re-baked atmosphere sky) is uploaded again into its own slot: the old GPU
        // cube is dropped instead of piling up.
        for i in 0..self.cubemaps.len() {
            let id = CubemapId(i as u32);
            let uid = assets.cubemap_uid(id);
            if self.cubemap_uids.get(i) == Some(&uid) {
                continue;
            }
            let Some(faces) = assets.cubemap(id) else { continue };
            if faces.iter().any(|f| f.validate().is_err()) {
                continue;
            }
            self.uploads += 1;
            self.cubemaps[i] = upload_cube(&self.device, &self.queue, &self.mip_gen, faces);
            self.cubemap_uids[i] = uid;
        }
        for i in 0..self.textures.len() {
            let id = TextureId(i as u32);
            let uid = assets.texture_uid(id);
            if self.texture_uids[i] == uid {
                continue;
            }
            let Some(image) = assets.texture(id) else { continue };
            let path = assets.texture_path(id);
            let gpu = self.upload_image(image, assets.texture_mips(id), path.as_deref());
            self.textures[i] = gpu;
            let old = std::mem::replace(&mut self.texture_uids[i], uid);
            self.data_textures.retain(|(u, _), _| *u != old);
            self.normal_mapped_groups.clear();
            self.sheen_groups.clear();
            for s in self.shaders.iter_mut().filter(|s| s.textures.contains(&Some(id))) {
                // Bound again by `sync_shaders`.
                s.textures = [Some(TextureId(u32::MAX)); 2];
            }
        }
    }
}

/// Only BC5 needs the surface shader to reconstruct the normal's z component. Its RGBA
/// fallback already contains z. ORM maps must not reuse either kind of normal mip.
#[derive(Debug, PartialEq, Eq)]
enum DataMipUpload<'a> {
    Bc5(&'a [u8]),
    RgbaTail(&'a [u8]),
    Generate(crate::mips::MipMode),
}

fn data_mip_upload(assets: &Assets, id: TextureId, role: MapRole, bc_supported: bool) -> DataMipUpload<'_> {
    use texture_import::Format;
    if role != MapRole::SheenColor
        && let Some(mips) = assets.texture_data_mips(id)
    {
        match (mips.format, role) {
            (Format::Bc5, MapRole::Normal) if bc_supported && !mips.blocks.is_empty() => {
                return DataMipUpload::Bc5(&mips.blocks);
            }
            // Runtime atlases author these levels per tile to prevent seams at every repeat.
            (Format::None, _) | (Format::Bc5, MapRole::Normal) if !mips.rgba_tail.is_empty() => {
                return DataMipUpload::RgbaTail(&mips.rgba_tail);
            }
            _ => {}
        }
    }
    DataMipUpload::Generate(match role {
        MapRole::Normal => crate::mips::MipMode::Normal,
        MapRole::Data | MapRole::SheenColor => crate::mips::MipMode::Data,
    })
}

impl Renderer {
    /// A role-specific copy when the ordinary color mips would mix independent channels.
    pub(crate) fn ensure_data_texture(&mut self, assets: &Assets, texture: Option<usize>, role: MapRole) {
        let Some(t) = texture else { return };
        let key = (self.texture_uids[t], role);
        if self.data_textures.contains_key(&key) {
            return;
        }
        let max = self.device.limits().max_texture_dimension_2d;
        let Some(image) = assets.texture(TextureId(t as u32)).filter(|i| i.validate().is_ok() && i.width > 0 && i.height > 0) else {
            return;
        };
        if image.width > max || image.height > max {
            return;
        }
        self.uploads += 1;
        let bc = self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let rgba;
        let (format, bytes) = match data_mip_upload(assets, TextureId(t as u32), role, bc) {
            DataMipUpload::Bc5(blocks) => (wgpu::TextureFormat::Bc5RgUnorm, blocks),
            DataMipUpload::RgbaTail(tail) => {
                rgba = [&image.pixels[..], tail].concat();
                (DATA_FORMAT, rgba.as_slice())
            }
            DataMipUpload::Generate(mode) => {
                let texture = crate::mips::texture_with_mips(
                    &self.device,
                    &self.queue,
                    &self.mip_gen,
                    "spark data texture",
                    (image.width, image.height, 1),
                    if role == MapRole::SheenColor { COLOR_FORMAT } else { DATA_FORMAT },
                    mode,
                    &image.pixels,
                );
                self.data_textures.insert(key, texture.create_view(&Default::default()));
                return;
            }
        };
        let texture = self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                label: Some("spark data texture"),
                size: extent((image.width, image.height)),
                mip_level_count: texture_import::levels(image.width, image.height).count() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytes,
        );
        self.data_textures.insert(key, texture.create_view(&Default::default()));
    }

    /// Textures that went up as uncompressed pixels because the device cannot sample their imported block chain:
    /// (texture id index, reason). Report each source once, not once per material role. The
    /// separate colour copy of a normal map is not a device fallback.
    pub fn uncompressed_fallbacks(&self) -> Vec<(u32, &'static str)> {
        self.textures.iter().enumerate().filter_map(|(index, texture)| texture.fallback.map(|reason| (index as u32, reason))).collect()
    }

    /// Rebuild z only for an actual two-channel normal. On a cold cache the batch is built
    /// before the texture is uploaded, so use the same decision as `ensure_data_texture`.
    pub(crate) fn normal_map_is_two_channel(&self, assets: &Assets, texture: Option<usize>) -> bool {
        let Some(t) = texture else { return false };
        let id = TextureId(t as u32);
        if let Some(view) = self.data_textures.get(&(assets.texture_uid(id), MapRole::Normal)) {
            return view.texture().format() == wgpu::TextureFormat::Bc5RgUnorm;
        }
        let bc = self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        matches!(data_mip_upload(assets, id, MapRole::Normal, bc), DataMipUpload::Bc5(_))
    }
}

/// Full mip chain of a data texture on the CPU: plain averages, normals as vectors. The reference the GPU chains are
/// tested against.
#[cfg(test)]
pub(crate) fn data_mips(image: &ImageData, role: MapRole) -> (u32, Vec<u8>) {
    let (mut w, mut h) = (image.width as usize, image.height as usize);
    let levels = 32 - (w.max(h) as u32).leading_zeros();
    let mut out = image.pixels.clone();
    let mut cur: Vec<f32> = image.pixels.iter().map(|b| f32::from(*b) / 255.0).collect();
    for _ in 1..levels {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = vec![0.0f32; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0.0f32; 4];
                for (sx, sy) in [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)] {
                    let p = &cur[(sy.min(h - 1) * w + sx.min(w - 1)) * 4..][..4];
                    for c in 0..4 {
                        acc[c] += p[c] * 0.25;
                    }
                }
                if role == MapRole::Normal {
                    let n = spark_core::Vec3::new(acc[0], acc[1], acc[2]) * 2.0 - 1.0;
                    let n = n.normalize_or(spark_core::Vec3::Z) * 0.5 + 0.5;
                    acc[..3].copy_from_slice(&n.to_array());
                }
                next[(y * nw + x) * 4..][..4].copy_from_slice(&acc);
            }
        }
        out.extend(next.iter().map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8));
        cur = next;
        (w, h) = (nw, nh);
    }
    (levels, out)
}

/// Uploads six square faces (+X, -X, +Y, -Y, +Z, -Z) with a full mip chain each.
pub(crate) fn upload_cube(device: &wgpu::Device, queue: &wgpu::Queue, mip_gen: &crate::mips::MipGen, faces: &[ImageData; 6]) -> GpuCube {
    let size = faces[0].width;
    let data: Vec<u8> = faces.iter().flat_map(|f| f.pixels.iter().copied()).collect();
    let texture = crate::mips::texture_with_mips(
        device,
        queue,
        mip_gen,
        "spark sky cubemap",
        (size, size, 6),
        COLOR_FORMAT,
        crate::mips::MipMode::Color,
        &data,
    );
    let mips = texture.mip_level_count();
    let view =
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });
    GpuCube { view, mips }
}

#[allow(clippy::too_many_arguments)] // too many arguments mirror the GPU API: each is a distinct wgpu resource; bundling them into a one-use struct would only move the list
pub(crate) fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    samplers: &[wgpu::Sampler; 4],
    flat: &crate::resources::FlatMaps,
    image: &ImageData,
    format: wgpu::TextureFormat,
    mips: Option<&crate::mips::MipGen>,
) -> GpuTexture {
    let texture = match mips {
        // A full chain is drawn on the GPU (colors only: `format` is the sRGB color format then).
        Some(mip_gen) => crate::mips::texture_with_mips(
            device,
            queue,
            mip_gen,
            "spark texture",
            (image.width, image.height, 1),
            format,
            crate::mips::MipMode::Color,
            &image.pixels,
        ),
        None => device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("spark texture"),
                size: extent((image.width, image.height)),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &image.pixels,
        ),
    };
    let mut gpu = bind_texture(device, layout, samplers, flat, texture);
    // One scan at upload, not per draw. Fully opaque RGBA8 stays opaque at every generated mip.
    gpu.has_alpha = image.pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
    gpu
}

fn bind_texture(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    samplers: &[wgpu::Sampler; 4],
    flat: &crate::resources::FlatMaps,
    texture: wgpu::Texture,
) -> GpuTexture {
    let view = texture.create_view(&Default::default());
    let bind_group = |sampler: &wgpu::Sampler| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark texture"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&flat.normal) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&flat.orm) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&flat.white) },
            ],
        })
    };
    GpuTexture {
        // Explicit imported mips (including block-compressed alpha) need a true texture lookup.
        has_alpha: true,
        nearest: bind_group(&samplers[0]),
        linear: bind_group(&samplers[1]),
        nearest_clamp: bind_group(&samplers[2]),
        linear_clamp: bind_group(&samplers[3]),
        texture,
        view,
        // The caller sets it when the upload fell back to pixels (`upload_image`).
        fallback: None,
    }
}

/// Full mip chain on the CPU (box filter in linear space, sRGB RGBA8): the reference the GPU chains are tested against.
///
/// Each level is made from the 8-bit level above it, on all cores: no float copy of the image (an 8192x8192 texture used
/// to take a gigabyte of floats and seconds of one core).
#[cfg(test)]
pub(crate) fn build_mips(image: &ImageData) -> (u32, std::borrow::Cow<'_, [u8]>) {
    let (mut w, mut h) = (image.width as usize, image.height as usize);
    let levels = 32 - (w.max(h) as u32).leading_zeros();
    if levels <= 1 {
        return (1, std::borrow::Cow::Borrowed(&image.pixels[..]));
    }
    let to_lin: [f32; 256] = std::array::from_fn(|i| (i as f32 / 255.0).powf(2.2));
    let mut total = 0;
    let (mut tw, mut th) = (w, h);
    for _ in 0..levels {
        total += tw * th * 4;
        (tw, th) = ((tw / 2).max(1), (th / 2).max(1));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&image.pixels);
    let mut start = 0;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
    for _ in 1..levels {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let next = out.len();
        out.resize(next + nw * nh * 4, 0);
        let (done, dst) = out.split_at_mut(next);
        let src = &done[start..start + w * h * 4];
        let rows = nh.div_ceil(threads).max(1);
        let lin = &to_lin;
        std::thread::scope(|scope| {
            for (n, chunk) in dst.chunks_mut(rows * nw * 4).enumerate() {
                let mut work = move || downsample_rows(src, (w, h), chunk, nw, n * rows, lin);
                // Small levels are not worth a thread.
                if nw * nh < 64 * 64 {
                    work();
                } else {
                    scope.spawn(work);
                }
            }
        });
        start = next;
        (w, h) = (nw, nh);
    }
    (levels, std::borrow::Cow::Owned(out))
}

#[cfg(test)]
/// Rows `first..` of the level below `src` (`w` x `h`, RGBA8 sRGB) into `dst` (whole rows of `nw` pixels).
fn downsample_rows(src: &[u8], (w, h): (usize, usize), dst: &mut [u8], nw: usize, first: usize, to_lin: &[f32; 256]) {
    let enc = |v: f32| (v.max(0.0).powf(1.0 / 2.2) * 255.0 + 0.5).min(255.0) as u8;
    for (r, row) in dst.chunks_mut(nw * 4).enumerate() {
        let y = first + r;
        for x in 0..nw {
            let mut acc = [0.0f32; 4];
            let mut wsum = 0.0;
            for (sx, sy) in [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)] {
                let (sx, sy) = (sx.min(w - 1), sy.min(h - 1));
                let p = &src[(sy * w + sx) * 4..][..4];
                // alpha-weighted color so transparent texels don't bleed dark fringes
                let a = (p[3] as f32 / 255.0).max(1e-4);
                for c in 0..3 {
                    acc[c] += to_lin[p[c] as usize] * a;
                }
                acc[3] += p[3] as f32 / 255.0;
                wsum += a;
            }
            let o = &mut row[x * 4..][..4];
            for c in 0..3 {
                o[c] = enc(acc[c] / wsum);
            }
            o[3] = (acc[3] / 4.0 * 255.0 + 0.5).min(255.0) as u8;
        }
    }
}

fn upload_sheen_uvs(device: &wgpu::Device, uvs: Option<&[[f32; 4]]>) -> Option<wgpu::Buffer> {
    let uvs = uvs?;
    Some(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("spark fabric UVs"),
        contents: bytemuck::cast_slice(uvs),
        usage: wgpu::BufferUsages::VERTEX,
    }))
}

/// GPU buffers of a mesh; `None` for an empty one.
fn upload_mesh(device: &wgpu::Device, data: &spark_core::mesh::MeshData, version: u64, uvs: Option<&[[f32; 4]]>) -> Option<GpuMesh> {
    (!data.vertices.is_empty() && !data.indices.is_empty()).then(|| GpuMesh {
        sheen_uvs: upload_sheen_uvs(device, uvs),
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spark vertices"),
            contents: bytemuck::cast_slice(&data.vertices),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spark indices"),
            contents: bytemuck::cast_slice(&data.indices),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        }),
        index_count: data.indices.len() as u32,
        grid: None,
        vertex_count: data.vertices.len(),
        has_alpha: data.vertices.iter().any(|v| v.color[3] < 1.0),
        version,
    })
}

#[cfg(test)]
mod mip_tests {
    use super::*;

    /// Full mip chain on the CPU (box filter in linear space, sRGB RGBA8): the reference the GPU chains are tested against.
    fn reference_mips(image: &ImageData) -> (u32, std::borrow::Cow<'_, [u8]>) {
        let (mut w, mut h) = (image.width as usize, image.height as usize);
        let levels = 32 - (w.max(h) as u32).leading_zeros();
        if levels <= 1 {
            return (1, std::borrow::Cow::Borrowed(&image.pixels[..]));
        }
        let to_lin: Vec<f32> = (0..256).map(|i| (i as f32 / 255.0).powf(2.2)).collect();
        let mut out = image.pixels.clone();
        let mut cur: Vec<f32> = image
            .pixels
            .chunks(4)
            .flat_map(|p| [to_lin[p[0] as usize], to_lin[p[1] as usize], to_lin[p[2] as usize], p[3] as f32 / 255.0])
            .collect();
        for _ in 1..levels {
            let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
            let mut next = vec![0.0f32; nw * nh * 4];
            for y in 0..nh {
                for x in 0..nw {
                    let mut acc = [0.0f32; 4];
                    let mut wsum = 0.0;
                    for (sx, sy) in [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)] {
                        let (sx, sy) = (sx.min(w - 1), sy.min(h - 1));
                        let p = &cur[(sy * w + sx) * 4..][..4];
                        // alpha-weighted color so transparent texels don't bleed dark fringes
                        let a = p[3].max(1e-4);
                        for c in 0..3 {
                            acc[c] += p[c] * a;
                        }
                        acc[3] += p[3];
                        wsum += a;
                    }
                    let o = &mut next[(y * nw + x) * 4..][..4];
                    for c in 0..3 {
                        o[c] = acc[c] / wsum;
                    }
                    o[3] = acc[3] / 4.0;
                }
            }
            out.extend(next.chunks(4).flat_map(|p| {
                let e = |v: f32| (v.max(0.0).powf(1.0 / 2.2) * 255.0 + 0.5).min(255.0) as u8;
                [e(p[0]), e(p[1]), e(p[2]), (p[3] * 255.0 + 0.5).min(255.0) as u8]
            }));
            cur = next;
            (w, h) = (nw, nh);
        }
        (levels, std::borrow::Cow::Owned(out))
    }

    #[test]
    fn mips_from_8_bit_levels_match_the_float_chain() {
        // A noisy, partly transparent 300x200 image (odd sizes on the way down).
        let (w, h) = (300u32, 200u32);
        let mut seed = 12345u32;
        let pixels: Vec<u8> = (0..w * h * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let image = ImageData { width: w, height: h, pixels };
        let (la, a) = build_mips(&image);
        let (lb, b) = reference_mips(&image);
        assert_eq!((la, a.len()), (lb, b.len()));
        let worst = a.iter().zip(b.iter()).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap();
        assert!(worst <= 3, "a level differs by {worst}");
    }
}
/// The upload plan, and the GPU path of an imported block chain: the plan picks the format, a BC5 normal map is
/// sampled with z rebuilt, and a device without BC still gets the uncompressed picture.
#[cfg(test)]
mod texture_upload_tests {
    use super::*;
    use crate::resources::MapRole;
    use crate::test_support::{gpu_guard, gpu_renderer, unavailable};
    use spark_core::texture_import::Format;
    use spark_core::{Light, Material, MeshData, ObjectId, Vec3, World};

    #[test]
    fn rollback_releases_staged_bindings_before_or_between_uploads() {
        let _gpu = gpu_guard();
        let Some(mut r) = gpu_renderer(32, 32) else { return };
        let mut assets = Assets::new();
        assets.add_texture(ImageData::solid(Color::WHITE));
        r.sync_assets(&assets, 0);
        let baseline = r.asset_memory_bytes();
        let generation = assets.generation();
        let mark = assets.mark();
        let stage = |a: &mut Assets, color, code| {
            let t = a.add_texture(ImageData::solid(color));
            let c = a.add_cubemap(std::array::from_fn(|_| ImageData::solid(color))).unwrap();
            let s = a.add_shader("staged", code).unwrap();
            (t, c, s)
        };
        let ids = stage(&mut assets, Color::RED, spark_core::shader::COPY_POST);
        let (texture, cube, shader) = ids;
        r.sync_assets(&assets, 1);
        r.sync_shaders(&assets);
        r.ensure_data_texture(&assets, Some(texture.0 as usize), MapRole::Data);
        assert!(r.asset_memory_bytes().1 > baseline.1);

        assets.rollback(mark);
        r.sync_assets(&assets, 2);
        r.sync_shaders(&assets);
        assert_eq!(r.asset_memory_bytes(), baseline);
        assert!(r.shaders.is_empty() && r.data_textures.is_empty());

        assert_eq!(stage(&mut assets, Color::GREEN, spark_core::shader::COPY_POST), ids);
        r.sync_assets(&assets, 3);
        r.sync_shaders(&assets);
        let uploads = r.uploads();
        // Now reuse all three slots with no intervening render, including a version-zero shader.
        assets.rollback(mark);
        let surface = "fn fragment(f: Fragment) -> vec4<f32> { return vec4<f32>(1.0); }";
        assert_eq!(stage(&mut assets, Color::BLUE, surface), ids);
        r.sync_assets(&assets, 4);
        r.sync_shaders(&assets);
        assert_eq!(r.texture_uids[texture.0 as usize], assets.texture_uid(texture));
        assert_eq!(r.cubemap_uids[cube.0 as usize], assets.cubemap_uid(cube));
        assert_eq!(r.shaders[shader.0 as usize].kind, spark_core::ShaderKind::Surface);
        r.sync_assets(&assets, 5);
        assert_eq!(r.uploads(), uploads + 2, "kept texture must not be reuploaded");
        assert_eq!(assets.generation(), generation, "do not invalidate unrelated world state");
    }

    /// Every imported format, with and without a BC sampler: the whole decision, including the reason string.
    #[test]
    fn the_upload_plan_names_the_format_and_the_reason_for_every_import() {
        let table = [
            (Format::None, true, wgpu::TextureFormat::Rgba8UnormSrgb, None),
            (Format::None, false, wgpu::TextureFormat::Rgba8UnormSrgb, None),
            (Format::Bc3, true, wgpu::TextureFormat::Bc3RgbaUnormSrgb, None),
            (Format::Bc7, true, wgpu::TextureFormat::Bc7RgbaUnormSrgb, None),
            (Format::Bc5, true, wgpu::TextureFormat::Bc5RgUnorm, None),
            (Format::Bc3, false, wgpu::TextureFormat::Rgba8UnormSrgb, Some(NO_BC_SUPPORT)),
            (Format::Bc7, false, wgpu::TextureFormat::Rgba8UnormSrgb, Some(NO_BC_SUPPORT)),
            (Format::Bc5, false, wgpu::TextureFormat::Rgba8Unorm, Some(NO_BC_SUPPORT)),
        ];
        for (format, bc_supported, expected, reason) in table {
            let plan = packed_upload(format, bc_supported);
            assert_eq!(plan.format, expected, "{} with BC support {bc_supported}", format.label());
            assert_eq!(plan.fallback, reason, "{} with BC support {bc_supported}", format.label());
        }
        // The string the import report and the warning carry.
        assert_eq!(NO_BC_SUPPORT, "device has no BC texture support");
    }

    #[test]
    fn data_maps_ignore_imported_srgb_mips_but_keep_custom_atlas_levels() {
        use crate::mips::MipMode;
        let mut assets = Assets::new();
        let image = ImageData { width: 2, height: 2, pixels: [0, 128, 204, 255, 255, 128, 204, 255].repeat(2) };
        let source = image.encode_png().unwrap();
        let raw = assets.add_texture(image.clone());
        // A requested codec that cannot cover the dimensions also falls back to a colour tail.
        let cache = texture_import::compile(&source, image.clone(), Format::Bc5, Some(constant_bc5));
        let (base, mips) = texture_import::decode(&cache, &source).unwrap();
        assert_eq!(mips.format, Format::None);
        assert_eq!(mips.rgba_tail[0], 188);
        assert_eq!(data_mips(&base, MapRole::Data).1[base.pixels.len()], 128);
        let imported = assets.insert_prepared_texture("detail.png", base, Some(mips)).unwrap();
        let tail = [64, 128, 237, 255];
        let atlas = assets.add_texture_with_mips(image, TextureMips { format: Format::None, rgba_tail: tail.to_vec(), blocks: Vec::new() });
        for bc in [false, true] {
            for id in [raw, imported] {
                assert_eq!(data_mip_upload(&assets, id, MapRole::Normal, bc), DataMipUpload::Generate(MipMode::Normal));
                assert_eq!(data_mip_upload(&assets, id, MapRole::Data, bc), DataMipUpload::Generate(MipMode::Data));
            }
            assert_eq!(data_mip_upload(&assets, atlas, MapRole::Normal, bc), DataMipUpload::RgbaTail(&tail));
        }
    }

    #[test]
    fn bc5_upload_and_fallback_are_only_for_the_normal_role() {
        use crate::mips::MipMode;
        let mut assets = Assets::new();
        let (image, mips) = bc5_normal_map(0.5, 0.0);
        let id = assets.insert_prepared_texture("rock_normal.png", image, Some(mips)).unwrap();
        let stored = assets.texture_mips(id).unwrap();
        assert_eq!(data_mip_upload(&assets, id, MapRole::Normal, true), DataMipUpload::Bc5(&stored.blocks));
        assert_eq!(data_mip_upload(&assets, id, MapRole::Normal, false), DataMipUpload::RgbaTail(&stored.rgba_tail));
        for bc in [false, true] {
            assert_eq!(data_mip_upload(&assets, id, MapRole::Data, bc), DataMipUpload::Generate(MipMode::Data));
        }
    }

    /// One BC5 tile per 4x4 block: two equal endpoints (every 3-bit index then reads a0) and six index bytes. The
    /// red block is the normal's x, the green block its y.
    fn constant_bc5(level: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
        let (x, y) = (level[0], level[1]);
        for _ in 0..width.div_ceil(4) * height.div_ceil(4) {
            out.extend_from_slice(&[x, x, 0, 0, 0, 0, 0, 0, y, y, 0, 0, 0, 0, 0, 0]);
        }
    }

    /// One texel of a tangent-space normal map: rgb = (x, y, z) * 0.5 + 0.5, unit length.
    fn normal_texel(x: f32, y: f32) -> [u8; 4] {
        let encode = |v: f32| ((v * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        [encode(x), encode(y), encode((1.0 - x * x - y * y).max(0.0).sqrt()), 255]
    }

    /// A flat 64x64 normal map of one tilt (every texel the same, so any mip level and any block decode alike).
    fn flat_normal_map(x: f32, y: f32) -> ImageData {
        let texel = normal_texel(x, y);
        ImageData::new(64, 64, texel.iter().copied().cycle().take(64 * 64 * 4).collect())
    }

    /// The image and the BC5 chain the importer writes for a flat normal map of one tilt.
    fn bc5_normal_map(x: f32, y: f32) -> (ImageData, TextureMips) {
        let image = flat_normal_map(x, y);
        let source = image.encode_png().expect("the normal map encodes as a PNG");
        let cache = texture_import::compile(&source, image, Format::Bc5, Some(constant_bc5));
        let (image, mips) = texture_import::decode(&cache, &source).expect("the cache decodes");
        assert_eq!(mips.format, Format::Bc5, "the import must store a normal map as BC5");
        assert_eq!(&image.pixels[..4], &normal_texel(x, y)[..], "the base level is the source image");
        (image, mips)
    }

    /// A white plastic cube seen face on, lit by one lamp to the camera's right: only the normal map decides how
    /// bright the middle of its face is.
    fn tilted_face_world() -> (World, ObjectId) {
        let mut world = World::default();
        world.scene.background = Color::BLACK;
        world.scene.ambient = Color::BLACK;
        world.scene.sun.intensity = 0.0;
        world.render.shadows = false;
        let cube = world.add_mesh(MeshData::cube(2.0));
        let object = world.spawn(cube, Material::pbr(Color::WHITE, 0.0, 0.9));
        world.scene.camera.position = Vec3::new(0.0, 0.0, 4.0);
        world.scene.camera.look_at(Vec3::ZERO);
        let lamp = world.spawn_empty();
        let light = world.scene.get_mut(lamp).expect("the lamp");
        light.transform.position = Vec3::new(3.0, 0.0, 3.0);
        light.light = Some(Light::point(Color::WHITE, 1.0, 20.0));
        (world, object)
    }

    /// Red channel of the middle of the face with `normal` bound as the material's normal map.
    fn face_shade(r: &mut Renderer, world: &mut World, object: ObjectId, normal: Option<TextureId>) -> u8 {
        let material = Material::pbr(Color::WHITE, 0.0, 0.9).with_normal_map(normal);
        world.scene.get_mut(object).expect("the face").material = material;
        r.screenshot(world).expect("screenshot").pixel(32, 32)[0]
    }

    /// The BC5 blocks are what the shader samples: each tilt shades exactly like the same tilt stored as
    /// uncompressed RGBA (which is what proves z was rebuilt from x and y - a blue channel a BC5 texture does not
    /// have would make every normal wrong), and the face lies flat between the two opposite tilts, because one of
    /// them faces the lamp and the other turns away from it.
    #[test]
    fn a_bc5_normal_map_lights_like_an_uncompressed_one() {
        let _gpu = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        if !r.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC) {
            unavailable("the adapter cannot sample BC textures");
            return;
        }
        let (mut world, object) = tilted_face_world();
        // The cube's UV frame decides which tilt faces the lamp, so neither sign is assumed: the two opposite
        // tilts must straddle the flat map, and each of them must shade like its own RGBA twin.
        let (right_image, right_mips) = bc5_normal_map(0.5, 0.0);
        let right = world.assets.insert_prepared_texture("rock_normal.png", right_image, Some(right_mips)).expect("the BC5 normal map");
        let (left_image, left_mips) = bc5_normal_map(-0.5, 0.0);
        let left = world.assets.insert_prepared_texture("rock_normal_away.png", left_image, Some(left_mips)).expect("the BC5 normal map");
        let right_rgba =
            world.assets.insert_prepared_texture("rock_normal_rgba.png", flat_normal_map(0.5, 0.0), None).expect("the RGBA normal map");
        let left_rgba = world
            .assets
            .insert_prepared_texture("rock_normal_rgba_away.png", flat_normal_map(-0.5, 0.0), None)
            .expect("the RGBA normal map");
        let flat = world.assets.insert_prepared_texture("rock_normal_flat.png", flat_normal_map(0.0, 0.0), None).expect("the flat map");
        assert!(r.normal_map_is_two_channel(&world.assets, Some(right.0 as usize)), "a BC5 normal map is two-channel");
        assert!(!r.normal_map_is_two_channel(&world.assets, Some(right_rgba.0 as usize)), "RGBA pixels carry z");
        let (bc5_right, bc5_left) =
            (face_shade(&mut r, &mut world, object, Some(right)), face_shade(&mut r, &mut world, object, Some(left)));
        let (rgba_right, rgba_left) =
            (face_shade(&mut r, &mut world, object, Some(right_rgba)), face_shade(&mut r, &mut world, object, Some(left_rgba)));
        let flat_shade = face_shade(&mut r, &mut world, object, Some(flat));
        eprintln!("BC5 normal map: tilts {bc5_right} / {bc5_left}, RGBA twins {rgba_right} / {rgba_left}, flat {flat_shade}");
        for (bc5, rgba, tilt) in [(bc5_right, rgba_right, 0.5), (bc5_left, rgba_left, -0.5)] {
            let error = (i32::from(bc5) - i32::from(rgba)).abs();
            assert!(
                error <= 3,
                "the BC5 tilt {tilt} shaded {bc5}, the same tilt as RGBA shaded {rgba} ({error}/255 apart): z is not rebuilt from x and y"
            );
        }
        let (lit, away) = (bc5_right.max(bc5_left), bc5_right.min(bc5_left));
        assert!(
            lit > flat_shade && flat_shade > away,
            "the tilt towards the lamp {lit} and the one away {away} must lie either side of the flat face {flat_shade}"
        );
        assert!(lit - away > 30, "a normal map tilt of 0.5 must visibly change the shading: {lit} vs {away}");
        assert_eq!(r.uncompressed_fallbacks(), Vec::new(), "a BC-capable device uploads the blocks");
        // The picture the report points at: the same face, close enough to fill the frame.
        world.scene.camera.position = Vec3::new(0.0, 0.0, 2.4);
        face_shade(&mut r, &mut world, object, Some(right));
        let shot = r.screenshot(&world).expect("screenshot");
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
        let path = target.join("tex-task/bc5-normal.png");
        shot.save_png(&path).expect("the screenshot is written");
        eprintln!("BC5 normal map screenshot: {}", path.display());
    }

    /// A device without BC gets the uncompressed picture: the plan says so, the chain it uploads is the source
    /// image, and that chain samples like an uncompressed normal map of the same tilt.
    #[test]
    fn a_bc5_chain_falls_back_to_the_uncompressed_pixels() {
        let _gpu = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        let (image, mips) = bc5_normal_map(0.5, 0.0);
        let (width, height) = (image.width, image.height);
        let (pixels, tail) = (image.pixels.clone(), mips.rgba_tail.clone());
        let plan = packed_upload(mips.format, false);
        assert_eq!(plan.format, wgpu::TextureFormat::Rgba8Unorm);
        assert_eq!(plan.fallback, Some(NO_BC_SUPPORT));
        // What that plan uploads: the chain as the import stored it, base level first.
        let chain = [&pixels[..], &tail[..]].concat();
        assert_eq!(&chain[..pixels.len()], &pixels[..], "level 0 is the source image itself");
        let (mut world, object) = tilted_face_world();
        let bc5 = world.assets.insert_prepared_texture("rock_normal.png", image, Some(mips)).expect("the BC5 normal map");
        let flat =
            world.assets.insert_prepared_texture("rock_normal_rgba.png", flat_normal_map(0.5, 0.0), None).expect("the RGBA normal map");
        // This machine has BC, so the fallback texture is uploaded here the way a device without it would: with the
        // plan's format and bytes, ahead of the material bind group that samples it.
        let texture = r.device.create_texture_with_data(
            &r.queue,
            &wgpu::TextureDescriptor {
                label: Some("spark fallback normal map"),
                size: extent((width, height)),
                mip_level_count: texture_import::levels(width, height).count() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: plan.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &chain,
        );
        r.data_textures.insert((world.assets.texture_uid(bc5), MapRole::Normal), texture.create_view(&Default::default()));
        let fallback = face_shade(&mut r, &mut world, object, Some(bc5));
        assert!(!r.normal_map_is_two_channel(&world.assets, Some(bc5.0 as usize)), "the RGBA fallback supplies its own z");
        let reference = face_shade(&mut r, &mut world, object, Some(flat));
        let error = (i32::from(fallback) - i32::from(reference)).abs();
        assert!(
            error <= 3,
            "the uncompressed chain shaded {fallback}, an RGBA normal map of the same tilt {reference} ({error}/255 apart)"
        );
        eprintln!("uncompressed fallback: centre {fallback} (RGBA reference {reference})");

        // One id in both slots. Minify alternating tilts: the normal mip points straight out
        // (blue 255), whereas averaging the source as colour keeps blue 204. Only vary albedo.
        let (uploads, bytes) = (r.uploads(), r.asset_memory_bytes().1);
        let pixels = [normal_texel(-0.8, 0.0), normal_texel(0.8, 0.0)].concat().repeat(128 * 64);
        let image = ImageData::new(128, 128, pixels);
        let source = image.encode_png().unwrap();
        let cache = texture_import::compile(&source, image.clone(), Format::Bc5, Some(constant_bc5));
        let (base, mips) = texture_import::decode(&cache, &source).unwrap();
        assert_eq!(mips.rgba_tail[2], 255);
        let shared = world.assets.insert_prepared_texture("detail.png", base, Some(mips)).unwrap();
        let raw = world.assets.add_texture(image);
        let mut draw = |albedo| {
            let mut material = Material::pbr(Color::WHITE, 0.0, 0.9).with_normal_map(Some(shared));
            material.texture = Some(albedo);
            world.scene.get_mut(object).unwrap().material = material;
            r.screenshot(&world).unwrap()
        };
        let dual = draw(shared);
        let separate = draw(raw);
        assert!(separate.pixel(32, 32)[2] > 0, "the control must show the blue channel");
        assert_eq!(dual.pixel(32, 32), separate.pixel(32, 32));
        assert_eq!(r.textures[shared.0 as usize].texture.format(), COLOR_FORMAT);
        let normal = r.data_textures[&(world.assets.texture_uid(shared), MapRole::Normal)].texture();
        let bc = r.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        assert_eq!(normal.format(), if bc { wgpu::TextureFormat::Bc5RgUnorm } else { DATA_FORMAT });
        assert_eq!(r.normal_map_is_two_channel(&world.assets, Some(shared.0 as usize)), bc);
        assert_eq!(r.uploads() - uploads, 3, "two colour textures and a single reusable normal");
        let (tail, blocks) = Format::Bc5.chain_bytes(128, 128);
        let rgba = 128 * 128 * 4 + tail;
        assert_eq!(r.asset_memory_bytes().1 - bytes, (2 * rgba + if bc { blocks } else { rgba }) as u64);
        let expected = if bc { Vec::new() } else { vec![(bc5.0, NO_BC_SUPPORT), (shared.0, NO_BC_SUPPORT)] };
        assert_eq!(r.uncompressed_fallbacks(), expected);
    }

    /// One packed image, two transforms. Compare with independently permuted texels
    /// rather than another implementation of the shader's transform math.
    #[test]
    fn sheen_uvs_rotate_color_after_scaling_and_flip_roughness_independently() {
        use spark_core::Vec2;
        let _gpu = gpu_guard();
        let Some(mut r) = gpu_renderer(96, 96) else { return };
        let mut world = World::new();
        world.scene.camera.position = Vec3::new(0.0, 0.0, 2.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.sun.direction = Vec3::new(-1.0, -0.2, -0.25).normalize();
        world.scene.sun.intensity = 3.0;
        world.scene.ambient = Color::WHITE;
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let mesh = world.add_mesh(MeshData::quad(2.5, 2.5));
        let plane = world.spawn(mesh, Material::default());
        let texel = |x: u8, y: u8| [48 + x * 25, 235 - y * 30, 180, 30 + y * 32];
        let image = |remap: bool| {
            ImageData::new(
                8,
                8,
                (0..64)
                    .flat_map(|i| {
                        let (x, y) = (i % 8, i / 8);
                        if !remap {
                            return texel(x, y);
                        }
                        let [r, g, b, _] = texel(y, x);
                        [r, g, b, texel(x, 7 - y)[3]]
                    })
                    .collect(),
            )
        };
        let packed = world.assets.add_texture(image(false));
        let permuted = world.assets.add_texture(image(true));
        let mut draw = |m| {
            world.scene[plane].material = m;
            r.screenshot(&world).unwrap().pixels
        };
        let base = Material::pbr(Color::BLACK, 0.0, 0.8).with_sheen_color(Color::WHITE, 1.0);
        let expected = draw(base.with_sheen_maps(Some(permuted), Some(permuted)));
        let mut fabric = base.with_sheen_maps(Some(packed), Some(packed));
        // (u,v) -> (u,-v) -> (v,u). Rotation before scale would give (-v,-u).
        fabric.sheen_color_uv.scale = Vec2::new(1.0, -1.0);
        fabric.sheen_color_uv.rotation = std::f32::consts::FRAC_PI_2;
        let missing_alpha_flip = draw(fabric);
        fabric.sheen_roughness_uv.scale.y = -1.0;
        fabric.sheen_roughness_uv.offset.y = 1.0;
        let mapped = draw(fabric);
        fabric.sheen_color_uv = Default::default();
        let missing_tint_flip = draw(fabric);
        let difference = |pixels: &[u8]| expected.iter().zip(pixels).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(difference(&missing_alpha_flip) > 10 && difference(&missing_tint_flip) > 10, "both maps must affect the image");
        assert!(difference(&mapped) <= 3, "transformed fabric differed by {}/255 from pre-permuted texels", difference(&mapped));

        // Repeat using actual vertex channels, not a transform. A stale LOD without that
        // stream must not win merely because the camera exceeds its switch distance.
        let other = MeshData::quad(2.5, 2.5);
        let uvs = other
            .vertices
            .iter()
            .map(|vertex| {
                let [u, v] = vertex.uv;
                [v, u, u, 1.0 - v]
            })
            .collect();
        let ordinary_bytes = r.asset_memory_bytes().0;
        let channel_bytes = (other.vertices.len() * 16) as u64;
        let other_id = world.assets.add_mesh_with_sheen_uvs(other, uvs).unwrap();
        world.scene[plane].mesh = Some(other_id);
        world.scene[plane].lod = vec![(0.1, mesh)];
        world.scene[plane].material = base.with_sheen_maps(Some(packed), Some(packed));
        let separate = r.screenshot(&world).unwrap().pixels;
        assert!(difference(&separate) <= 3, "independent channels differed by {}/255", difference(&separate));
        assert_eq!(r.asset_memory_bytes().0, ordinary_bytes * 2 + channel_bytes);
        // Same-sized geometry can reuse a slot without a renderer sync in between.
        assert!(world.assets.free_mesh(other_id));
        assert_eq!(world.add_mesh(MeshData::quad(2.5, 2.5)), other_id);
        let fallback = r.screenshot(&world).unwrap().pixels;
        assert!(difference(&fallback) > 10);
        assert_eq!(r.asset_memory_bytes().0, ordinary_bytes * 2);
    }

    /// The BC7 block codec against the device: a colour ramp imported as BC7, uploaded as Bc7RgbaUnormSrgb and drawn
    /// unlit stays within 8/255 per channel of the very same ramp uploaded uncompressed. Comparing the two renders
    /// pixel by pixel needs no uv arithmetic, and it is the only check that the blocks the codec writes are valid
    /// BC7, because only the GPU decodes them here.
    #[test]
    fn a_bc7_colour_texture_round_trips() {
        let _gpu = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        if !r.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC) {
            unavailable("the adapter cannot sample BC textures");
            return;
        }
        // Every channel ramps, so a wrong block layout cannot hide in a flat colour. Alpha stays opaque.
        let (w, h) = (64u32, 64u32);
        let ramp = ImageData::new(
            w,
            h,
            (0..w * h)
                .flat_map(|i| {
                    let (x, y) = (i % w, i / w);
                    [(x * 255 / (w - 1)) as u8, (y * 255 / (h - 1)) as u8, ((x + y) * 255 / (w + h - 2)) as u8, 255]
                })
                .collect(),
        );
        let source = ramp.encode_png().expect("the ramp encodes as a PNG");
        let cache = texture_import::compile(&source, ramp.clone(), Format::Bc7, Some(spark_core::bc7::encode));
        let (image, mips) = texture_import::decode(&cache, &source).expect("the BC7 cache decodes");
        assert_eq!(mips.format, Format::Bc7, "the import must keep the requested BC7 chain");
        let mut world = World::default();
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::new(0.0, 0.0, 2.0);
        world.scene.camera.look_at(Vec3::ZERO);
        // A quad several times the size of the view: every pixel then samples the ramp magnified, at mip level 0,
        // so the two uploads differ only by what their blocks and texels decode to.
        let quad = world.add_mesh(MeshData::quad(8.0, 8.0));
        let logo = world.assets.insert_prepared_texture("logo.png", image, Some(mips)).expect("the BC7 texture");
        let plain = world.assets.insert_prepared_texture("logo_rgba.png", ramp.clone(), None).expect("the RGBA texture");
        let object = world.spawn(quad, Material::unlit(Color::WHITE));
        let draw = |r: &mut Renderer, world: &mut World, texture: TextureId| -> ImageData {
            let mut material = Material::unlit(Color::WHITE);
            material.texture = Some(texture);
            world.scene.get_mut(object).expect("the quad").material = material;
            r.screenshot(world).expect("screenshot")
        };
        let compressed = draw(&mut r, &mut world, logo);
        let reference = draw(&mut r, &mut world, plain);
        // The chain went up as the plan's compressed format, not as pixels.
        assert_eq!(
            r.textures[logo.0 as usize].texture.format(),
            wgpu::TextureFormat::Bc7RgbaUnormSrgb,
            "a BC7 chain must be uploaded as BC7"
        );
        assert_eq!(r.uncompressed_fallbacks(), Vec::new(), "a BC-capable device uploads the blocks");
        // The middle of the picture is the middle of the ramp (both uploads sample the same texel there).
        let (cx, cy) = (w / 2, h / 2);
        let middle = ramp.pixel(cx, cy);
        for channel in 0..3 {
            let error = (i32::from(compressed.pixel(cx, cy)[channel]) - i32::from(middle[channel])).abs();
            assert!(error <= 8, "the drawn ramp reads {:?}, the source {middle:?} at {cx},{cy}", compressed.pixel(cx, cy));
        }
        // Every drawn pixel against the same pixel of the uncompressed upload: only the block codec can differ.
        let (mut worst, mut total, mut compared) = (0, 0u64, 0u64);
        for y in 0..compressed.height {
            for x in 0..compressed.width {
                let (got, want) = (compressed.pixel(x, y), reference.pixel(x, y));
                for channel in 0..3 {
                    let error = (i32::from(got[channel]) - i32::from(want[channel])).abs();
                    worst = worst.max(error);
                    total += error as u64;
                    compared += 1;
                }
            }
        }
        let mean = total as f64 / compared as f64;
        eprintln!("BC7 colour ramp: worst channel error {worst}/255, mean {mean:.2}/255 over {compared} channels");
        assert!(worst <= 8, "the BC7 blocks render {worst}/255 off the same ramp uploaded uncompressed");
    }
}

//! Uploads `Assets` (meshes, textures, cubemaps) to the GPU and keeps them in sync.

use std::collections::HashMap;

use spark_core::texture_import;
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
        self.stream = Default::default();
        self.normal_mapped_groups.clear();
        self.sheen_groups.clear();
        self.shaders.clear();
        self.skinning = None;
        self.ibl.key = None;
        self.ibl.last_frame = None;
        self.frame_group_epoch += 1;
    }

    /// GPU payload bytes currently owned for game meshes and textures, including mip levels.
    /// Render targets, pipeline state and device allocator overhead are tracked separately.
    pub fn asset_memory_bytes(&self) -> (u64, u64) {
        let meshes = self
            .meshes
            .iter()
            .flatten()
            .map(|mesh| {
                let more = mesh.sheen_uvs.iter().chain(mesh.uv2.iter().map(|(uvs, _)| uvs)).map(wgpu::Buffer::size).sum::<u64>();
                mesh.vertices.size() + mesh.indices.size() + more
            })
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
            self.frame_group_key = Default::default();
            self.frame_group_epoch += 1;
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
            let gpu = upload_mesh(&self.device, data, assets.mesh_version(id), assets.mesh_sheen_uvs(id), assets.mesh_uv2(id));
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
                        let uv2 = assets.mesh_uv2(id);
                        if !same_mesh || gpu.uv2.is_some() != uv2.is_some() {
                            gpu.uv2 = upload_uv2(&self.device, data, uv2);
                        }
                        gpu.has_alpha = data.vertices.iter().any(|v| v.color[3] < 1.0);
                        self.queue.write_buffer(&gpu.vertices, 0, bytemuck::cast_slice(&data.vertices));
                        self.queue.write_buffer(&gpu.indices, 0, bytemuck::cast_slice(&data.indices));
                    }
                    _ => *slot = upload_mesh(&self.device, data, version, assets.mesh_sheen_uvs(id), assets.mesh_uv2(id)),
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
            let gpu = self.upload_image(assets, id, image, self.first_level(assets, id, None));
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

pub(crate) fn texture_payload(texture: &wgpu::Texture) -> u64 {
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
    /// `level`: how many of the finest levels to leave out at first.
    fn upload_image(&mut self, assets: &Assets, id: TextureId, image: &ImageData, level: u32) -> GpuTexture {
        self.uploads += 1;
        let max = self.device.limits().max_texture_dimension_2d;
        let invalid = image.validate().err();
        if invalid.is_some() || image.width == 0 || image.height == 0 || image.width > max || image.height > max {
            match &invalid {
                Some(e) => log::error!("texture is invalid ({e}); using magenta"),
                None => log::error!("texture {}x{} is not supported (max {max}x{max}); using magenta", image.width, image.height),
            }
            let magenta = ImageData::solid(Color::hex(0xff00ff));
            return upload_texture(
                &self.device,
                &self.queue,
                &self.texture_layout,
                &self.texture_samplers,
                &self.flat_normal,
                &magenta,
                COLOR_FORMAT,
                None,
            );
        }
        if assets.is_storage_texture(id) {
            let texture = crate::compute::storage_texture(&self.device, image.width, image.height);
            let mut gpu = bind_texture(&self.device, &self.texture_layout, &self.texture_samplers, &self.flat_normal, texture);
            gpu.has_alpha = false;
            return gpu;
        }
        if assets.is_render_target(id) {
            let texture = crate::views::target_texture(&self.device, image.width, image.height);
            let mut gpu = bind_texture(&self.device, &self.texture_layout, &self.texture_samplers, &self.flat_normal, texture);
            // A camera with a transparent background leaves holes; the material decides whether they show.
            gpu.has_alpha = false;
            return gpu;
        }
        let (texture, fallback) = self.color_texture(assets, id, image, level, true);
        if let Some(reason) = fallback {
            log::warn!(
                "texture '{}' is stored as {}, but the {reason}: uploading uncompressed pixels",
                assets.texture_path(id).as_deref().unwrap_or("<runtime image>"),
                assets.texture_mips(id).map_or("", |m| m.format.label())
            );
        }
        let mut gpu = bind_texture(&self.device, &self.texture_layout, &self.texture_samplers, &self.flat_normal, texture);
        gpu.fallback = fallback;
        if assets.texture_mips(id).is_none_or(|m| m.format.two_channel()) {
            // One scan at upload, not per draw. Fully opaque RGBA8 stays opaque at every generated mip.
            gpu.has_alpha = !image.is_hdr() && image.pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
        }
        gpu
    }

    /// The colour copy of a valid image without its `level` finest levels, and why it is not compressed as imported.
    pub(crate) fn color_texture(
        &self,
        assets: &Assets,
        id: TextureId,
        image: &ImageData,
        level: u32,
        start: bool,
    ) -> (wgpu::Texture, Option<&'static str>) {
        let mut fallback = None;
        if let Some(mips) = assets.texture_mips(id) {
            let packed = mips.format != texture_import::Format::None && !mips.blocks.is_empty();
            let bc = self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
            let plan = packed_upload(if packed { mips.format } else { texture_import::Format::None }, bc);
            fallback = plan.fallback;
            // Neither the XY blocks nor the normalized vector tail are colour. Keep the original
            // blue and alpha and build sRGB mips as for a source image without an import cache.
            if !mips.format.two_channel() {
                return (self.chain_texture("spark imported texture", image, plan.format, mips, level), fallback);
            }
        }
        let format = if image.is_hdr() { HDR_FORMAT } else { COLOR_FORMAT };
        (self.drawn_texture("spark texture", image, format, crate::mips::MipMode::Color, level, start), fallback)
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
            // A picture that changes while the game runs (a video, a drawing) may do so again: it comes whole at once.
            let gpu = self.upload_image(assets, id, image, 0);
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
        self.make_data_texture(assets, t, role, 0, false);
    }

    pub(crate) fn make_data_texture(&mut self, assets: &Assets, t: usize, role: MapRole, level: u32, start: bool) {
        let id = TextureId(t as u32);
        let max = self.device.limits().max_texture_dimension_2d;
        let Some(image) = assets.texture(id).filter(|i| i.validate().is_ok() && i.width > 0 && i.height > 0) else {
            return;
        };
        if image.width > max || image.height > max {
            return;
        }
        self.uploads += 1;
        let bc = self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let label = "spark data texture";
        let texture = match (data_mip_upload(assets, id, role, bc), assets.texture_data_mips(id)) {
            (DataMipUpload::Bc5(_), Some(mips)) => self.chain_texture(label, image, wgpu::TextureFormat::Bc5RgUnorm, mips, level),
            (DataMipUpload::RgbaTail(_), Some(mips)) => self.chain_texture(label, image, DATA_FORMAT, mips, level),
            (upload, _) => {
                let mode = if let DataMipUpload::Generate(mode) = upload { mode } else { crate::mips::MipMode::Data };
                let format = if role == MapRole::SheenColor { COLOR_FORMAT } else { DATA_FORMAT };
                self.drawn_texture(label, image, format, mode, level, start)
            }
        };
        self.data_textures.insert((self.texture_uids[t], role), texture.create_view(&Default::default()));
    }

    /// Textures that went up as uncompressed pixels because the device cannot sample their imported block chain:
    /// (texture id index, reason). Report each source once, not once per material role. The
    /// separate colour copy of a normal map is not a device fallback.
    pub fn uncompressed_fallbacks(&self) -> Vec<(u32, &'static str)> {
        self.textures.iter().enumerate().filter_map(|(index, texture)| texture.fallback.map(|reason| (index as u32, reason))).collect()
    }
}

/// The normal maps that went up with two channels. Of `Renderer` only what several threads may read.
pub(crate) struct NormalMaps<'a> {
    pub(crate) views: &'a HashMap<(u64, MapRole), wgpu::TextureView>,
    /// The device reads block-compressed textures.
    pub(crate) bc: bool,
}

impl NormalMaps<'_> {
    /// Rebuild z only for an actual two-channel normal. On a cold cache the batch is built
    /// before the texture is uploaded, so use the same decision as `ensure_data_texture`.
    pub(crate) fn two_channel(&self, assets: &Assets, texture: Option<usize>) -> bool {
        let Some(t) = texture else { return false };
        let id = TextureId(t as u32);
        if let Some(view) = self.views.get(&(assets.texture_uid(id), MapRole::Normal)) {
            return view.texture().format() == wgpu::TextureFormat::Bc5RgUnorm;
        }
        matches!(data_mip_upload(assets, id, MapRole::Normal, self.bc), DataMipUpload::Bc5(_))
    }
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
        if faces[0].is_hdr() { HDR_FORMAT } else { COLOR_FORMAT },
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
    // Light above white needs floats; the mips are averaged in linear light either way.
    let format = if image.is_hdr() { HDR_FORMAT } else { format };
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
    gpu.has_alpha = !image.is_hdr() && image.pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
    gpu
}

pub(crate) fn bind_texture(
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
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&flat.white) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&flat.white) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&flat.normal) },
                wgpu::BindGroupEntry { binding: 8, resource: flat.uv_maps.as_entire_binding() },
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

fn upload_sheen_uvs(device: &wgpu::Device, uvs: Option<&[[f32; 4]]>) -> Option<wgpu::Buffer> {
    let uvs = uvs?;
    Some(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("spark fabric UVs"),
        contents: bytemuck::cast_slice(uvs),
        usage: wgpu::BufferUsages::VERTEX,
    }))
}

fn upload_uv2(device: &wgpu::Device, data: &spark_core::mesh::MeshData, uvs: Option<&[[f32; 2]]>) -> Option<(wgpu::Buffer, f32)> {
    let uvs = uvs?;
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("spark second UVs"),
        contents: bytemuck::cast_slice(uvs),
        usage: wgpu::BufferUsages::VERTEX,
    });
    Some((buffer, crate::texture_stream::uv_density(data, |i| uvs[i])))
}

/// A material's mapping as the surface shader reads it (`SparkUvMaps`).
pub(crate) fn uv_maps_buffer(device: &wgpu::Device, maps: spark_core::material::MapUvs) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("spark map coordinates"),
        contents: bytemuck::cast_slice(&maps.table().rows()),
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

/// GPU buffers of a mesh; `None` for an empty one.
fn upload_mesh(
    device: &wgpu::Device,
    data: &spark_core::mesh::MeshData,
    version: u64,
    uvs: Option<&[[f32; 4]]>,
    uv2: Option<&[[f32; 2]]>,
) -> Option<GpuMesh> {
    (!data.vertices.is_empty() && !data.indices.is_empty()).then(|| GpuMesh {
        sheen_uvs: upload_sheen_uvs(device, uvs),
        uv2: upload_uv2(device, data, uv2),
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spark vertices"),
            contents: bytemuck::cast_slice(&data.vertices),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::STORAGE,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spark indices"),
            contents: bytemuck::cast_slice(&data.indices),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        }),
        index_count: data.indices.len() as u32,
        uv_density: crate::texture_stream::uv_density(data, |i| data.vertices[i].uv),
        grid: None,
        vertex_count: data.vertices.len(),
        has_alpha: data.vertices.iter().any(|v| v.color[3] < 1.0),
        version,
    })
}

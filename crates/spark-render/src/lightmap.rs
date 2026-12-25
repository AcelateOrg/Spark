//! Pictures and vertex streams of the light worked out ahead of time (`graphics.lightmap`,
//! [`spark_core::lightmap`]).

use std::collections::HashMap;
use std::sync::Arc;

use spark_core::lightmap::{Lightmap, LightmapState};
use spark_core::{MeshId, ObjectId, World};
use wgpu::util::DeviceExt;

use crate::renderer::Renderer;
use crate::resources::GpuMesh;

/// Binding of the pictures in group 0.
pub(crate) const LIGHTMAP_BINDING: u32 = 26;

pub(crate) struct Lightmaps {
    pub(crate) view: wgpu::TextureView,
    map: Option<Arc<Lightmap>>,
    /// Second texture coordinates and the place on the picture, per mesh and shape.
    streams: HashMap<(usize, u32), Option<wgpu::Buffer>>,
}

/// What a draw needs to know about its light.
#[derive(Clone, Copy)]
pub(crate) struct Baked {
    pub(crate) mesh: usize,
    pub(crate) shape: u32,
    /// `Object.light` of the shader: size of the picture, page + corner x, corner y.
    pub(crate) record: [f32; 4],
}

impl Lightmaps {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self { view: texture(device, 1, 1).create_view(&view()), map: None, streams: HashMap::new() }
    }

    pub(crate) fn stream(&self, mesh: usize, shape: Option<u32>) -> Option<&wgpu::Buffer> {
        self.streams.get(&(mesh, shape?))?.as_ref()
    }
}

fn texture(device: &wgpu::Device, side: u32, layers: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark baked light"),
        size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgb9e5Ufloat,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn view() -> wgpu::TextureViewDescriptor<'static> {
    wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() }
}

impl Renderer {
    /// Uploads the pictures when the game picked other ones.
    pub(crate) fn prepare_lightmap(&mut self, world: &World) {
        self.upload_lightmap(world);
        let Some(map) = world.lightmap.map() else { return };
        for lit in world.lightmap.lit() {
            self.make_baked_stream(world, lit.mesh, map.surfaces[lit.surface as usize].shape);
        }
    }

    fn upload_lightmap(&mut self, world: &World) {
        let wanted = world.lightmap.map();
        if self.lightmaps.map.as_ref().map(Arc::as_ptr) == wanted.map(Arc::as_ptr) {
            return;
        }
        self.lightmaps = Lightmaps::new(&self.device);
        self.lightmaps.map = wanted.cloned();
        self.frame_group_epoch += 1;
        let Some(map) = wanted else { return };
        let layers = map.pages * spark_core::lightmap::LAYERS;
        let limits = self.device.limits();
        if map.size > limits.max_texture_dimension_2d || layers > limits.max_texture_array_layers {
            log::error!("graphics.lightmap: this GPU cannot hold {layers} pictures of {0} x {0}", map.size);
            return;
        }
        let texture = texture(&self.device, map.size, layers);
        let picture = (map.size * map.size) as usize;
        for (layer, texels) in map.texels.chunks_exact(picture).enumerate() {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(texels),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(map.size * 4), rows_per_image: Some(map.size) },
                wgpu::Extent3d { width: map.size, height: map.size, depth_or_array_layers: 1 },
            );
        }
        self.lightmaps.view = texture.create_view(&view());
    }

    fn make_baked_stream(&mut self, world: &World, mesh: MeshId, shape: u32) {
        let key = (mesh.0 as usize, shape);
        let Some(map) = world.lightmap.map() else { return };
        if !self.lightmaps.streams.contains_key(&key) {
            let uvs = &map.shapes[shape as usize].uvs;
            let data = world.assets.mesh(mesh).filter(|m| m.vertices.len() == uvs.len());
            let second = world.assets.mesh_uv2(mesh);
            let buffer = data.map(|m| {
                let stream: Vec<[f32; 4]> = m
                    .vertices
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let own = second.map_or(v.uv, |uvs| uvs[i]);
                        [own[0], own[1], f32::from(uvs[i][0]) / 65535.0, f32::from(uvs[i][1]) / 65535.0]
                    })
                    .collect();
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("spark baked light UVs"),
                    contents: bytemuck::cast_slice(&stream),
                    usage: wgpu::BufferUsages::VERTEX,
                })
            });
            self.lightmaps.streams.insert(key, buffer);
        }
    }
}

impl Lightmaps {
    /// The baked light of an object, as long as it stands where it was baked.
    pub(crate) fn of(
        &self,
        meshes: &[Option<GpuMesh>],
        baked: &LightmapState,
        id: ObjectId,
        mesh: usize,
        model: &spark_core::Mat4,
    ) -> Option<Baked> {
        let map = baked.map()?;
        let lit = baked.of(id, MeshId(mesh as u32)).filter(|lit| lit.fits(model))?;
        let surface = &map.surfaces[lit.surface as usize];
        let mesh = lit.mesh.0 as usize;
        meshes.get(mesh)?.as_ref()?;
        self.streams.get(&(mesh, surface.shape))?.as_ref()?;
        let [w, h, x, y] = surface.rect;
        // A corner at the very edge of a page must not read as the next page.
        Some(Baked { mesh, shape: surface.shape, record: [w, h, surface.page as f32 + x.min(0.999), y] })
    }
}

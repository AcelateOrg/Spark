//! Only the selected surface is copied. A TextureId, ShaderId or CubemapId
//! from the document is meaningless in the turntable's independent asset bank.
use std::collections::HashMap;

use engine::{Assets, CubemapId, Material, MeshSource, ObjectId, ShaderId, TextureId, World, texture_import::TextureMips};

use super::{MaterialScene, Shape, workbench::Texture};
use crate::i18n::t;
use crate::scene::document::SceneDocument;

/// Material scalar edits do not decode images, compile shaders or replace meshes.
/// A hot-reloaded image *keeps* its slot, but receives a fresh upload UID.
#[derive(Clone, PartialEq)]
pub(super) struct Key {
    generation: u64,
    shape: Shape,
    maps: [Option<u64>; 6],
    shader: Option<(ShaderId, u64)>,
    sky: Option<u64>,
    replacement: Option<Texture>,
}

impl Key {
    pub(super) fn of(doc: &SceneDocument, shown: &MaterialScene, replacement: Option<&Texture>) -> Self {
        let assets = &doc.world.assets;
        let m = shown.material;
        let shader = m.shader.and_then(|id| assets.shader(id));
        let [first, second] = shader.map_or([None; 2], |s| s.textures);
        Self {
            generation: assets.generation(),
            shape: shown.shape,
            maps: [m.texture, m.normal_map, m.orm_map, m.emissive_map, first, second].map(|id| id.map(|id| assets.texture_uid(id))),
            shader: m.shader.map(|id| (id, shader.map_or(0, |s| s.version))),
            sky: shown.sky.and_then(|s| s.cubemap).map(|id| assets.cubemap_uid(id)),
            replacement: replacement.cloned(),
        }
    }
}

struct Transfer<'a> {
    from: &'a Assets,
    to: &'a mut Assets,
    copied: HashMap<(TextureId, bool), TextureId>,
}

impl Transfer<'_> {
    fn map(&mut self, source: Option<TextureId>, data: bool) -> Result<Option<TextureId>, String> {
        let Some(id) = source else { return Ok(None) };
        if let Some(local) = self.copied.get(&(id, data)) {
            return Ok(Some(*local));
        }
        let image = self.from.texture(id).ok_or_else(|| t("preview.missing").to_owned())?;
        // Never feed an sRGB import tail to a linear normal/ORM map.
        let mips = if data { self.from.texture_data_mips(id) } else { self.from.texture_mips(id) };
        let local = match mips {
            Some(m) => self.to.add_texture_with_mips(
                image.clone(),
                TextureMips { format: m.format, rgba_tail: m.rgba_tail.clone(), blocks: m.blocks.clone() },
            ),
            None => self.to.add_texture(image.clone()),
        };
        self.copied.insert((id, data), local);
        Ok(Some(local))
    }

    fn shader(&mut self, source: Option<ShaderId>) -> Result<Option<ShaderId>, String> {
        let Some(id) = source else { return Ok(None) };
        let mut shader = self.from.shader(id).ok_or_else(|| t("preview.missing").to_owned())?.clone();
        for texture in &mut shader.textures {
            *texture = self.map(*texture, false)?;
        }
        let local = self.to.add_shader(&shader.name, &shader.code)?;
        *self.to.shader_mut(local).ok_or_else(|| t("preview.missing").to_owned())? = shader;
        Ok(Some(local))
    }
}

pub(super) struct Stage {
    pub(super) world: World,
    pub(super) object: ObjectId,
    cubemap: Option<CubemapId>,
}

impl Stage {
    pub(super) fn build(doc: &SceneDocument, shown: &MaterialScene, replacement: Option<&Texture>) -> Result<Self, String> {
        let mut world = World::new();
        world.assets.root = doc.root().to_path_buf();
        world.assets.confine = true;
        world.assets.asset_memory_limit = doc.world.assets.asset_memory_limit;
        world.assets.isolate_renderer_cache();
        let source = match shown.shape {
            Shape::Sphere => MeshSource::Sphere { radius: 0.5, segments: 48 },
            Shape::Quad => MeshSource::Quad { width: 1.0, height: 1.0, tile: None, cell: None, surface: false },
        };
        let mesh = world.assets.add_mesh_from(&source)?;
        let from = &doc.world.assets;
        let mut transfer = Transfer { from, to: &mut world.assets, copied: HashMap::new() };
        let mut material = shown.material;
        material.normal_map = transfer.map(material.normal_map, true)?;
        material.orm_map = transfer.map(material.orm_map, true)?;
        material.emissive_map = transfer.map(material.emissive_map, false)?;
        material.shader = transfer.shader(material.shader)?;
        material.texture = if replacement.is_some() { None } else { transfer.map(material.texture, false)? };
        if let Some(file) = replacement {
            world.set_material_asset(&mut material, "texture", Some(&file.path))?;
        }
        let cubemap = if let Some(source) = shown.sky.and_then(|s| s.cubemap) {
            let faces = from.cubemap(source).ok_or_else(|| t("preview.missing").to_owned())?;
            Some(world.assets.add_cubemap(faces.clone())?)
        } else {
            None
        };
        let object = world.spawn(mesh, material);
        let mut stage = Self { world, object, cubemap };
        stage.update(doc, shown);
        Ok(stage)
    }

    /// The scalar fields come from the live draft, the handles from the local copy.
    pub(super) fn update(&mut self, doc: &SceneDocument, shown: &MaterialScene) {
        let scene = &mut self.world.scene;
        scene.sun = shown.sun;
        scene.ambient = shown.ambient;
        scene.sky = shown.sky.map(|s| engine::Sky { cubemap: self.cubemap, ..s });
        scene.background = shown.background;
        let local = scene[self.object].material;
        scene[self.object].material = Material {
            texture: local.texture,
            normal_map: local.normal_map,
            orm_map: local.orm_map,
            emissive_map: local.emissive_map,
            shader: local.shader,
            ..shown.material
        };
        if let Some(current) = shown.material.shader.and_then(|id| doc.world.assets.shader(id))
            && let Some(local) = local.shader.and_then(|id| self.world.assets.shader_mut(id))
            && current.values != local.values
        {
            local.values.clone_from(&current.values);
        }
    }
}

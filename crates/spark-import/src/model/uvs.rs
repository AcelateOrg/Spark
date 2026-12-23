//! Which coordinates the maps of a material read.
//!
//! The base texture's coordinates (its UV set, already transformed) become the mesh's own, so shadows, custom shaders
//! and materials whose maps all agree know nothing of this. A map that differs gets a mapping in the material, and the
//! mesh carries one more UV set only when a map really reads another one.

use glam::{Mat3, Vec2, Vec3};
use gltf::json::{self, Value};
use spark_types::material::{MapTable, MapUv, MapUvs, TextureTransform};

use super::sheen::TEXTURE_TRANSFORM;

/// Coordinates of one map as its file states them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slot {
    pub set: u32,
    pub uv: TextureTransform,
}

impl Slot {
    pub const PLAIN: Self = Self { set: 0, uv: TextureTransform::IDENTITY };

    pub fn read(tex_coord: u32, extension: Option<&Value>) -> Result<Self, String> {
        let Some(value) = extension else { return Ok(Self { set: tex_coord, uv: TextureTransform::IDENTITY }) };
        let mapping: super::sheen::Mapping =
            serde::Deserialize::deserialize(value).map_err(|e| format!("invalid {TEXTURE_TRANSFORM}: {e}"))?;
        if !mapping.uv.is_finite() {
            return Err(format!("non-finite {TEXTURE_TRANSFORM}"));
        }
        Ok(Self { set: mapping.tex_coord.unwrap_or(tex_coord), uv: mapping.uv })
    }

    fn info(info: &json::texture::Info) -> Result<Self, String> {
        Self::read(info.tex_coord, info.extensions.as_ref().and_then(|e| e.others.get(TEXTURE_TRANSFORM)))
    }

    pub fn is_plain(self) -> bool {
        self == Self::PLAIN
    }
}

/// The maps every material can have. `None`: the material has no such map.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slots {
    pub base: Option<Slot>,
    pub normal: Option<Slot>,
    pub metallic_roughness: Option<Slot>,
    pub occlusion: Option<Slot>,
    pub emissive: Option<Slot>,
    pub normal_scale: f32,
}

impl Default for Slots {
    fn default() -> Self {
        Self { base: None, normal: None, metallic_roughness: None, occlusion: None, emissive: None, normal_scale: 1.0 }
    }
}

/// How the mesh and the material of a primitive have to look for its [`Slots`].
pub(crate) struct Layout {
    /// Becomes the mesh's own coordinates.
    pub first: Slot,
    /// The set the mesh carries besides them, as the file has it.
    pub second: Option<u32>,
    pub maps: MapUvs,
    /// What could not be done, for a warning.
    pub notices: Vec<String>,
}

impl Slots {
    pub fn read(m: &json::Material) -> Result<Self, String> {
        let pbr = &m.pbr_metallic_roughness;
        let info = |t: Option<&json::texture::Info>| t.map(Slot::info).transpose();
        let diffuse = m.extensions.as_ref().and_then(|e| e.pbr_specular_glossiness.as_ref()).and_then(|s| s.diffuse_texture.as_ref());
        let normal = m.normal_texture.as_ref();
        let occlusion = m.occlusion_texture.as_ref();
        Ok(Self {
            base: info(diffuse.or(pbr.base_color_texture.as_ref()))?,
            metallic_roughness: info(pbr.metallic_roughness_texture.as_ref())?,
            emissive: info(m.emissive_texture.as_ref())?,
            normal: normal
                .map(|t| Slot::read(t.tex_coord, t.extensions.as_ref().and_then(|e| e.others.get(TEXTURE_TRANSFORM))))
                .transpose()?,
            occlusion: occlusion
                .map(|t| Slot::read(t.tex_coord, t.extensions.as_ref().and_then(|e| e.others.get(TEXTURE_TRANSFORM))))
                .transpose()?,
            normal_scale: normal.map_or(1.0, |t| t.scale),
        })
    }

    fn all(&self) -> impl Iterator<Item = Slot> {
        [self.base, self.normal, self.metallic_roughness, self.occlusion, self.emissive].into_iter().flatten()
    }

    /// Every map reads the first UV set as it is, like importers before this module took for granted.
    pub fn plain(&self) -> bool {
        self.normal_scale == 1.0 && self.all().all(Slot::is_plain)
    }

    /// `has(n)`: the mesh has UV set `n`.
    pub fn layout(&self, mut has: impl FnMut(u32) -> bool) -> Layout {
        let mut notices = Vec::new();
        let mut slots = *self;
        for slot in [&mut slots.base, &mut slots.normal, &mut slots.metallic_roughness, &mut slots.occlusion, &mut slots.emissive]
            .into_iter()
            .flatten()
        {
            if slot.set != 0 && !has(slot.set) {
                notices.push(format!("TEXCOORD_{} is missing in a mesh whose material reads it (using TEXCOORD_0)", slot.set));
                slot.set = 0;
            }
        }
        // Without a base texture any set may come first: the one all the maps share saves the second.
        let mut all = slots.all();
        let shared = all.next().filter(|first| all.all(|s| s == *first));
        let first = slots.base.or(shared).unwrap_or(Slot::PLAIN);
        let undo = {
            let m = first.uv.matrix();
            (m.determinant().abs() > 1e-12).then(|| m.inverse())
        };
        let mut second = None;
        let mut map = |slot: Option<Slot>| -> MapUv {
            let Some(slot) = slot.filter(|s| *s != first) else { return MapUv::IDENTITY };
            if slot.set == first.set
                && let Some(undo) = undo
            {
                let m = slot.uv.matrix() * undo;
                return MapUv::new(false, tidy(m));
            }
            if *second.get_or_insert(slot.set) != slot.set {
                notices.push(format!("a third UV set in one material (TEXCOORD_{}, using the base texture's)", slot.set));
                return MapUv::IDENTITY;
            }
            MapUv::new(true, slot.uv.matrix())
        };
        let table = MapTable {
            normal: map(slots.normal),
            metallic_roughness: map(slots.metallic_roughness),
            occlusion: map(slots.occlusion),
            emissive: map(slots.emissive),
            normal_scale: if self.normal_scale.is_finite() { self.normal_scale } else { 1.0 },
        };
        Layout { first, second, maps: MapUvs::new(table), notices }
    }
}

/// A transform undone and applied again leaves crumbs that would keep an unchanged map from being recognized.
fn tidy(m: Mat3) -> Mat3 {
    if m.abs_diff_eq(Mat3::IDENTITY, 1e-6) { Mat3::IDENTITY } else { m }
}

/// The coordinates of the base texture out of those in the file.
pub(crate) fn transformed(uvs: Vec<[f32; 2]>, uv: TextureTransform) -> Vec<[f32; 2]> {
    if uv == TextureTransform::IDENTITY {
        return uvs;
    }
    let m = uv.matrix();
    uvs.into_iter().map(|p| (m * Vec3::from((Vec2::from(p), 1.0))).truncate().to_array()).collect()
}

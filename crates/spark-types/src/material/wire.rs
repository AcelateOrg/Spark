//! Positional material record used by cooked models and world checkpoints.
//!
//! Bincode has no field names or end-of-struct marker: adding an optional field to the middle
//! would consume part of the next component. Freeze the original record here; only files with
//! independent fabric parameters add a sparse table. Ordinary serde and scene files keep all fields.

use super::{ALL_LAYERS, Billboard, BlendMode, Color, MapUvs, Material, ShaderId, TextureId, TextureTransform, Vec2};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Serialize, Deserialize)]
#[serde(remote = "Material")]
struct Base {
    color: Color,
    texture: Option<TextureId>,
    tiling: Vec2,
    unlit: bool,
    shader: Option<ShaderId>,
    data: [f32; 4],
    blend: BlendMode,
    double_sided: bool,
    cast_shadow: bool,
    pbr: bool,
    metallic: f32,
    roughness: f32,
    emissive: Color,
    normal_map: Option<TextureId>,
    orm_map: Option<TextureId>,
    emissive_map: Option<TextureId>,
    alpha_cutoff: f32,
    clearcoat: f32,
    clearcoat_roughness: f32,
    sheen: f32,
    sheen_roughness: f32,
    transmission: f32,
    ior: f32,
    thickness: f32,
    transmission_tint: Color,
    subsurface: f32,
    subsurface_color: Color,
    subsurface_radius: f32,
    subsurface_thickness: f32,
    #[serde(skip)]
    sheen_color: Option<Color>,
    #[serde(skip)]
    sheen_color_map: Option<TextureId>,
    #[serde(skip)]
    sheen_roughness_map: Option<TextureId>,
    // Model caches always load with their original glTF; reconstruct these while checking the source.
    // Free-standing checkpoints instead write the sparse v5 transform table.
    #[serde(skip)]
    sheen_color_uv: TextureTransform,
    #[serde(skip)]
    sheen_roughness_uv: TextureTransform,
    #[serde(skip)]
    map_uvs: MapUvs,
    // Newer than the frozen record: see [`Extra`].
    #[serde(skip, default = "super::all_layers")]
    layers: u32,
    #[serde(skip)]
    mirror: bool,
    #[serde(skip)]
    iridescence: f32,
    #[serde(skip, default = "super::default_film_thickness")]
    iridescence_thickness: f32,
    #[serde(skip, default = "super::default_film_ior")]
    iridescence_ior: f32,
    #[serde(skip)]
    anisotropy: f32,
    #[serde(skip)]
    anisotropy_rotation: f32,
    #[serde(skip)]
    height_map: Option<TextureId>,
    #[serde(skip, default = "super::default_height_scale")]
    height_scale: f32,
    #[serde(skip)]
    detail_map: Option<TextureId>,
    #[serde(skip)]
    detail_normal_map: Option<TextureId>,
    #[serde(skip, default = "super::default_detail_tiling")]
    detail_tiling: f32,
    #[serde(skip, default = "super::default_detail_strength")]
    detail_strength: f32,
    #[serde(skip)]
    offset: Vec2,
    #[serde(skip)]
    billboard: Billboard,
    #[serde(skip)]
    outline_width: f32,
    #[serde(skip, default = "super::default_outline_color")]
    outline_color: Color,
    #[serde(skip)]
    outline_through: bool,
    #[serde(skip)]
    wind: f32,
}

/// The fields added after the positional record was frozen. A checkpoint of this build stores them next to the record;
/// `None` = all of them have their defaults.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Extra {
    layers: u32,
    mirror: bool,
    film: [f32; 3],
    anisotropy: [f32; 2],
    maps: [Option<TextureId>; 3],
    height_scale: f32,
    detail: [f32; 2],
    offset: Vec2,
    billboard: Billboard,
    outline: (f32, Color, bool),
    wind: f32,
    map_uvs: MapUvs,
}

impl Extra {
    pub fn capture(m: &Material) -> Option<Self> {
        let of = |m: &Material| Self {
            layers: m.layers,
            mirror: m.mirror,
            film: [m.iridescence, m.iridescence_thickness, m.iridescence_ior],
            anisotropy: [m.anisotropy, m.anisotropy_rotation],
            maps: [m.height_map, m.detail_map, m.detail_normal_map],
            height_scale: m.height_scale,
            detail: [m.detail_tiling, m.detail_strength],
            offset: m.offset,
            billboard: m.billboard,
            outline: (m.outline_width, m.outline_color, m.outline_through),
            wind: m.wind,
            map_uvs: m.map_uvs,
        };
        let extra = of(m);
        (extra != of(&Material::default())).then_some(extra)
    }

    pub fn restore(self, m: &mut Material) {
        m.layers = self.layers & ALL_LAYERS;
        m.mirror = self.mirror;
        [m.iridescence, m.iridescence_thickness, m.iridescence_ior] = self.film;
        [m.anisotropy, m.anisotropy_rotation] = self.anisotropy;
        [m.height_map, m.detail_map, m.detail_normal_map] = self.maps;
        m.height_scale = self.height_scale;
        [m.detail_tiling, m.detail_strength] = self.detail;
        m.offset = self.offset;
        m.billboard = self.billboard;
        (m.outline_width, m.outline_color, m.outline_through) = self.outline;
        m.wind = self.wind;
        m.map_uvs = self.map_uvs;
    }
}

pub fn serialize<S: Serializer>(m: &Material, serializer: S) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() { m.serialize(serializer) } else { Base::serialize(m, serializer) }
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Material, D::Error> {
    if deserializer.is_human_readable() { Material::deserialize(deserializer) } else { Base::deserialize(deserializer) }
}

#[derive(Serialize, Deserialize)]
struct Sheen {
    color: Option<Color>,
    color_map: Option<TextureId>,
    roughness_map: Option<TextureId>,
}

/// Sorted by scene slot or flattened primitive index. A missing owner or repeated row is corrupt.
#[derive(Default, Serialize, Deserialize)]
pub struct SheenTable(Vec<(usize, Sheen)>);

impl SheenTable {
    pub fn capture<'a>(materials: impl Iterator<Item = (usize, &'a Material)>) -> Self {
        Self(
            materials
                .filter_map(|(slot, m)| {
                    (m.sheen_color.is_some() || m.sheen_color_map.is_some() || m.sheen_roughness_map.is_some()).then_some((
                        slot,
                        Sheen { color: m.sheen_color, color_map: m.sheen_color_map, roughness_map: m.sheen_roughness_map },
                    ))
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn restore<'a>(self, mut materials: impl Iterator<Item = (usize, &'a mut Material)>) -> Result<(), &'static str> {
        if self.is_empty() {
            return Err("empty fabric table");
        }
        for (slot, layer) in self.0 {
            let Some((_, m)) = materials.find(|(index, _)| *index == slot) else {
                return Err("missing or unordered fabric owner");
            };
            if (layer.color.is_none() && layer.color_map.is_none() && layer.roughness_map.is_none())
                || layer.color.is_some_and(|c| [c.r, c.g, c.b, c.a].iter().any(|v| !(0.0..=1.0).contains(v)))
                || !m.sheen.is_finite()
                || !m.sheen_roughness.is_finite()
            {
                return Err("invalid fabric parameters");
            }
            m.sheen_color = layer.color;
            m.sheen_color_map = layer.color_map;
            m.sheen_roughness_map = layer.roughness_map;
        }
        Ok(())
    }
}

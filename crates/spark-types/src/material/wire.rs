//! Positional material record used by cooked models and world checkpoints.
//!
//! Bincode has no field names or end-of-struct marker: adding an optional field to the middle
//! would consume part of the next component. Freeze the original record here; only files with
//! independent fabric parameters add a sparse table. Ordinary serde and scene files keep all fields.

use super::{BlendMode, Color, Material, ShaderId, TextureId, TextureTransform, Vec2};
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

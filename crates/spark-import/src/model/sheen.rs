//! The optional glTF sheen layer, shared by direct and cached imports.
//! KHR_texture_transform is supported only on the two built-in sheen slots.
use gltf::json::{self, Value};
use spark_types::{Color, material::TextureTransform, mesh::Vertex};

use super::to_srgb;

pub(crate) const SHEEN: &str = "KHR_materials_sheen";
pub(crate) const TEXTURE_TRANSFORM: &str = "KHR_texture_transform";

/// Do not just remove a required extension from the reader's validation list: one
/// file can transform both the sheen maps and an unrelated, unsupported texture.
/// Only material metadata is examined, never images, buffers or per-vertex data.
pub(crate) fn check_transform_scope(materials: &[json::Material]) -> Result<(), String> {
    fn has_transform(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.contains_key(TEXTURE_TRANSFORM) || o.iter().any(|(k, v)| k != "extras" && has_transform(v)),
            Value::Array(a) => a.iter().any(has_transform),
            _ => false,
        }
    }
    let mut supported = false;
    for material in materials {
        let mut v = json::serialize::to_value(material).map_err(|e| format!("invalid glTF material: {e}"))?;
        if let Some(sheen) = v.get_mut("extensions").and_then(|e| e.get_mut(SHEEN)) {
            for field in ["sheenColorTexture", "sheenRoughnessTexture"] {
                if let Some(extensions) = sheen.get_mut(field).and_then(|t| t.get_mut("extensions")).and_then(Value::as_object_mut)
                    && let Some(transform) = extensions.remove(TEXTURE_TRANSFORM)
                {
                    if !transform.is_object() {
                        return Err(format!("invalid {TEXTURE_TRANSFORM} on {field}"));
                    }
                    supported = true;
                }
            }
        }
        if has_transform(&v) {
            return Err(format!("required {TEXTURE_TRANSFORM} is only supported on {SHEEN} maps"));
        }
    }
    if !supported {
        return Err(format!("required {TEXTURE_TRANSFORM} without a supported {SHEEN} map"));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct Mapping {
    #[serde(rename = "texCoord")]
    tex_coord: Option<u32>,
    #[serde(flatten)]
    uv: TextureTransform,
}

#[derive(Default, serde::Deserialize)]
struct SheenTextureExtensions {
    #[serde(rename = "KHR_texture_transform")]
    transform: Option<Mapping>,
}

/// Extension fields are untyped in gltf-json. Deserialize the index as a checked u32
/// rather than truncating an oversized JSON index to a different texture.
#[derive(serde::Deserialize)]
pub(crate) struct SheenTexture {
    pub index: u32,
    #[serde(default, rename = "texCoord")]
    tex_coord: u32,
    #[serde(default)]
    extensions: SheenTextureExtensions,
}

impl SheenTexture {
    /// A supported transform overrides the outer UV index. Only an unsupported
    /// optional transform falls back to the original textureInfo.texCoord.
    pub fn mapping(
        &self,
        sheen_required: bool,
        transform_required: bool,
        has_uv0: bool,
        mut alternate: impl FnMut(u32) -> Result<bool, String>,
    ) -> Result<(TextureTransform, Option<String>), String> {
        let identity = TextureTransform::IDENTITY;
        if let Some(t) = &self.extensions.transform {
            if !t.uv.is_finite() {
                return Err(format!("{SHEEN}: non-finite {TEXTURE_TRANSFORM}"));
            }
            let set = t.tex_coord.unwrap_or(self.tex_coord);
            if (set == 0 && has_uv0) || (set != 0 && alternate(set)?) {
                return Ok((t.uv, None));
            }
            if transform_required {
                return Err(format!("{SHEEN}: required {TEXTURE_TRANSFORM} needs unavailable TEXCOORD_{set}"));
            }
            let outer = self.tex_coord;
            if (outer == 0 && has_uv0) || (outer != 0 && outer != set && alternate(outer)?) {
                return Ok((identity, Some(format!("{TEXTURE_TRANSFORM} using TEXCOORD_{set} on {SHEEN} (using TEXCOORD_{outer})"))));
            }
        } else if self.tex_coord != 0 && alternate(self.tex_coord)? {
            return Ok((identity, None));
        }
        if self.tex_coord != 0 || !has_uv0 {
            let set = self.tex_coord;
            if sheen_required {
                return Err(format!("{SHEEN} requires unavailable TEXCOORD_{set}"));
            }
            let fallback = if has_uv0 { "using TEXCOORD_0" } else { "using constant UV" };
            return Ok((identity, Some(format!("TEXCOORD_{set} on {SHEEN} ({fallback})"))));
        }
        Ok((identity, None))
    }
}

/// Secondary UVs live in the GLB's embedded BIN, never in the material's positional
/// record. A mesh primitive has a single material, and each map may select a different
/// accessor. The unselected half always follows UV0. Share this decoder on cache hits.
pub(crate) fn alternate_uv(
    out: &mut Vec<[f32; 4]>,
    vertices: &[Vertex],
    slot: usize,
    set: u32,
    primitive: Option<&gltf::Primitive<'_>>,
    bin: Option<&[u8]>,
) -> Result<bool, String> {
    use gltf::accessor::{DataType, Dimensions};
    let (Some(p), Some(bin)) = (primitive, bin) else { return Ok(false) };
    // These paths replace or reorder vertex data. Do not silently detach a second stream.
    if p.get(&gltf::Semantic::Joints(0)).is_some() || p.morph_targets().next().is_some() {
        return Ok(false);
    }
    let Some(a) = p.get(&gltf::Semantic::TexCoords(set)) else { return Ok(false) };
    if a.sparse().is_some() || !a.view().is_some_and(|v| matches!(v.buffer().source(), gltf::buffer::Source::Bin)) {
        return Ok(false);
    }
    let types = matches!((a.data_type(), a.normalized()), (DataType::U8 | DataType::U16, true) | (DataType::F32, false));
    if !types || a.dimensions() != Dimensions::Vec2 || a.count() != vertices.len() {
        return Err(format!("{SHEEN}: invalid TEXCOORD_{set} type or count"));
    }
    let reader = p.reader(|b| matches!(b.source(), gltf::buffer::Source::Bin).then_some(bin));
    let coords = reader.read_tex_coords(set).ok_or_else(|| format!("{SHEEN}: cannot read TEXCOORD_{set}"))?.into_f32();
    if coords.len() != vertices.len() {
        return Err(format!("{SHEEN}: incomplete TEXCOORD_{set}"));
    }
    if out.is_empty() {
        out.extend(vertices.iter().map(|v| [v.uv[0], v.uv[1], v.uv[0], v.uv[1]]));
    }
    for (pair, uv) in out.iter_mut().zip(coords) {
        if !uv.iter().all(|v| v.is_finite()) {
            return Err(format!("{SHEEN}: non-finite TEXCOORD_{set}"));
        }
        pair[slot * 2..slot * 2 + 2].copy_from_slice(&uv);
    }
    Ok(true)
}

#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Sheen {
    sheen_color_factor: [f32; 3],
    pub sheen_color_texture: Option<SheenTexture>,
    pub sheen_roughness_factor: f32,
    pub sheen_roughness_texture: Option<SheenTexture>,
}

impl Sheen {
    pub fn read(ext: &gltf::json::Value, incompatible: bool) -> Result<Option<Self>, String> {
        if incompatible {
            return Err(format!("{SHEEN} cannot be combined with unlit or specular-glossiness"));
        }
        let sheen: Self = serde::Deserialize::deserialize(ext).map_err(|e| format!("invalid {SHEEN}: {e}"))?;
        if !sheen.sheen_color_factor.iter().chain([&sheen.sheen_roughness_factor]).all(|v| (0.0..=1.0).contains(v)) {
            return Err(format!("{SHEEN}: factors must be in 0..1"));
        }
        // The glTF default is black even with a color texture. Keep the original shader
        // and avoid decoding maps that cannot affect any pixel.
        Ok((sheen.sheen_color_factor != [0.0; 3]).then_some(sheen))
    }

    pub fn color(&self) -> Color {
        let [r, g, b] = self.sheen_color_factor.map(to_srgb);
        Color::rgb(r, g, b)
    }
}

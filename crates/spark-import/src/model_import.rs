//! Portable offline model artifacts. Untrusted artifacts are validated before publication.

pub mod clusters;
mod dependencies;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use glam::{Vec2, Vec3};

use crate::model::{Interpolation, Primitive, UNREAD_DEPENDENCY, check_tree, external_model_path};
use crate::sink::{PreparedModel, PreparedModelWithStreams, SheenStreams, Uv2Streams};
use dependencies::Dependencies;
use spark_types::MeshId;
use spark_types::clock::SystemTime;
use spark_types::material::TextureTransform;
use spark_types::material::wire::{Extra, SheenTable};
use spark_types::mesh::{Aabb, MeshData, ShapeHint, Vertex};

/// Everything a primitive can need: other UV sets, coordinates per map, fields newer than the frozen material record.
/// Written only for sources that use one of them ([`newer`]), so all other caches stay what they were.
const FULL_MAGIC: &[u8; 8] = b"SPKMDL05";
const SHEEN_MAGIC: &[u8; 8] = b"SPKMDL04";
const MAGIC: &[u8; 8] = b"SPKMDL03";
const LEGACY_MAGIC: &[u8; 8] = b"SPKMDL02";
const MAX_DECODED: usize = 512 * 1024 * 1024;
const HEADER: usize = 41;
pub type Simplifier = fn(&MeshData, usize, f32) -> Vec<u32>;

/// What a model is imported with. Part of the cache: other options make it stale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportOptions {
    /// Simplified versions for distances.
    pub lod: bool,
    /// Virtual geometry, in a file of its own beside the cache ([`clusters`]).
    pub clusters: bool,
}

impl ImportOptions {
    fn flags(self) -> u8 {
        u8::from(self.lod) | u8::from(self.clusters) << 1
    }
}

pub struct ModelImportInfo<'a> {
    pub nodes: usize,
    pub clips: usize,
    pub base_triangles: usize,
    pub lod_levels: usize,
    /// Meshes with virtual geometry, and the triangles their originals have.
    pub clustered: (usize, u64),
    pub dependencies: &'a BTreeMap<String, [u8; 32]>,
}

// Simplification changes vertex indices, so a static LOD cannot use skin weights or morph deltas.
// Old SPKMDL02 files may contain such unused levels; keep reading them without advertising them.
fn supports_static_lod(primitive: &Primitive) -> bool {
    primitive.skin.is_none() && primitive.morph_targets.is_empty()
}

impl PreparedModel {
    /// Counts and dependencies used by the offline asset report.
    pub fn import_info(&self) -> ModelImportInfo<'_> {
        self.info(None)
    }

    fn info(&self, streams: Option<&SheenStreams>) -> ModelImportInfo<'_> {
        let mut base_triangles = 0;
        let mut lod_levels = 0;
        for primitive in self.model.meshes.iter().flatten() {
            if let Some((mesh, _)) = self.meshes.get(primitive.mesh.0 as usize) {
                base_triangles += mesh.indices.len() / 3;
                if supports_static_lod(primitive) && !streams.is_some_and(|s| s.contains_key(&primitive.mesh)) {
                    lod_levels += primitive.lod.len();
                }
            }
        }
        ModelImportInfo {
            nodes: self.model.nodes.len(),
            clips: self.model.clips.len(),
            base_triangles,
            lod_levels,
            clustered: (self.clusters.len(), self.clusters.values().map(|c| c.table.triangles).sum()),
            dependencies: &self.model.dependencies,
        }
    }
}

impl PreparedModelWithStreams {
    /// Excludes unused generated levels that predate alternate UV support.
    pub fn import_info(&self) -> ModelImportInfo<'_> {
        self.prepared.info(Some(&self.sheen_uvs))
    }
}

/// Model sources accepted by the cache compiler and the project import profile.
pub const SOURCE_EXTENSIONS: &[&str] = &["glb", "gltf", "blend"];

pub fn supported(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| SOURCE_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

pub fn cache_path(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(root).ok()?;
    let mut name = relative.file_name()?.to_os_string();
    name.push(".spmdl");
    Some(root.join(crate::texture_import::DIRECTORY).join(relative.with_file_name(name)))
}

/// A runtime load may only consume a model cache supplied alongside its source.
pub fn runtime_cache_path(root: &Path, source: &Path) -> Option<PathBuf> {
    cache_path(root, source).filter(|cache| spark_types::vfs::same_layer(source, cache))
}

fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    let mut sha = spark_codecs::sha256::Sha256::new();
    sha.update(bytes);
    sha.finalize()
}

fn read_dependency(owner: &Path, file: &Path) -> Option<Vec<u8>> {
    let relative = file.strip_prefix(owner.parent()?).ok()?.to_str()?;
    spark_types::vfs::read_companion(owner, relative).ok()
}

/// Original API for callers staging only the UV0 payload.
pub fn load(
    root: &Path,
    path: PathBuf,
    stamp: Option<SystemTime>,
    bytes: &[u8],
    cancelled: &dyn Fn() -> bool,
) -> Result<PreparedModel, String> {
    load_impl(root, path, stamp, bytes, cancelled, false).map(|p| p.prepared)
}

/// Load from the project cache or source, retaining optional source-derived vertex streams.
pub fn load_with_streams(
    root: &Path,
    path: PathBuf,
    stamp: Option<SystemTime>,
    bytes: &[u8],
    cancelled: &dyn Fn() -> bool,
) -> Result<PreparedModelWithStreams, String> {
    load_impl(root, path, stamp, bytes, cancelled, true)
}

fn load_impl(
    root: &Path,
    path: PathBuf,
    stamp: Option<SystemTime>,
    bytes: &[u8],
    cancelled: &dyn Fn() -> bool,
    with_streams: bool,
) -> Result<PreparedModelWithStreams, String> {
    if cancelled() {
        return Err("model loading cancelled".into());
    }
    let bytes = &*crate::blend::source(&path, bytes, cancelled)?;
    if let Some(cache) = runtime_cache_path(root, &path)
        && let Ok(encoded) = spark_types::vfs::read(&cache)
        && let Some(mut model) = decode_with(&path, stamp, bytes, &encoded, with_streams, |file| read_dependency(&path, file))
    {
        clusters::attach(&mut model.prepared, &cache, &encoded);
        return Ok(named(refined(model, &path), bytes));
    }
    let source = path.clone();
    PreparedModelWithStreams::read(path, stamp, bytes, cancelled, with_streams).map(|model| named(refined(model, &source), bytes))
}

/// The morph targets get the names most tools write next to a mesh (`extras.targetNames`).
fn named(mut model: PreparedModelWithStreams, source: &[u8]) -> PreparedModelWithStreams {
    use gltf::json;
    if !model.prepared.model.meshes.iter().flatten().any(|p| !p.morph_targets.is_empty()) {
        return model;
    }
    #[derive(Default, serde::Deserialize)]
    #[serde(default)]
    struct Source {
        meshes: Vec<Mesh>,
    }
    #[derive(Default, serde::Deserialize)]
    #[serde(default)]
    struct Mesh {
        extras: json::Value,
    }
    let glb = source.starts_with(b"glTF").then(|| gltf::Glb::from_slice(source).ok()).flatten();
    let text = glb.as_ref().map_or(source, |g| g.json.as_ref());
    let Ok(source) = json::deserialize::from_slice::<Source>(text) else { return model };
    for (parts, mesh) in model.prepared.model.meshes.iter_mut().zip(&source.meshes) {
        let Some(names) = mesh.extras.get("targetNames").and_then(|n| n.as_array()) else { continue };
        for part in parts {
            for (target, name) in part.morph_targets.iter_mut().zip(names) {
                target.name = name.as_str().unwrap_or_default().to_string();
            }
        }
    }
    model
}

/// The clips as the settings file next to the model wants them. A cache holds them as the source has them.
pub fn refined(mut model: PreparedModelWithStreams, path: &Path) -> PreparedModelWithStreams {
    crate::clips::refine(&mut model.prepared.model, path);
    model
}

pub fn is_current(path: &Path, source: &[u8], cache: &[u8], options: ImportOptions) -> bool {
    is_current_with(path, source, cache, options, |file| read_dependency(path, file))
}

/// Validate a prepared model against one dependency source, e.g. the staged player pack.
/// The callback receives the model's parent joined with a validated relative path.
/// A missing dependency invalidates this cache; no fallback to the authoring directory.
pub fn is_current_with(
    path: &Path,
    source: &[u8],
    cache: &[u8],
    options: ImportOptions,
    read: impl FnMut(&Path) -> Option<Vec<u8>>,
) -> bool {
    cache.get(40) == Some(&options.flags()) && decode_with(path, None, source, cache, true, read).is_some()
}

pub fn decode(path: &Path, stamp: Option<SystemTime>, source: &[u8], cache: &[u8]) -> Option<PreparedModel> {
    decode_with(path, stamp, source, cache, false, |file| read_dependency(path, file)).map(|p| p.prepared)
}

/// Rebuild alternate streams from the exact fingerprinted source without modifying the cache.
pub fn decode_with_streams(path: &Path, stamp: Option<SystemTime>, source: &[u8], cache: &[u8]) -> Option<PreparedModelWithStreams> {
    decode_with(path, stamp, source, cache, true, |file| read_dependency(path, file))
}

// Bincode stores struct fields in order without field names. Decode the old 12-float
// record explicitly: serde defaults alone would steal four floats from the next vertex.
// Expand to the final size while reading, not via a second copy of the whole vertex buffer.
type VertexV2 = ([f32; 3], [f32; 3], [f32; 2], [f32; 4]);

#[repr(transparent)]
#[derive(serde::Deserialize)]
#[serde(from = "VertexV2")]
struct UpgradedVertex(Vertex);

impl From<VertexV2> for UpgradedVertex {
    fn from((position, normal, uv, tangent): VertexV2) -> Self {
        Self(Vertex { position, normal, uv, tangent, ..Default::default() })
    }
}

fn decode_v2(raw: &[u8]) -> Option<(PreparedModel, usize)> {
    type MeshV2 = (Vec<UpgradedVertex>, Vec<u32>, ShapeHint);
    type ModelV2 = (crate::ModelData, Vec<(MeshV2, Aabb)>, Vec<spark_types::ImageData>);
    let ((model, meshes, textures), read): (ModelV2, usize) =
        bincode::serde::decode_from_slice(raw, bincode::config::standard().with_limit::<MAX_DECODED>()).ok()?;
    let meshes = meshes
        .into_iter()
        .map(|((vertices, indices, shape), bounds)| {
            let vertices = vertices.into_iter().map(|v| v.0).collect();
            (MeshData { vertices, indices, shape }, bounds)
        })
        .collect();
    Some((
        PreparedModel { path: PathBuf::new(), stamp: None, model, meshes, textures, uv2: Uv2Streams::new(), clusters: Default::default() },
        read,
    ))
}

fn decode_with(
    path: &Path,
    stamp: Option<SystemTime>,
    source: &[u8],
    cache: &[u8],
    with_streams: bool,
    mut dependency: impl FnMut(&Path) -> Option<Vec<u8>>,
) -> Option<PreparedModelWithStreams> {
    let legacy = cache.starts_with(LEGACY_MAGIC);
    let with_sheen = cache.starts_with(SHEEN_MAGIC);
    let full = cache.starts_with(FULL_MAGIC);
    if !supported(path)
        || cache.len() < HEADER
        || (!legacy && !with_sheen && !full && !cache.starts_with(MAGIC))
        || cache[8..40] != fingerprint(source)
        || cache[40] > 3
    {
        return None;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&cache[HEADER..], MAX_DECODED).ok()?;
    let config = bincode::config::standard().with_limit::<MAX_DECODED>();
    let mut sheen_uvs = SheenStreams::new();
    let (mut model, read) = if legacy {
        decode_v2(&raw)?
    } else if full {
        let ((mut prepared, parts), read) = bincode::serde::decode_from_slice::<(PreparedModel, Parts), _>(&raw, config).ok()?;
        sheen_uvs = parts.restore(&mut prepared)?;
        (prepared, read)
    } else if with_sheen {
        let ((mut prepared, layers), read) = bincode::serde::decode_from_slice::<(PreparedModel, SheenTable), _>(&raw, config).ok()?;
        layers.restore(prepared.model.meshes.iter_mut().flatten().map(|p| &mut p.material).enumerate()).ok()?;
        (prepared, read)
    } else {
        bincode::serde::decode_from_slice(&raw, config).ok()?
    };
    if read != raw.len() || !valid(&model) {
        return None;
    }
    // This format has nothing to rebuild from the source: only what the source refers to must still be there.
    if full {
        spark_types::panics::caught(|| -> Result<(), String> {
            check_source(source, &mut model, false, None, None)?;
            Dependencies::new(path, &mut dependency).finish(&model.model.dependencies)
        })
        .ok()?
        .ok()?;
        if !with_streams && !sheen_uvs.is_empty() {
            return None;
        }
        model.path = path.to_path_buf();
        model.stamp = stamp;
        return Some(PreparedModelWithStreams { prepared: model, sheen_uvs });
    }
    // An older SPKMDL02 may have cached the runtime fallback, even with a matching image hash.
    let notices = spark_types::panics::caught(|| {
        let inputs = Dependencies::new(path, &mut dependency);
        check_source(source, &mut model, legacy, with_streams.then_some(&mut sheen_uvs), Some(inputs))
    })
    .ok()?
    .ok()?;
    for notice in notices {
        log::warn!("{}: {notice} is not supported and was ignored", model.model.name);
    }
    model.path = path.to_path_buf();
    model.stamp = stamp;
    Some(PreparedModelWithStreams { prepared: model, sheen_uvs })
}

/// Check triangle attributes, material factors and images without decoding textures.
/// Cold compilation already decoded the UVs. On cache hits restore from fingerprinted
/// inputs only, using the same staged or live provider for all dependencies.
/// Checking *all* declared images would break lazy imports, e.g. a material not used by any triangle.
/// Return non-fatal UV diagnostics so warm loads don't make an unsupported mapping disappear.
fn check_source(
    source: &[u8],
    prepared: &mut PreparedModel,
    legacy: bool,
    mut streams: Option<&mut SheenStreams>,
    mut inputs: Option<Dependencies<'_>>,
) -> Result<BTreeSet<String>, String> {
    use crate::model::sheen::{SHEEN, Sheen, TEXTURE_TRANSFORM};
    use gltf::json::{self, validation::Checked};

    #[derive(Default, serde::Deserialize)]
    #[serde(default)]
    struct References {
        meshes: Vec<json::Mesh>,
        materials: Vec<json::Material>,
        textures: Vec<json::Texture>,
        images: Vec<json::Image>,
        scenes: Vec<json::Scene>,
        #[serde(rename = "extensionsRequired")]
        required: Vec<String>,
        #[serde(rename = "extensionsUsed")]
        used: Vec<String>,
    }

    let model = &mut prepared.model;
    let glb;
    let (bytes, bin) = if source.starts_with(b"glTF") {
        glb = gltf::Glb::from_slice(source).map_err(|_| "invalid GLB header")?;
        (glb.json.as_ref(), glb.bin.as_deref())
    } else {
        (source, None)
    };
    let mut refs: References = json::deserialize::from_slice(bytes).map_err(|_| "invalid glTF materials")?;
    crate::model::prepare_textures(&mut refs.textures)?;
    let sheen_required = refs.required.iter().any(|e| e == SHEEN);
    let transform_required = refs.required.iter().any(|e| e == TEXTURE_TRANSFORM);
    // Same required-extension allowlist as gltf::Document::from_json on a cold load.
    for name in &refs.required {
        if !crate::model::understands(name) {
            return Err(format!("unsupported required extension {name}"));
        }
    }
    // Only the caches of older importers come with their inputs: they know nothing of what `newer` asks for.
    if inputs.is_some() && newer(&refs.meshes, &refs.materials, &refs.used, refs.scenes.len())? {
        return Err("a cache of an importer that ignored a part of this model".into());
    }
    // Only warm, stream-aware loads need an accessor index. The source and external
    // buffers are already covered by the existing cache hashes.
    let primitives = refs.meshes.iter().flat_map(|mesh| &mesh.primitives);
    let doc = if streams.is_some()
        && inputs.is_some()
        && refs.materials.iter().any(|m| m.extensions.as_ref().is_some_and(|e| e.others.contains_key(SHEEN)))
        && primitives.clone().any(|p| p.attributes.keys().any(|a| matches!(a, Checked::Valid(gltf::Semantic::TexCoords(1..)))))
    {
        let mut json: json::Root = json::deserialize::from_slice(bytes).map_err(|_| "invalid glTF accessors")?;
        json.extensions_required.retain(|name| name != SHEEN && name != TEXTURE_TRANSFORM);
        Some(gltf::Document::from_json(json).map_err(|_| "invalid glTF accessors")?)
    } else {
        None
    };
    let mut source_primitives = doc.as_ref().into_iter().flat_map(|doc| doc.meshes()).flat_map(|m| m.primitives());
    let mut notices = BTreeSet::new();
    let mut baked = model.meshes.iter_mut().flatten().enumerate();
    for primitive in primitives {
        let source_primitive = source_primitives.next();
        if !matches!(primitive.mode, Checked::Valid(mode) if crate::model::read::has_triangles(mode)) {
            continue;
        }
        // The old importer ignored COLOR_0 even when the source hash matched. Reload
        // those primitives from the source instead of silently turning their colors white.
        if legacy && primitive.attributes.contains_key(&Checked::Valid(gltf::Semantic::Colors(0))) {
            return Err("SPKMDL02 cannot preserve COLOR_0".into());
        }
        let (index, asset) = baked.next().ok_or("missing triangle primitive")?;
        // Staging allocates one mesh per triangle primitive in document order. Never
        // attach a recovered stream to a cache that swapped or aliased local ids.
        if doc.is_some() && index != asset.mesh.0 as usize {
            return Err("invalid cached mesh order for alternate UVs".into());
        }
        let material = &mut asset.material;
        let Some(id) = primitive.material else {
            if material.sheen_color.is_some() || material.sheen_color_map.is_some() || material.sheen_roughness_map.is_some() {
                return Err("unexpected fabric material".into());
            }
            continue;
        };
        let m = refs.materials.get(id.value()).ok_or("invalid material index")?;
        let pbr = &m.pbr_metallic_roughness;
        let specular = m.extensions.as_ref().and_then(|e| e.pbr_specular_glossiness.as_ref());
        let sheen = m
            .extensions
            .as_ref()
            .and_then(|e| e.others.get(SHEEN).map(|ext| (ext, e.unlit.is_some())))
            .map(|(ext, unlit)| Sheen::read(ext, unlit || specular.is_some()))
            .transpose()?
            .flatten();
        let color_texture = sheen.as_ref().and_then(|s| s.sheen_color_texture.as_ref());
        let roughness_texture = sheen.as_ref().and_then(|s| s.sheen_roughness_texture.as_ref());
        // The source is mandatory and fingerprinted for every cache hit. Restore the two
        // small transforms here, including for v4 caches cooked before transform support.
        let has_uv0 = primitive.attributes.contains_key(&Checked::Valid(gltf::Semantic::TexCoords(0)));
        let (generated, _) = prepared.meshes.get(asset.mesh.0 as usize).ok_or("missing triangle mesh")?;
        let mut sheen_uvs = Vec::new();
        let maps = [(color_texture, &mut material.sheen_color_uv), (roughness_texture, &mut material.sheen_roughness_uv)];
        for (slot, (map, uv)) in maps.into_iter().enumerate() {
            if let (Some(info), Some(inputs)) = (map, inputs.as_mut()) {
                let (transform, notice) = info.mapping(sheen_required, transform_required, has_uv0, |set| {
                    use crate::model::sheen::{alternate_accessor, alternate_uv};
                    let Some(p) = source_primitive.as_ref() else { return Ok(false) };
                    let Some(accessor) = alternate_accessor(p, set, asset.skin.is_some()) else { return Ok(false) };
                    inputs.prepare(&accessor, &model.dependencies)?;
                    let buffers = &*inputs;
                    alternate_uv(&mut sheen_uvs, &generated.vertices, slot, set, &accessor, false, |b| buffers.buffer(b, bin))
                })?;
                *uv = transform;
                if let Some(notice) = notice {
                    notices.insert(notice);
                }
            }
        }
        if !sheen_uvs.is_empty()
            && let Some(streams) = streams.as_deref_mut()
        {
            if !asset.morph_targets.is_empty() {
                return Err("unexpected morph targets for alternate UVs".into());
            }
            streams.insert(asset.mesh, sheen_uvs.into_boxed_slice());
            if !asset.lod.is_empty() {
                // Older caches remain usable, including any explicit level references.
                notices.insert(format!("{SHEEN} alternate UVs (using full detail instead of generated LOD)"));
            }
        }
        // Before v4 the source hash matched even for an import which had ignored RGB sheen.
        if material.sheen_color != sheen.as_ref().map(Sheen::color)
            || sheen
                .as_ref()
                .is_some_and(|s| !material.pbr || material.sheen != 1.0 || material.sheen_roughness != s.sheen_roughness_factor)
            || (color_texture.is_none() && material.sheen_color_map.is_some())
            || (roughness_texture.is_none() && material.sheen_roughness_map.is_some())
        {
            return Err("stale fabric material".into());
        }
        // Old caches have the same source hash but may hide the coat in the classic shader or
        // bake in sharp glass (0.05) instead of the glTF roughness. Reimport only affected models.
        if let Some(ext) = &m.extensions {
            if let Some(coat) = ext.others.get("KHR_materials_clearcoat") {
                let (amount, roughness) = crate::model::clearcoat_factors(coat);
                if amount > 0.0 && (!material.pbr || material.clearcoat != amount || material.clearcoat_roughness != roughness) {
                    return Err("stale clear coat material".into());
                }
            }
            if let Some(glass) = &ext.transmission {
                let amount = glass.transmission_factor.0.clamp(0.0, 1.0);
                let roughness = specular.map_or(pbr.roughness_factor.0, |sg| 1.0 - sg.glossiness_factor.0).clamp(0.0, 1.0);
                if amount > 0.0 && (!material.pbr || material.transmission != amount || material.roughness != roughness) {
                    return Err("stale transmissive material".into());
                }
            }
        }
        // The interactive loader may warn and substitute an untextured material. A cache
        // must never turn that fallback into a successful import of the original asset.
        let slots = [
            (pbr.base_color_texture.as_ref().map(|t| t.index), material.texture),
            (pbr.metallic_roughness_texture.as_ref().map(|t| t.index), material.orm_map),
            (m.normal_texture.as_ref().map(|t| t.index), material.normal_map),
            (m.occlusion_texture.as_ref().map(|t| t.index), material.orm_map),
            (m.emissive_texture.as_ref().map(|t| t.index), material.emissive_map),
            (color_texture.map(|t| json::Index::new(t.index)), material.sheen_color_map),
            (roughness_texture.map(|t| json::Index::new(t.index)), material.sheen_roughness_map),
            (specular.and_then(|s| s.diffuse_texture.as_ref()).map(|t| t.index), material.texture),
        ];
        for (index, loaded) in slots {
            let Some(index) = index else { continue };
            let image = refs.textures.get(index.value()).ok_or("invalid texture index")?.source.value();
            let uri = refs.images.get(image).ok_or("invalid image index")?.uri.as_deref();
            if let Some(uri) = uri.filter(|u| !u.starts_with("data:")) {
                let path = external_model_path(uri).ok_or_else(|| format!("unsupported material image URI '{uri}'"))?;
                let name = path.to_string_lossy().replace('\\', "/");
                if loaded.is_none() || !model.dependencies.contains_key(&name) {
                    return Err(format!("missing or undecodable material image '{name}'"));
                }
            } else if loaded.is_none() {
                return Err(format!("cannot decode embedded material image {image}"));
            }
        }
    }
    if doc.is_some() && baked.next().is_some() {
        return Err("extra cached primitive for alternate UVs".into());
    }
    if let Some(streams) = streams
        && !streams.is_empty()
        && model.meshes.iter().flatten().flat_map(|p| &p.lod).any(|(_, id)| streams.contains_key(id))
    {
        return Err("cached detail mesh aliases alternate UVs".into());
    }
    if let Some(inputs) = inputs {
        inputs.finish(&model.dependencies)?;
    }
    Ok(notices)
}

/// Whether a model uses something that importers before `SPKMDL05` left out or refused.
fn newer(meshes: &[gltf::json::Mesh], materials: &[gltf::json::Material], used: &[String], scenes: usize) -> Result<bool, String> {
    use crate::model::{ANISOTROPY, EMISSIVE_STRENGTH, IRIDESCENCE, read::QUANTIZATION, sheen::SHEEN, uvs::Slots};
    use gltf::json::{mesh::Mode, validation::Checked};
    if scenes > 1 || used.iter().any(|e| e == QUANTIZATION) {
        return Ok(true);
    }
    for m in materials {
        let others = m.extensions.as_ref().map(|e| &e.others);
        if !Slots::read(m)?.plain()
            || others.is_some_and(|e| [ANISOTROPY, EMISSIVE_STRENGTH, IRIDESCENCE].iter().any(|k| e.contains_key(*k)))
        {
            return Ok(true);
        }
    }
    let alternate_fabric = |material: Option<gltf::json::Index<gltf::json::Material>>| {
        let sheen = material.and_then(|id| materials.get(id.value())).and_then(|m| m.extensions.as_ref()).and_then(|e| e.others.get(SHEEN));
        sheen
            .and_then(|ext| Sheen::read(ext, false).ok().flatten())
            .is_some_and(|s| [s.sheen_color_texture, s.sheen_roughness_texture].into_iter().flatten().any(|t| t.alternate()))
    };
    use crate::model::sheen::Sheen;
    Ok(meshes.iter().flat_map(|m| &m.primitives).any(|p| {
        matches!(p.mode, Checked::Valid(Mode::TriangleStrip | Mode::TriangleFan))
            || p.attributes.contains_key(&Checked::Valid(gltf::Semantic::Joints(1)))
            || p.targets.as_ref().is_some_and(|t| !t.is_empty()) && alternate_fabric(p.material)
    }))
}

/// What [`FULL_MAGIC`] stores beside the model. Materials are counted through all meshes, streams name their mesh.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Parts {
    sheen: Option<SheenTable>,
    sheen_uv: Vec<(usize, [TextureTransform; 2])>,
    extra: Vec<(usize, Extra)>,
    sheen_uvs: Vec<(MeshId, Box<[[f32; 4]]>)>,
    uv2: Vec<(MeshId, Box<[[f32; 2]]>)>,
}

impl Parts {
    fn capture(prepared: &PreparedModel, streams: &SheenStreams) -> Self {
        let materials = || prepared.model.meshes.iter().flatten().map(|p| &p.material).enumerate();
        let sheen = SheenTable::capture(materials());
        Self {
            sheen: (!sheen.is_empty()).then_some(sheen),
            sheen_uv: materials().map(|(i, m)| (i, m.sheen_uv())).filter(|(_, uv)| *uv != [TextureTransform::IDENTITY; 2]).collect(),
            extra: materials().filter_map(|(i, m)| Some((i, Extra::capture(m)?))).collect(),
            sheen_uvs: streams.iter().map(|(id, uvs)| (*id, uvs.clone())).collect(),
            uv2: prepared.uv2.iter().map(|(id, uvs)| (*id, uvs.clone())).collect(),
        }
    }

    /// `None`: the file was damaged.
    fn restore(self, prepared: &mut PreparedModel) -> Option<SheenStreams> {
        let mut materials: Vec<_> = prepared.model.meshes.iter_mut().flatten().map(|p| &mut p.material).collect();
        if let Some(sheen) = self.sheen {
            sheen.restore(materials.iter_mut().map(|m| &mut **m).enumerate()).ok()?;
        }
        for (i, uv) in self.sheen_uv {
            if !uv.iter().all(|t| t.is_finite()) {
                return None;
            }
            let m = materials.get_mut(i)?;
            [m.sheen_color_uv, m.sheen_roughness_uv] = uv;
        }
        for (i, extra) in self.extra {
            extra.restore(materials.get_mut(i)?);
        }
        let fits = |id: MeshId, count: usize| prepared.meshes.get(id.0 as usize).is_some_and(|(mesh, _)| mesh.vertices.len() == count);
        if self.sheen_uvs.iter().any(|(id, uvs)| !fits(*id, uvs.len()) || !uvs.iter().flatten().all(|v| v.is_finite()))
            || self.uv2.iter().any(|(id, uvs)| !fits(*id, uvs.len()) || !uvs.iter().flatten().all(|v| v.is_finite()))
        {
            return None;
        }
        prepared.uv2 = self.uv2.into_iter().collect();
        Some(self.sheen_uvs.into_iter().collect())
    }
}

fn valid(prepared: &PreparedModel) -> bool {
    let model = &prepared.model;
    let node_count = model.nodes.len();
    let valid_node = |n: &usize| *n < node_count;
    let valid_mesh = |id: MeshId| (id.0 as usize) < prepared.meshes.len();
    if !model.roots.iter().all(valid_node)
        || model.nodes.iter().any(|node| {
            node.parent.is_some_and(|p| !valid_node(&p))
                || !node.children.iter().all(valid_node)
                || node.skin.is_some_and(|skin| skin >= model.skins.len())
                || node.mesh.is_some_and(|mesh| mesh >= model.meshes.len())
                || !(node.scale.is_finite() && node.translation.is_finite() && node.rotation.is_finite())
                || node.morph_weights.iter().any(|weight| !weight.is_finite())
        })
        || check_tree(&model.nodes).is_err()
        || prepared.textures.iter().any(|texture| texture.width == 0 || texture.height == 0 || texture.validate().is_err())
    {
        return false;
    }
    for (mesh, _) in &prepared.meshes {
        if !mesh.indices.len().is_multiple_of(3)
            || mesh.indices.iter().any(|&i| i as usize >= mesh.vertices.len())
            || mesh.vertices.iter().any(|v| {
                v.position.iter().chain(&v.normal).chain(&v.uv).chain(&v.tangent).any(|c| !c.is_finite())
                    || !v.color.iter().all(|c| (0.0..=1.0).contains(c))
            })
        {
            return false;
        }
    }
    for parts in &model.meshes {
        if let Some(first) = parts.first()
            && parts.iter().any(|part| part.morph_targets.len() != first.morph_targets.len())
        {
            return false;
        }
    }
    for node in &model.nodes {
        let count = node.mesh.and_then(|m| model.meshes.get(m)).and_then(|parts| parts.first()).map_or(0, |p| p.morph_targets.len());
        if !node.morph_weights.is_empty() && node.morph_weights.len() != count {
            return false;
        }
    }
    for primitive in model.meshes.iter().flatten() {
        if !valid_mesh(primitive.mesh)
            || primitive.lod.iter().any(|(distance, mesh)| !distance.is_finite() || *distance <= 0.0 || !valid_mesh(*mesh))
        {
            return false;
        }
        let vertex_count = prepared.meshes[primitive.mesh.0 as usize].0.vertices.len();
        if primitive.morph_targets.iter().any(|target| {
            [&target.positions, &target.normals, &target.tangents]
                .into_iter()
                .any(|data| (!data.is_empty() && data.len() != vertex_count) || data.iter().flatten().any(|value| !value.is_finite()))
        }) {
            return false;
        }
        if primitive.skin.as_ref().is_some_and(|skin| {
            skin.joints.len() != vertex_count
                || skin.weights.len() != vertex_count
                || skin.weights.iter().flatten().any(|weight| !weight.is_finite())
        }) {
            return false;
        }
        let material = primitive.material;
        if material.shader.is_some() || material.textures().any(|id| id.0 as usize >= prepared.textures.len()) {
            return false;
        }
    }
    model.skins.iter().all(|skin| skin.joints.iter().all(valid_node) && skin.inverse_bind.iter().all(|matrix| matrix.is_finite()))
        && model.clips.iter().all(|clip| {
            clip.duration.is_finite()
                && clip.channels.iter().all(|channel| {
                    let stride = if channel.interpolation == Interpolation::Cubic { 3 } else { 1 };
                    valid_node(&channel.node)
                        && channel.values.len() >= channel.times.len().saturating_mul(stride)
                        && channel.values.iter().all(|v| v.is_finite())
                        && channel.times.iter().all(|t| t.is_finite())
                        && channel.times.windows(2).all(|pair| pair[0] <= pair[1])
                })
                && clip.morph_channels.iter().all(|channel| {
                    let stride = if channel.interpolation == Interpolation::Cubic { 3 } else { 1 };
                    valid_node(&channel.node)
                        && channel.count > 0
                        && channel.values.len() == channel.times.len().saturating_mul(stride).saturating_mul(channel.count)
                        && model.nodes[channel.node]
                            .mesh
                            .and_then(|m| model.meshes.get(m))
                            .and_then(|p| p.first())
                            .is_some_and(|p| p.morph_targets.len() == channel.count)
                        && channel.values.iter().all(|v| v.is_finite())
                        && channel.times.iter().all(|t| t.is_finite())
                        && channel.times.windows(2).all(|pair| pair[0] <= pair[1])
                })
        })
}

pub fn compile(path: &Path, source: &[u8], simplify: Option<Simplifier>) -> Result<Vec<u8>, String> {
    compile_with(path, source, simplify, None)
}

/// The cache of a model with virtual geometry and the contents of the cluster file beside it. Without the clusters the
/// model still loads, with the coarse meshes that stand in for them.
pub fn compile_clustered(path: &Path, source: &[u8], simplify: Option<Simplifier>) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut built = clusters::Meshes::new();
    let model = compile_with(path, source, simplify, Some(&mut built))?;
    let file = clusters::encode(&model, built)?;
    Ok((model, file))
}

fn compile_with(
    path: &Path,
    source: &[u8],
    simplify: Option<Simplifier>,
    clusters: Option<&mut clusters::Meshes>,
) -> Result<Vec<u8>, String> {
    let options = ImportOptions { lod: simplify.is_some(), clusters: clusters.is_some() };
    let (mut prepared, mut streams) = PreparedModelWithStreams::from_bytes(path.to_path_buf(), None, source)?.into_parts();
    if let Some((name, _)) = prepared.model.dependencies.iter().find(|(_, hash)| **hash == UNREAD_DEPENDENCY) {
        return Err(format!("cannot cache model '{}': failed to read external dependency '{name}'", path.display()));
    }
    if !valid(&prepared) {
        return Err("model has invalid geometry or animation data".into());
    }
    if supported(path) {
        spark_types::panics::caught(|| check_source(source, &mut prepared, false, None, None))
            .map_err(|_| "malformed glTF material data")?
            .map_err(|error| format!("cannot cache model '{}': {error}", path.display()))?;
    }
    for primitive in prepared.model.meshes.iter().flatten() {
        // The tangents belong to the normal map: they follow the coordinates it is read with.
        let map = primitive.material.map_uvs.table().normal;
        let uv2 = prepared.uv2.get(&primitive.mesh).filter(|_| map.second);
        let Some((mesh, _)) = prepared.meshes.get_mut(primitive.mesh.0 as usize) else { continue };
        let uvs: Vec<Vec2> = match uv2 {
            Some(uv2) => uv2.iter().map(|uv| map.apply(Vec2::from(*uv))).collect(),
            None => mesh.vertices.iter().map(|v| map.apply(Vec2::from(v.uv))).collect(),
        };
        bake_tangents_along(mesh, &uvs);
    }
    if let Some(built) = clusters {
        *built = clusters::build(&mut prepared, &mut streams)?;
    }
    if let Some(simplify) = simplify {
        for primitive in prepared.model.meshes.iter_mut().flatten().filter(|primitive| supports_static_lod(primitive)) {
            let (mesh, bounds) = &prepared.meshes[primitive.mesh.0 as usize];
            if streams.contains_key(&primitive.mesh) {
                log::warn!("{}: keeping full detail for a primitive with alternate sheen UVs", path.display());
                continue;
            }
            let size = bounds.size().max_element().max(0.1);
            if mesh.indices.len() < 96 {
                continue;
            }
            let mut last_count = mesh.indices.len();
            let mut generated = Vec::new();
            for (divisor, distance, tolerance) in [(2, 12.0, 0.01), (5, 28.0, 0.03)] {
                let target = (mesh.indices.len() / (divisor * 3)) * 3;
                let indices = simplify(mesh, target, tolerance);
                if !indices.is_empty() && indices.len() < last_count {
                    last_count = indices.len();
                    let uv2 = prepared.uv2.get(&primitive.mesh).map(|uvs| in_first_use_order(uvs, &indices));
                    generated.push((size * distance, compact(mesh, indices), uv2));
                }
            }
            for (distance, mesh, uv2) in generated {
                let id = MeshId(prepared.meshes.len() as u32);
                if let Some(uv2) = uv2 {
                    prepared.uv2.insert(id, uv2);
                }
                let bounds = mesh.bounds();
                prepared.meshes.push((mesh, bounds));
                primitive.lod.push((distance, id));
            }
        }
    }
    // The older formats look their extra coordinates up in the source, where a simplified mesh has no counterpart.
    if options.clusters || (supported(path) && uses_newer(source)?) {
        let parts = Parts::capture(&prepared, &streams);
        let data = bincode::serde::encode_to_vec((&prepared, parts), bincode::config::standard()).map_err(|error| error.to_string())?;
        return pack(FULL_MAGIC, data, source, options);
    }
    encode(&prepared, source, options)
}

fn uses_newer(source: &[u8]) -> Result<bool, String> {
    let gltf = gltf::Gltf::from_slice_without_validation(source).map_err(|e| e.to_string())?;
    let json = gltf.document.into_json();
    newer(&json.meshes, &json.materials, &json.extensions_used, json.scenes.len())
}

fn encode(prepared: &PreparedModel, source: &[u8], options: ImportOptions) -> Result<Vec<u8>, String> {
    let sheen = SheenTable::capture(prepared.model.meshes.iter().flatten().map(|p| &p.material).enumerate());
    let config = bincode::config::standard();
    let (magic, data) = if sheen.is_empty() {
        (MAGIC, bincode::serde::encode_to_vec(prepared, config))
    } else {
        (SHEEN_MAGIC, bincode::serde::encode_to_vec((prepared, sheen), config))
    };
    pack(magic, data.map_err(|error| error.to_string())?, source, options)
}

fn pack(magic: &[u8; 8], data: Vec<u8>, source: &[u8], options: ImportOptions) -> Result<Vec<u8>, String> {
    if data.len() > MAX_DECODED {
        return Err(format!("prepared model is larger than {} MiB", MAX_DECODED >> 20));
    }
    let mut cache = magic.to_vec();
    cache.extend(fingerprint(source));
    cache.push(options.flags());
    cache.extend(miniz_oxide::deflate::compress_to_vec_zlib(&data, 6));
    Ok(cache)
}

/// Data of the vertices that [`compact`] keeps, in the order it puts them.
fn in_first_use_order<T: Copy>(data: &[T], indices: &[u32]) -> Box<[T]> {
    let mut seen = vec![false; data.len()];
    indices.iter().map(|&i| i as usize).filter(|&i| !std::mem::replace(&mut seen[i], true)).map(|i| data[i]).collect()
}

fn compact(source: &MeshData, mut indices: Vec<u32>) -> MeshData {
    let mut vertices = Vec::new();
    let mut remap = BTreeMap::new();
    for index in &mut indices {
        *index = *remap.entry(*index).or_insert_with(|| {
            let id = vertices.len() as u32;
            vertices.push(source.vertices[*index as usize]);
            id
        });
    }
    MeshData::new(vertices, indices)
}

/// Tangents of the vertices that have none, along the texture that `uvs` lay on the mesh.
fn bake_tangents_along(mesh: &mut MeshData, uvs: &[Vec2]) {
    let mut sums = vec![(Vec3::ZERO, Vec3::ZERO); mesh.vertices.len()];
    for &[a, b, c] in mesh.indices.as_chunks::<3>().0 {
        let [v0, v1, v2] = [a, b, c].map(|i| mesh.vertices[i as usize]);
        let p = Vec3::from_array(v0.position);
        let (x, y) = (Vec3::from_array(v1.position) - p, Vec3::from_array(v2.position) - p);
        let uv = uvs[a as usize];
        let (u, v) = (uvs[b as usize] - uv, uvs[c as usize] - uv);
        let det = u.perp_dot(v);
        if det.abs() <= 1e-10 {
            continue;
        }
        let tangent = (x * v.y - y * u.y) / det;
        let bitangent = (y * u.x - x * v.x) / det;
        for i in [a, b, c] {
            sums[i as usize].0 += tangent;
            sums[i as usize].1 += bitangent;
        }
    }
    for (vertex, (tangent, bitangent)) in mesh.vertices.iter_mut().zip(sums) {
        if vertex.tangent[3] != 0.0 {
            continue;
        }
        let n = Vec3::from_array(vertex.normal).normalize_or_zero();
        let t = (tangent - n * tangent.dot(n)).normalize_or_zero();
        if t != Vec3::ZERO && n != Vec3::ZERO {
            let direction = if n.cross(t).dot(bitangent) < 0.0 { -1.0 } else { 1.0 };
            vertex.tangent = t.extend(direction).to_array();
        }
    }
}

//! Portable offline model artifacts. Untrusted artifacts are validated before publication.

#[cfg(test)]
mod alternate_sources;
mod dependencies;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use glam::{Vec2, Vec3};

use crate::model::{Interpolation, Primitive, UNREAD_DEPENDENCY, check_tree, external_model_path};
use crate::sink::{PreparedModel, PreparedModelWithStreams, SheenStreams};
use dependencies::Dependencies;
use spark_types::MeshId;
use spark_types::clock::SystemTime;
use spark_types::material::wire::SheenTable;
use spark_types::mesh::{Aabb, MeshData, ShapeHint, Vertex};

const SHEEN_MAGIC: &[u8; 8] = b"SPKMDL04";
const MAGIC: &[u8; 8] = b"SPKMDL03";
const LEGACY_MAGIC: &[u8; 8] = b"SPKMDL02";
const MAX_DECODED: usize = 512 * 1024 * 1024;
const HEADER: usize = 41;
pub type Simplifier = fn(&MeshData, usize, f32) -> Vec<u32>;

pub struct ModelImportInfo<'a> {
    pub nodes: usize,
    pub clips: usize,
    pub base_triangles: usize,
    pub lod_levels: usize,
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
pub const SOURCE_EXTENSIONS: &[&str] = &["glb", "gltf"];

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
    if let Some(cache) = runtime_cache_path(root, &path)
        && let Ok(encoded) = spark_types::vfs::read(&cache)
        && let Some(model) = decode_with(&path, stamp, bytes, &encoded, with_streams, |file| read_dependency(&path, file))
    {
        return Ok(model);
    }
    PreparedModelWithStreams::read(path, stamp, bytes, cancelled, with_streams)
}

pub fn is_current(path: &Path, source: &[u8], cache: &[u8], lod: bool) -> bool {
    is_current_with(path, source, cache, lod, |file| read_dependency(path, file))
}

/// Validate a prepared model against one dependency source, e.g. the staged player pack.
/// The callback receives the model's parent joined with a validated relative path.
/// A missing dependency invalidates this cache; no fallback to the authoring directory.
pub fn is_current_with(path: &Path, source: &[u8], cache: &[u8], lod: bool, read: impl FnMut(&Path) -> Option<Vec<u8>>) -> bool {
    cache.get(40) == Some(&u8::from(lod)) && decode_with(path, None, source, cache, true, read).is_some()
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
    Some((PreparedModel { path: PathBuf::new(), stamp: None, model, meshes, textures }, read))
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
    if !supported(path)
        || cache.len() < HEADER
        || (!legacy && !with_sheen && !cache.starts_with(MAGIC))
        || cache[8..40] != fingerprint(source)
        || cache[40] > 1
    {
        return None;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&cache[HEADER..], MAX_DECODED).ok()?;
    let config = bincode::config::standard().with_limit::<MAX_DECODED>();
    let (mut model, read) = if legacy {
        decode_v2(&raw)?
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
    // An older SPKMDL02 may have cached the runtime fallback, even with a matching image hash.
    let mut sheen_uvs = SheenStreams::new();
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
        #[serde(rename = "extensionsRequired")]
        required: Vec<String>,
    }

    let model = &mut prepared.model;
    let glb;
    let (bytes, bin) = if source.starts_with(b"glTF") {
        glb = gltf::Glb::from_slice(source).map_err(|_| "invalid GLB header")?;
        (glb.json.as_ref(), glb.bin.as_deref())
    } else {
        (source, None)
    };
    let refs: References = json::deserialize::from_slice(bytes).map_err(|_| "invalid glTF materials")?;
    let sheen_required = refs.required.iter().any(|e| e == SHEEN);
    let transform_required = refs.required.iter().any(|e| e == TEXTURE_TRANSFORM);
    if transform_required {
        crate::model::sheen::check_transform_scope(&refs.materials)?;
    }
    // Same required-extension allowlist as gltf::Document::from_json on a cold load.
    for name in &refs.required {
        if name != SHEEN && name != TEXTURE_TRANSFORM && !json::extensions::ENABLED_EXTENSIONS.contains(&name.as_str()) {
            return Err(format!("unsupported required extension {name}"));
        }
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
        if primitive.mode != Checked::Valid(json::mesh::Mode::Triangles) {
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
                    alternate_uv(&mut sheen_uvs, &generated.vertices, slot, set, p, &accessor, |b| buffers.buffer(b, bin))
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
    let (mut prepared, streams) = PreparedModelWithStreams::from_bytes(path.to_path_buf(), None, source)?.into_parts();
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
    for (mesh, _) in &mut prepared.meshes {
        bake_tangents(mesh);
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
                    generated.push((size * distance, compact(mesh, indices)));
                }
            }
            for (distance, mesh) in generated {
                let id = MeshId(prepared.meshes.len() as u32);
                let bounds = mesh.bounds();
                prepared.meshes.push((mesh, bounds));
                primitive.lod.push((distance, id));
            }
        }
    }
    encode(&prepared, source, simplify.is_some())
}

fn encode(prepared: &PreparedModel, source: &[u8], lod: bool) -> Result<Vec<u8>, String> {
    let sheen = SheenTable::capture(prepared.model.meshes.iter().flatten().map(|p| &p.material).enumerate());
    let config = bincode::config::standard();
    let (magic, data) = if sheen.is_empty() {
        (MAGIC, bincode::serde::encode_to_vec(prepared, config))
    } else {
        (SHEEN_MAGIC, bincode::serde::encode_to_vec((prepared, sheen), config))
    };
    let data = data.map_err(|error| error.to_string())?;
    if data.len() > MAX_DECODED {
        return Err(format!("prepared model is larger than {} MiB", MAX_DECODED >> 20));
    }
    let mut cache = magic.to_vec();
    cache.extend(fingerprint(source));
    cache.push(u8::from(lod));
    cache.extend(miniz_oxide::deflate::compress_to_vec_zlib(&data, 6));
    Ok(cache)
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

fn bake_tangents(mesh: &mut MeshData) {
    let mut sums = vec![(Vec3::ZERO, Vec3::ZERO); mesh.vertices.len()];
    for &[a, b, c] in mesh.indices.as_chunks::<3>().0 {
        let [v0, v1, v2] = [a, b, c].map(|i| mesh.vertices[i as usize]);
        let p = Vec3::from_array(v0.position);
        let (x, y) = (Vec3::from_array(v1.position) - p, Vec3::from_array(v2.position) - p);
        let uv = Vec2::from_array(v0.uv);
        let (u, v) = (Vec2::from_array(v1.uv) - uv, Vec2::from_array(v2.uv) - uv);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repaired_external_image_replaces_the_runtime_fallback_and_stale_cache() {
        const SOURCE: &[u8] = br#"{
          "asset":{"version":"2.0"},
          "buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA","byteLength":36}],
          "bufferViews":[{"buffer":0,"byteLength":36}],
          "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
          "images":[{"uri":"base%20color.png"},{"uri":"unused.png"}],"textures":[{"source":0}],
          "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
          "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
          "nodes":[{"mesh":0}],"scene":0,"scenes":[{"nodes":[0]}]
        }"#;
        let dir = std::env::temp_dir().join(format!("spark-import-repair-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("triangle.gltf");
        let mut fallback = PreparedModel::from_bytes(path.clone(), None, SOURCE).unwrap();
        assert!(fallback.model.meshes[0][0].material.texture.is_none());
        assert_eq!(fallback.model.dependencies.remove("base color.png"), Some(UNREAD_DEPENDENCY));
        assert!(compile(&path, SOURCE, None).unwrap_err().contains("base color.png"));

        // Recreate the old cache that described the untextured mesh with no external dependencies.
        let legacy = encode(&fallback, SOURCE, false).unwrap();
        let image = dir.join("base color.png");
        // Reading bytes succeeded, but decoding failed. Even a matching SHA must not
        // bless an old artifact which silently lost a required image.
        std::fs::write(&image, b"broken").unwrap();
        let fallback = PreparedModel::from_bytes(path.clone(), None, SOURCE).unwrap();
        assert_eq!(fallback.model.dependencies["base color.png"], fingerprint(b"broken"));
        assert!(!is_current(&path, SOURCE, &encode(&fallback, SOURCE, false).unwrap(), false));
        assert!(compile(&path, SOURCE, None).unwrap_err().contains("base color.png"));
        let inline = std::str::from_utf8(SOURCE).unwrap().replace("base%20color.png", "data:image/png;base64,YnJva2Vu");
        assert!(compile(&path, inline.as_bytes(), None).unwrap_err().contains("embedded material image 0"));

        image::RgbaImage::new(1, 1).save(&image).unwrap();
        assert!(!is_current(&path, SOURCE, &legacy, false));
        let repaired = compile(&path, SOURCE, None).unwrap();
        let model = decode(&path, None, SOURCE, &repaired).unwrap();
        assert!(model.model.meshes[0][0].material.texture.is_some());
        assert_eq!(model.model.dependencies.len(), 1);
        std::fs::remove_file(image).unwrap();
        assert!(!is_current(&path, SOURCE, &repaired, false));
        std::fs::remove_dir(dir).unwrap();
    }

    /// Re-encode the migrated model, not just the input bytes: all original fields
    /// must still reproduce the exact SPKMDL02 fixture.
    fn payload_v2(model: &PreparedModel) -> Vec<u8> {
        let meshes: Vec<_> = model
            .meshes
            .iter()
            .map(|(mesh, bounds)| {
                let vertices: Vec<VertexV2> = mesh.vertices.iter().map(|v| (v.position, v.normal, v.uv, v.tangent)).collect();
                ((vertices, &mesh.indices, mesh.shape), bounds)
            })
            .collect();
        bincode::serde::encode_to_vec((&model.model, meshes, &model.textures), bincode::config::standard()).unwrap()
    }

    // Three skinned vertices. Keep the colour plane separate to exercise replacement
    // of just its encoding (float RGB, normalised 8- and 16-bit RGBA) below.
    const PAINT: &[u8] = br#"{
            "asset":{"version":"2.0"},
            "buffers":[{"byteLength":60,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAPwAAgD8AAAAAAAAAAAAAAAAAAAAA/wAAAP8AAAD/AAAA"},{"byteLength":12,"uri":"data:application/octet-stream;base64,AID/AP+A//+AgP+A"}],
            "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":1,"byteLength":12},{"buffer":0,"byteOffset":36,"byteLength":12},{"buffer":0,"byteOffset":48,"byteLength":12}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5121,"normalized":true,"count":3,"type":"VEC4"},{"bufferView":2,"componentType":5121,"count":3,"type":"VEC4"},{"bufferView":3,"componentType":5121,"normalized":true,"count":3,"type":"VEC4"}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"COLOR_0":1,"JOINTS_0":2,"WEIGHTS_0":3}}]}],
            "skins":[{"joints":[1]}],
            "nodes":[{"mesh":0,"skin":0},{}],
            "scene":0,
            "scenes":[{"nodes":[0,1]}]
        }"#;

    #[test]
    fn vertex_colors_survive_cache_and_lod_remapping_but_not_a_stale_v2() {
        let path = Path::new("paint.gltf");
        let bytes = compile(path, PAINT, None).unwrap();
        assert_eq!(&bytes[..8], b"SPKMDL03");
        let mut prepared = decode(path, None, PAINT, &bytes).unwrap();
        let mesh = &prepared.meshes[0].0;
        assert!(prepared.model.meshes[0][0].skin.is_some());
        assert_eq!(mesh.vertices[0].color, [0.0, 128.0 / 255.0, 1.0, 0.0]);
        assert_eq!(mesh.vertices[1].color, [1.0, 128.0 / 255.0, 1.0, 1.0]);
        let lod = compact(mesh, vec![2, 0, 1]);
        assert_eq!(lod.vertices[0].color, [128.0 / 255.0, 128.0 / 255.0, 1.0, 128.0 / 255.0]);
        assert_eq!(lod.vertices[1].color, mesh.vertices[0].color);

        // A genuine old body and a matching source hash, not merely a header swap.
        let mut old = bytes[..HEADER].to_vec();
        old[..8].copy_from_slice(LEGACY_MAGIC);
        old.extend(miniz_oxide::deflate::compress_to_vec_zlib(&payload_v2(&prepared), 6));
        assert!(!is_current(path, PAINT, &old, false));
        for channel in [f32::NAN, 1.1, -0.01] {
            prepared.meshes[0].0.vertices[1].color[3] = channel;
            assert!(decode(path, None, PAINT, &encode(&prepared, PAINT, false).unwrap()).is_none());
        }
    }

    #[test]
    fn imported_finishes_preserve_base_roughness_and_reject_stale_bakes() {
        let path = Path::new("finishes.glb");
        let source = include_bytes!("../../../tests/fixtures/games/graphics/material-import/assets/finishes.glb");
        let cache = compile(path, source, None).unwrap();
        let mut prepared = decode(path, None, source, &cache).unwrap();
        let coat = &prepared.model.meshes[0][0].material;
        assert!(coat.pbr);
        assert_eq!((coat.clearcoat, coat.clearcoat_roughness, coat.roughness), (1.0, 0.1, 0.56));
        let glass = &prepared.model.meshes[1][0].material;
        assert!(glass.pbr);
        assert_eq!((glass.transmission, glass.roughness), (0.92, 0.6));

        // Recreate each previous importer defect independently with a correct source hash.
        prepared.model.meshes[0][0].material.pbr = false;
        assert!(!is_current(path, source, &encode(&prepared, source, false).unwrap(), false));
        prepared.model.meshes[0][0].material.pbr = true;
        prepared.model.meshes[1][0].material.roughness = 0.05;
        assert!(!is_current(path, source, &encode(&prepared, source, false).unwrap(), false));
    }

    #[test]
    fn sheen_import_keeps_separate_and_packed_channels_and_rejects_the_pre_sheen_cache() {
        use spark_types::TextureId;
        let path = Path::new("velvet.glb");
        let source = include_bytes!("../../../tests/fixtures/games/graphics/material-import/assets/velvet.glb");
        let cache = compile(path, source, None).unwrap();
        assert_eq!(&cache[..8], b"SPKMDL04");
        let mut prepared = decode(path, None, source, &cache).unwrap();
        let velvet = prepared.model.meshes[0][0].material;
        let satin = prepared.model.meshes[1][0].material;
        assert!(velvet.pbr && satin.pbr);
        assert_eq!((velvet.sheen, velvet.sheen_roughness, velvet.roughness), (1.0, 0.86, 0.68));
        assert_eq!(satin.sheen_roughness, 0.42);
        assert_eq!(velvet.color, satin.color);
        for (m, factor) in [(velvet, [0.85, 0.10, 0.28]), (satin, [0.125, 0.60, 1.0])] {
            let rgba = m.sheen_color.unwrap().to_linear();
            assert!(rgba.into_iter().zip(factor).all(|(a, b)| (a - b).abs() < 1e-5), "{rgba:?}");
        }
        let color = velvet.sheen_color_map.unwrap();
        let rough = velvet.sheen_roughness_map.unwrap();
        assert_ne!(color, rough);
        assert_eq!((satin.sheen_color_map, satin.sheen_roughness_map), (Some(rough), Some(rough)));
        assert_eq!(prepared.textures.len(), 2);
        assert_eq!(prepared.textures[color.0 as usize].pixel(0, 0), [240, 169, 223, 108]);
        assert_eq!(prepared.textures[rough.0 as usize].pixel(0, 0), [92, 203, 255, 225]);
        assert_eq!(encode(&prepared, source, false).unwrap(), cache);

        for missing in [None, Some(TextureId(u32::MAX))] {
            prepared.model.meshes[0][0].material.sheen_color_map = missing;
            assert!(!is_current(path, source, &encode(&prepared, source, false).unwrap(), false));
        }
        // Recreate what an older importer knew, with the exact same source fingerprint.
        for primitive in prepared.model.meshes.iter_mut().flatten() {
            let m = &mut primitive.material;
            m.sheen_color = None;
            m.sheen_color_map = None;
            m.sheen_roughness_map = None;
            m.sheen = 0.0;
            m.pbr = false;
        }
        prepared.textures.clear();
        let stale = encode(&prepared, source, false).unwrap();
        assert_eq!(&stale[..8], b"SPKMDL03");
        assert!(!is_current(path, source, &stale, false));
    }

    #[test]
    fn sheen_uv_fallback_is_reported_for_cached_maps_and_rejected_when_required() {
        use crate::model::sheen::{SHEEN, TEXTURE_TRANSFORM};
        use gltf::json::{
            Value,
            deserialize::{from_slice, from_str},
            serialize::to_vec,
        };

        let path = Path::new("velvet.glb");
        let mut glb =
            gltf::Glb::from_slice(include_bytes!("../../../tests/fixtures/games/graphics/material-import/assets/velvet.glb")).unwrap();
        let mut doc: Value = from_slice(&glb.json).unwrap();
        let mut source = |doc: &Value| {
            glb.json = to_vec(doc).unwrap().into();
            glb.to_vec().unwrap()
        };
        // A required sheen layer can have an *optional* transform: the ordinary
        // textureInfo still describes the author's fallback, here TEXCOORD_0.
        doc["extensionsUsed"] = vec![SHEEN, TEXTURE_TRANSFORM].into();
        doc["materials"][0]["extensions"][SHEEN]["sheenColorTexture"]["extensions"] =
            from_str(r#"{"KHR_texture_transform":{"offset":[0.25,0.5],"texCoord":1}}"#).unwrap();
        let optional = source(&doc);
        let mut cache = compile(path, &optional, None).unwrap();
        let mut cooked = decode(path, None, &optional, &cache).unwrap();
        let notices = check_source(&optional, &mut cooked, false, None, Some(Dependencies::new(path, &mut |_| None))).unwrap();
        assert!(notices.iter().any(|s| s.contains(TEXTURE_TRANSFORM) && s.contains("TEXCOORD_0")));

        // Matching source hashes must not allow the warm path to evade a required UV feature.
        let mut required = doc.clone();
        required["extensionsRequired"] = vec![SHEEN, TEXTURE_TRANSFORM].into();
        doc["materials"][0]["extensions"][SHEEN]["sheenRoughnessTexture"]["texCoord"] = 2.into();
        for bytes in [source(&required), source(&doc)] {
            cache[8..40].copy_from_slice(&fingerprint(&bytes));
            assert!(!is_current(path, &bytes, &cache, false));
            assert!(compile(path, &bytes, None).is_err());
        }
        doc["extensionsRequired"] = Value::Array(Vec::new());
        let optional = source(&doc);
        let cache = compile(path, &optional, None).unwrap();
        let mut cooked = decode(path, None, &optional, &cache).unwrap();
        let notices = check_source(&optional, &mut cooked, false, None, Some(Dependencies::new(path, &mut |_| None))).unwrap();
        assert!(notices.iter().any(|s| s.contains("TEXCOORD_2")));
    }

    #[test]
    fn sheen_transform_overrides_the_uv_set_and_round_trips_even_with_a_packed_v4_cache() {
        use crate::model::sheen::{SHEEN, TEXTURE_TRANSFORM};
        use gltf::json::{
            Value,
            deserialize::{from_slice, from_str},
            serialize::to_vec,
        };

        let path = Path::new("mapped.glb");
        let mut glb =
            gltf::Glb::from_slice(include_bytes!("../../../tests/fixtures/games/graphics/material-import/assets/velvet.glb")).unwrap();
        let mut doc: Value = from_slice(&glb.json).unwrap();
        let mut source = |doc: &Value| {
            glb.json = to_vec(doc).unwrap().into();
            glb.to_vec().unwrap()
        };
        doc["extensionsUsed"] = vec![SHEEN, TEXTURE_TRANSFORM].into();
        doc["extensionsRequired"] = vec![SHEEN, TEXTURE_TRANSFORM].into();
        doc["meshes"][1]["primitives"][0]["attributes"]["TEXCOORD_1"] = 3.into();
        let packed = &mut doc["materials"][1]["extensions"][SHEEN];
        packed["sheenColorTexture"]["texCoord"] = 1.into();
        packed["sheenColorTexture"]["extensions"][TEXTURE_TRANSFORM] =
            from_str(r#"{"offset":[0.125,-0.5],"rotation":1.25,"scale":[0.75,-1],"texCoord":0}"#).unwrap();
        packed["sheenRoughnessTexture"]["extensions"][TEXTURE_TRANSFORM] = from_str(r#"{"offset":[0.25,0]}"#).unwrap();
        let bytes = source(&doc);
        let direct = PreparedModel::from_bytes(path.to_owned(), None, &bytes).unwrap();
        let m = direct.model.meshes[1][0].material;
        assert_eq!(m.sheen_color_map, m.sheen_roughness_map);
        assert_eq!(m.sheen_color_uv.offset, Vec2::new(0.125, -0.5));
        assert_eq!(m.sheen_color_uv.rotation, 1.25);
        assert_eq!(m.sheen_color_uv.scale, Vec2::new(0.75, -1.0));
        assert_eq!(m.sheen_roughness_uv.offset, Vec2::new(0.25, 0.0));
        assert_eq!(m.sheen_roughness_uv.scale, Vec2::ONE);
        let mut cache = compile(path, &bytes, None).unwrap();
        assert_eq!(&cache[..8], b"SPKMDL04");
        let cooked = decode(path, None, &bytes, &cache).unwrap();
        assert_eq!(cooked.model.meshes[1][0].material, m);
        assert_eq!(encode(&cooked, &bytes, false).unwrap(), cache);

        // A transform elsewhere in this very file must not slip through as supported.
        let mut mixed = doc.clone();
        mixed["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] =
            from_str(r#"{"index":0,"extensions":{"KHR_texture_transform":{"offset":[0.5,0]}}}"#).unwrap();
        let mut invalid = doc.clone();
        invalid["materials"][1]["extensions"][SHEEN]["sheenColorTexture"]["extensions"][TEXTURE_TRANSFORM]["offset"] =
            from_str("[0.25,0,1]").unwrap();
        let mut overflow = doc.clone();
        overflow["materials"][1]["extensions"][SHEEN]["sheenRoughnessTexture"]["extensions"][TEXTURE_TRANSFORM]["rotation"] =
            from_str("1e40").unwrap();
        let mut unknown = doc;
        unknown["extensionsRequired"] = vec![SHEEN, TEXTURE_TRANSFORM, "EXAMPLE_unknown"].into();
        for bad in [mixed, invalid, overflow, unknown] {
            let bytes = source(&bad);
            assert!(compile(path, &bytes, None).is_err());
            cache[8..40].copy_from_slice(&fingerprint(&bytes));
            assert!(!is_current(path, &bytes, &cache, false));
        }
    }

    #[test]
    fn sheen_embedded_alternate_channels_are_independent_and_survive_a_v4_cache() {
        use crate::model::sheen::{SHEEN, TEXTURE_TRANSFORM};
        use gltf::json::{
            Value,
            deserialize::{from_slice, from_str},
            serialize::to_vec,
        };

        let path = Path::new("secondary.glb");
        let mut glb =
            gltf::Glb::from_slice(include_bytes!("../../../tests/fixtures/games/graphics/material-import/assets/velvet.glb")).unwrap();
        let mut doc: Value = from_slice(&glb.json).unwrap();
        let count = doc["accessors"][3]["count"].as_u64().unwrap() as usize;
        let bin = glb.bin.as_mut().unwrap().to_mut();
        let off = bin.len();
        for i in 0..count {
            bin.extend((i as f32 * 0.125).to_le_bytes());
            bin.extend((-0.25f32).to_le_bytes());
        }
        let alpha = bin.len();
        for i in 0..count {
            bin.extend([i as u8, 201, 0, 0]);
        }
        doc["buffers"][0]["byteLength"] = bin.len().into();
        doc["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(from_str(&format!(r#"{{"buffer":0,"byteOffset":{off},"byteLength":{}}}"#, count * 8)).unwrap());
        doc["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(from_str(&format!(r#"{{"buffer":0,"byteStride":4,"byteOffset":{alpha},"byteLength":{}}}"#, count * 4)).unwrap());
        doc["accessors"]
            .as_array_mut()
            .unwrap()
            .push(from_str(&format!(r#"{{"bufferView":4,"type":"VEC2","componentType":5126,"count":{count}}}"#)).unwrap());
        doc["accessors"].as_array_mut().unwrap().push(
            from_str(&format!(r#"{{"bufferView":5,"type":"VEC2","componentType":5121,"normalized":true,"count":{count}}}"#)).unwrap(),
        );
        let attributes = &mut doc["meshes"][1]["primitives"][0]["attributes"];
        attributes["TEXCOORD_1"] = 4.into();
        attributes["TEXCOORD_2"] = 5.into();
        doc["extensionsUsed"] = vec![SHEEN, TEXTURE_TRANSFORM].into();
        doc["extensionsRequired"] = vec![SHEEN, TEXTURE_TRANSFORM].into();
        let maps = &mut doc["materials"][1]["extensions"][SHEEN];
        maps["sheenColorTexture"]["extensions"][TEXTURE_TRANSFORM] = from_str(r#"{"offset":[0.125,0.5],"texCoord":1}"#).unwrap();
        maps["sheenRoughnessTexture"]["texCoord"] = 2.into();
        let mut source = |d: &Value| {
            glb.json = to_vec(d).unwrap().into();
            glb.to_vec().unwrap()
        };
        let bytes = source(&doc);
        let direct = PreparedModelWithStreams::from_bytes(path.to_owned(), None, &bytes).unwrap();
        let stream = direct.mesh_sheen_uvs(MeshId(1)).unwrap();
        assert_eq!(stream.len(), count);
        assert!(direct.mesh_sheen_uvs(MeshId(0)).is_none());
        assert_eq!(&stream[7][..2], &[0.875, -0.25]);
        // Normalized glTF integers may multiply by the rounded reciprocal.
        assert!((stream[7][2] - 7.0 / 255.0).abs() <= f32::EPSILON);
        assert!((stream[7][3] - 201.0 / 255.0).abs() <= f32::EPSILON);
        let cache = compile(path, &bytes, None).unwrap();
        assert_eq!(&cache[..8], b"SPKMDL04");
        let warm = decode_with_streams(path, None, &bytes, &cache).unwrap();
        assert_eq!(warm.mesh_sheen_uvs(MeshId(1)), Some(stream));
        assert_eq!(warm.prepared().model.meshes[1][0].material.sheen_color_uv.offset, Vec2::new(0.125, 0.5));
        assert_eq!(encode(warm.prepared(), &bytes, false).unwrap(), cache, "alternate stream must not affect old wire data");
        // Legacy APIs cannot carry these required channels: decline both source and cache.
        assert!(PreparedModel::from_bytes(path.to_owned(), None, &bytes).is_err());
        assert!(decode(path, None, &bytes, &cache).is_none());
        let (mut swapped, _) = warm.into_parts();
        swapped.model.meshes[1][0].mesh = MeshId(0);
        let invalid = encode(&swapped, &bytes, false).unwrap();
        assert!(decode_with_streams(path, None, &bytes, &invalid).is_none());

        // A morphing primitive is not eligible. Required maps cannot silently use UV0.
        doc["meshes"][1]["primitives"][0]["targets"] = from_str(r#"[{"POSITION":0}]"#).unwrap();
        assert!(compile(path, &source(&doc), None).unwrap_err().contains("TEXCOORD_1"));
        doc["extensionsRequired"] = Value::Array(Vec::new());
        let optional = source(&doc);
        let prepared = PreparedModelWithStreams::from_bytes(path.to_owned(), None, &optional).unwrap();
        assert!(prepared.mesh_sheen_uvs(MeshId(1)).is_none());
    }

    #[test]
    fn sheen_defaults_are_black_and_smooth_and_validation_stays_enabled() {
        use gltf::json::{
            Value,
            deserialize::{from_slice, from_str},
            serialize::to_vec,
        };
        let mut doc: Value = from_slice(PAINT).unwrap();
        doc["meshes"][0]["primitives"][0]["material"] = 0.into();
        doc["materials"] = from_str(r#"[{"extensions":{"KHR_materials_sheen":{}}}]"#).unwrap();
        let load = |doc: &Value| PreparedModel::from_bytes("cloth.gltf".into(), None, &to_vec(doc).unwrap());
        let ordinary = load(&doc).unwrap().model.meshes[0][0].material;
        assert!(!ordinary.pbr && ordinary.sheen_color.is_none());
        let extension = &mut doc["materials"][0]["extensions"]["KHR_materials_sheen"];
        extension["sheenColorFactor"] = from_str("[1,0,0]").unwrap();
        let plain = load(&doc).unwrap().model.meshes[0][0].material;
        assert!(plain.pbr && plain.sheen_color.is_some());
        assert_eq!(plain.sheen_roughness, 0.0);
        for bad in [
            r#"{"sheenColorFactor":[1,2,0]}"#,
            r#"{"sheenColorFactor":[1,0]}"#,
            r#"{"sheenColorFactor":[1,0,0],"sheenColorTexture":{"index":4294967296}}"#,
        ] {
            let mut invalid = doc.clone();
            invalid["materials"][0]["extensions"]["KHR_materials_sheen"] = from_str(bad).unwrap();
            assert!(load(&invalid).is_err());
        }
        doc["extensionsRequired"] = from_str(r#"["KHR_materials_sheen","EXAMPLE_unknown"]"#).unwrap();
        assert!(load(&doc).is_err());
    }

    #[test]
    fn vertex_color_formats_and_missing_or_invalid_channels() {
        use gltf::json::{Value, deserialize::from_slice, serialize::to_vec};

        let original: Value = from_slice(PAINT).unwrap();
        let load = |doc: &Value| PreparedModel::from_bytes("paint.gltf".into(), None, &to_vec(doc).unwrap());
        let mut doc = original.clone();
        let attrs = &mut doc["meshes"][0]["primitives"][0]["attributes"];
        attrs.as_object_mut().unwrap().remove("COLOR_0");
        assert!(load(&doc).unwrap().meshes[0].0.vertices.iter().all(|v| v.color == [1.0; 4]));
        assert!(MeshData::cube(1.0).vertices.iter().all(|v| v.color == [1.0; 4]));

        // The triangle's positions are also legal linear float RGB values.
        doc["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = 0.into();
        assert_eq!(load(&doc).unwrap().meshes[0].0.vertices[2].color, [0.5, 1.0, 0.0, 1.0]);

        let mut doc = original.clone();
        doc["accessors"][1]["componentType"] = 5123.into();
        doc["buffers"][1]["byteLength"] = 24.into();
        doc["bufferViews"][1]["byteLength"] = 24.into();
        doc["buffers"][1]["uri"] = "data:application/octet-stream;base64,NBIAgP//AQA0EgCA//8BADQSAID//wEA".into();
        let rgba = load(&doc).unwrap().meshes[0].0.vertices[0].color;
        assert_eq!(rgba, [4660.0, 32768.0, 65535.0, 1.0].map(|c| c / 65535.0));

        for (key, value) in [("count", Value::from(2)), ("normalized", Value::from(false))] {
            let mut bad = original.clone();
            bad["accessors"][1][key] = value;
            assert!(matches!(load(&bad), Err(error) if error.contains("COLOR_0")));
        }
    }

    #[test]
    fn reads_skinned_model_cache_from_bincode_2_0_1() {
        // SPKMDL02 emitted by the original importer from the checked-in rig, without LOD.
        let source = include_bytes!("../../../tests/fixtures/games/3d/ragdoll-demo/assets/rig.glb");
        let cache = include_bytes!("../../../tests/fixtures/rig-v2.spmdl");
        let path = Path::new("relocated/rig.glb");
        assert!(is_current(path, source, cache, false));
        assert!(!is_current(path, source, cache, true));
        let model = decode(path, None, source, cache).expect("old prepared model must still decode");
        let info = model.import_info();
        assert_eq!(model.path, path);
        assert_eq!((info.nodes, info.clips, info.base_triangles, model.model.skins.len()), (6, 3, 48, 1));
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&cache[HEADER..], MAX_DECODED).unwrap();
        assert_eq!(payload_v2(&model), raw);
        let (upgraded, read) = decode_v2(&raw).expect("old payload needs no source for white defaults");
        assert_eq!(read, raw.len());
        assert_eq!(model.meshes, upgraded.meshes);
        assert!(model.meshes.iter().flat_map(|(mesh, _)| &mesh.vertices).all(|v| v.color == [1.0; 4]));
        let fresh = compile(path, source, None).unwrap();
        assert!(is_current(path, source, &fresh, false));
    }
}

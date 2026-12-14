use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::clock::SystemTime;
use crate::color::Color;
use crate::mesh::{Aabb, MeshData, Vertex};
use crate::mesh_source::MeshSource;
use crate::model::{ModelData, ModelId};
use crate::shader::{ShaderData, ShaderId};
use crate::texture_import::{self, TextureMips};
use spark_import::sink::SheenStreams;

mod cloth;
pub mod guid;
mod hot_reload;

pub(crate) use cloth::ClothCheckpoint;
pub use cloth::ClothMeshLease;
pub use guid::*;

pub use spark_types::{CUBE_FACES, CubemapId, ImageData, MAX_IMAGE_SIDE, MeshId, TextureId};

/// A set of textures, models and cubemaps (who holds them: game code, or the current level).
#[derive(Clone, Debug, Default)]
struct Pinned {
    textures: std::collections::HashSet<TextureId>,
    models: std::collections::HashSet<ModelId>,
    cubemaps: std::collections::HashSet<CubemapId>,
}

/// What [`Assets::level_assets`] returns: the level's assets nobody pinned.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LevelAssets {
    pub textures: Vec<TextureId>,
    pub models: Vec<ModelId>,
    pub cubemaps: Vec<CubemapId>,
}

/// See [`Assets::mark`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetMark {
    meshes: usize,
    textures: usize,
    models: usize,
    cubemaps: usize,
    shaders: usize,
    free_meshes: usize,
    free_textures: usize,
}

/// A LIFO free list. Keep the popped tail as a bounded allocation log: a load can
/// reuse slots as well as append, and nested rollback must restore the same order.
/// The tail never exceeds the peak number of free slots.
#[derive(Debug, Default)]
struct FreeSlots {
    slots: Vec<u32>,
    available: usize,
}

impl FreeSlots {
    fn contains(&self, id: &u32) -> bool {
        self.slots[..self.available].contains(id)
    }

    fn push(&mut self, id: u32) {
        if let Some(slot) = self.slots.get_mut(self.available) {
            *slot = id;
        } else {
            self.slots.push(id);
        }
        self.available += 1;
    }

    fn pop(&mut self) -> Option<u32> {
        self.available = self.available.checked_sub(1)?;
        Some(self.slots[self.available])
    }

    fn reused_since(&self, available: usize) -> &[u32] {
        self.slots.get(self.available..available).unwrap_or_default()
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.available = 0;
    }
}

/// What [`Assets::import_stats`] reports: what the reference -> handle cache did for this session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportStats {
    /// References that really decoded their file.
    pub decoded: u64,
    /// References answered from the cache (the asset was already loaded through another reference).
    pub shared: u64,
    /// Entries in the reference -> handle cache right now.
    pub live: usize,
}

/// What a reference loaded: one handle per asset, however many references name it.
#[derive(Clone, Copy, Debug)]
enum Imported {
    Texture(TextureId),
    Model(ModelId),
    Cubemap(CubemapId),
    Shader(ShaderId),
}

/// Keep origin with the chain across reload, rollback and slot reuse. An uncompressed import
/// contains sRGB colour mips, unlike a runtime atlas that provides its own per-tile levels.
#[derive(Debug)]
struct StoredMips {
    chain: TextureMips,
    runtime: bool,
}

/// Geometry and its optional source-derived coordinates share one slot. Every move,
/// clone, rollback, retirement and UID change therefore acts on both at once.
#[derive(Clone, Debug, Default)]
struct MeshSlot {
    mesh: MeshData,
    bounds: Aabb,
    sheen_uvs: Option<Box<[[f32; 4]]>>,
}

impl MeshSlot {
    fn bytes(&self) -> u64 {
        mesh_bytes(&self.mesh) + self.sheen_uvs.as_deref().map_or(0, std::mem::size_of_val) as u64
    }
}

fn validate_sheen_uvs(mesh: &MeshData, uvs: &[[f32; 4]]) -> Result<(), String> {
    if uvs.is_empty() || uvs.len() != mesh.vertices.len() || !uvs.iter().flatten().all(|v| v.is_finite()) {
        return Err("fabric coordinates must contain one finite RGB/roughness UV pair per vertex".into());
    }
    Ok(())
}

/// All meshes and textures of a game. Pure data: the renderer uploads new entries automatically.
#[derive(Debug, Default)]
pub struct Assets {
    meshes: Vec<MeshSlot>,
    /// Only meshes created by cloth simulation. Custom meshes are always managed by their caller.
    cloth_meshes: std::collections::BTreeMap<MeshId, std::sync::Arc<ClothMeshLease>>,
    /// Freed mesh slot indices available for reuse by [`Assets::add_mesh`].
    free_meshes: FreeSlots,
    /// Bumped when a mesh is edited in place (renderer re-uploads it).
    mesh_versions: Vec<u64>,
    mesh_edits: u64,
    texture_edits: u64,
    /// One recipe per mesh (see [`MeshSource`]).
    mesh_sources: Vec<MeshSource>,
    /// First mesh per recipe (by its `Debug` text), built on demand: a scene with many meshes loads in linear time.
    /// `None` after a change other than an added mesh.
    by_source: std::sync::Mutex<Option<HashMap<String, MeshId>>>,
    /// `None`: freed.
    models: Vec<Option<ModelData>>,
    model_paths: HashMap<PathBuf, ModelId>,
    textures: Vec<ImageData>,
    /// Freed texture slot indices available for reuse by [`Assets::add_texture`].
    free_textures: FreeSlots,
    texture_paths: HashMap<PathBuf, TextureId>,
    texture_mips: HashMap<TextureId, StoredMips>,
    cache_stamps: HashMap<TextureId, Option<SystemTime>>,
    cubemaps: Vec<[ImageData; 6]>,
    cubemap_paths: HashMap<PathBuf, CubemapId>,
    /// Textures that came inside a model file, as `model.glb#index`.
    embedded: HashMap<String, TextureId>,
    /// Modification time of the files assets were loaded from (see [`Assets::reload`]).
    stamps: HashMap<PathBuf, Option<SystemTime>>,
    /// An identity per entry that survives [`Assets::reload`] (ids do not): the renderer keeps its GPU copy by it.
    mesh_uids: Vec<u64>,
    texture_uids: Vec<u64>,
    cubemap_uids: Vec<u64>,
    next_uid: u64,
    shaders: Vec<ShaderData>,
    shader_paths: HashMap<PathBuf, ShaderId>,
    /// What game code holds (`Texture.load`, `Model.load`): never unloaded on its own.
    pinned: Pinned,
    /// What the files of the current level loaded: unloaded with the level when nothing else uses it.
    level: Pinned,
    /// The assets of a level being replaced, between the new level's objects and the removal of the old ones.
    pub(crate) retiring: Option<LevelAssets>,
    generation: u64,
    binding_rollbacks: u64,
    /// Base folder for relative asset paths.
    pub root: PathBuf,
    /// Only paths inside [Assets::root] may be loaded (set for game scripts; see [crate::vfs::game_relative]).
    pub confine: bool,
    /// Maximum CPU payload bytes for a single file-based asset.
    pub asset_memory_limit: Option<u64>,
    /// What a reference loaded, by stable id: two references to one asset share one handle.
    imported: HashMap<AssetGuid, Imported>,
    /// What the reference cache did for the session (see [`Assets::import_stats`]).
    stats: ImportStats,
    /// Stable asset ids of the files these assets came from, read from `<root>/spark.import_cache` on first use.
    guid_store: std::sync::OnceLock<GuidStore>,
    /// The store handed out when the lock above is somehow empty (unreachable; it keeps that path panic free).
    guid_store_spare: GuidStore,
}

pub use spark_import::{PreparedModel, PreparedModelWithStreams};

impl spark_import::AssetSink for Assets {
    fn add_mesh(&mut self, mesh: MeshData) -> MeshId {
        Assets::add_mesh(self, mesh)
    }

    fn mesh_bounds(&self, id: MeshId) -> Aabb {
        Assets::mesh_bounds(self, id)
    }

    fn add_texture(&mut self, image: ImageData) -> TextureId {
        Assets::add_texture(self, image)
    }

    fn texture(&self, id: TextureId) -> Option<&ImageData> {
        Assets::texture(self, id)
    }
}

impl Assets {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn check_budget(&self, path: &Path, bytes: u64) -> Result<(), String> {
        if let Some(limit) = self.asset_memory_limit
            && bytes > limit
        {
            return Err(format!("asset '{}' needs {bytes} decoded bytes; the project's per-asset limit is {limit}", self.relative(path)));
        }
        Ok(())
    }

    /// Adds a mesh with no recipe ([`MeshSource::RuntimeOnly`]); use [`Assets::add_mesh_with_source`] when it has one.
    pub fn add_mesh(&mut self, mesh: MeshData) -> MeshId {
        self.add_mesh_with_source(mesh, MeshSource::RuntimeOnly)
    }

    /// Adds a mesh and remembers how it was made (the caller guarantees the recipe rebuilds the same vertices).
    pub fn add_mesh_with_source(&mut self, mesh: MeshData, source: MeshSource) -> MeshId {
        let bounds = mesh.bounds();
        self.add_prepared_mesh(MeshSlot { mesh, bounds, sheen_uvs: None }, source)
    }

    /// Private animation copies keep the original mesh recipe and alternate
    /// texture coordinates. A recycled part belongs to this exact primitive;
    /// reset its bind pose before it can draw, even when there is no first clip.
    pub(crate) fn deformation_mesh(&mut self, base: MeshId, spare: Option<MeshId>) -> MeshId {
        let Some(slot) = self.meshes.get(base.0 as usize) else {
            return spare.unwrap_or_else(|| self.add_mesh(MeshData::default()));
        };
        if let Some(id) = spare
            && self.mesh(id).is_some()
        {
            // Changing the vertex count invalidates the corresponding sidecar.
            // If that happened, restore it from the source along with the pose.
            let uvs = if self.mesh_sheen_uvs(id).is_none() { slot.sheen_uvs.clone() } else { None };
            self.update_mesh_vertices(id, slot.mesh.vertices.clone());
            if let Some(uvs) = uvs {
                self.meshes[id.0 as usize].sheen_uvs = Some(uvs);
            }
            return id;
        }
        self.add_prepared_mesh(slot.clone(), self.mesh_source(base).clone())
    }

    /// Register a runtime mesh with independent RGB.xy and roughness.zw channels
    /// for the built-in sheen maps. Indices and all other textures keep their original UVs.
    pub fn add_mesh_with_sheen_uvs(&mut self, mesh: MeshData, uvs: Vec<[f32; 4]>) -> Result<MeshId, String> {
        validate_sheen_uvs(&mesh, &uvs)?;
        let slot = MeshSlot { bounds: mesh.bounds(), mesh, sheen_uvs: Some(uvs.into_boxed_slice()) };
        Ok(self.add_prepared_mesh(slot, MeshSource::RuntimeOnly))
    }

    fn add_prepared_mesh(&mut self, mesh: MeshSlot, source: MeshSource) -> MeshId {
        let uid = self.uid();
        let id = if let Some(slot) = self.free_meshes.pop() {
            let i = slot as usize;
            self.meshes[i] = mesh;
            self.mesh_versions[i] += 1;
            self.mesh_edits += 1;
            self.mesh_uids[i] = uid;
            self.mesh_sources[i] = source.clone();
            MeshId(slot)
        } else {
            self.meshes.push(mesh);
            self.mesh_versions.push(0);
            self.mesh_uids.push(uid);
            self.mesh_sources.push(source.clone());
            MeshId(self.meshes.len() as u32 - 1)
        };
        if source != MeshSource::RuntimeOnly
            && let Some(index) = self.by_source.get_mut().unwrap_or_else(|e| e.into_inner()).as_mut()
        {
            index.entry(format!("{source:?}")).or_insert(id);
        }
        id
    }

    /// The first mesh made from `source` (not for [`MeshSource::RuntimeOnly`]).
    pub fn mesh_with_source(&self, source: &MeshSource) -> Option<MeshId> {
        if *source == MeshSource::RuntimeOnly {
            return None;
        }
        let mut index = self.by_source.lock().unwrap_or_else(|e| e.into_inner());
        let index = index.get_or_insert_with(|| {
            let mut m = HashMap::new();
            for (i, s) in self.mesh_sources.iter().enumerate() {
                if *s != MeshSource::RuntimeOnly {
                    m.entry(format!("{s:?}")).or_insert(MeshId(i as u32));
                }
            }
            m
        });
        index.get(&format!("{source:?}")).copied()
    }

    fn sources_changed(&mut self) {
        *self.by_source.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }

    /// Identity of a mesh / texture / cubemap across [`Assets::reload`] (0 for unknown ids).
    pub fn mesh_uid(&self, id: MeshId) -> u64 {
        self.mesh_uids.get(id.0 as usize).copied().unwrap_or(0)
    }

    pub fn texture_uid(&self, id: TextureId) -> u64 {
        self.texture_uids.get(id.0 as usize).copied().unwrap_or(0)
    }

    pub fn cubemap_uid(&self, id: CubemapId) -> u64 {
        self.cubemap_uids.get(id.0 as usize).copied().unwrap_or(0)
    }

    fn stamp(&mut self, path: &Path) {
        self.stamps.insert(path.to_path_buf(), crate::vfs::modified(path));
    }

    /// The file an asset came from is the same as when it was loaded.
    fn unchanged(&self, path: &Path) -> bool {
        self.stamps.get(path).is_some_and(|s| *s == crate::vfs::modified(path))
    }

    /// How a mesh was made. Unknown ids read as [`MeshSource::RuntimeOnly`].
    pub fn mesh_source(&self, id: MeshId) -> &MeshSource {
        self.mesh_sources.get(id.0 as usize).unwrap_or(&MeshSource::RuntimeOnly)
    }

    /// Replaces the recipe of a mesh (ignored for unknown ids).
    pub fn set_mesh_source(&mut self, id: MeshId, source: MeshSource) {
        if let Some(s) = self.mesh_sources.get_mut(id.0 as usize) {
            *s = source;
            self.sources_changed();
        }
    }

    pub fn mesh(&self, id: MeshId) -> Option<&MeshData> {
        self.meshes.get(id.0 as usize).map(|slot| &slot.mesh)
    }

    /// Alternate fabric UVs, if supplied. A missing stream means ordinary UV0.
    pub fn mesh_sheen_uvs(&self, id: MeshId) -> Option<&[[f32; 4]]> {
        self.meshes.get(id.0 as usize)?.sheen_uvs.as_deref()
    }

    pub fn mesh_bounds(&self, id: MeshId) -> Aabb {
        self.meshes.get(id.0 as usize).map_or(Aabb::EMPTY, |slot| slot.bounds)
    }

    /// Replaces vertices in the same order (e.g. skinning). Changing the count
    /// discards any alternate UVs. The renderer re-uploads the slot.
    pub fn update_mesh_vertices(&mut self, id: MeshId, vertices: Vec<Vertex>) {
        let i = id.0 as usize;
        if let Some(slot) = self.meshes.get_mut(i) {
            if slot.mesh.vertices.len() != vertices.len() {
                slot.sheen_uvs = None;
            }
            slot.mesh.vertices = vertices;
            slot.bounds = slot.mesh.bounds();
            self.mesh_versions[i] += 1;
            self.mesh_edits += 1;
        }
    }

    /// Replaces the pixels of a loaded texture in place (a re-baked terrain chunk). Same id, new content; a
    /// precomputed mip chain is dropped so the renderer rebuilds it.
    pub fn update_texture(&mut self, id: TextureId, image: ImageData) {
        let i = id.0 as usize;
        if i >= self.textures.len() {
            return;
        }
        self.textures[i] = image;
        self.texture_mips.remove(&id);
        self.texture_uids[i] = self.uid();
        self.texture_edits += 1;
    }

    /// Drops the data of a mesh made by code and returns its slot for reuse. False for meshes
    /// that others may share (from files, primitives, cloth).
    pub fn free_mesh(&mut self, id: MeshId) -> bool {
        self.mesh_source(id) == &MeshSource::RuntimeOnly && self.drop_mesh(id)
    }

    fn drop_mesh(&mut self, id: MeshId) -> bool {
        // A live simulation, another model or a retained script handle can still own this slot.
        // Only the cloth collector removes its registration before dropping the mesh.
        if self.mesh(id).is_none() || self.cloth_meshes.contains_key(&id) || self.free_meshes.contains(&id.0) {
            return false;
        }
        self.recycle_live_mesh(id);
        true
    }

    /// The caller has established the slot is live. A whole retiring set need not scan
    /// the growing free list again for each member.
    fn recycle_live_mesh(&mut self, id: MeshId) {
        let i = id.0 as usize;
        self.meshes[i] = MeshSlot::default();
        // Nobody finds the empty mesh by its recipe.
        self.mesh_sources[i] = MeshSource::RuntimeOnly;
        self.sources_changed();
        self.mesh_versions[i] += 1;
        self.mesh_uids[i] = self.uid();
        self.mesh_edits += 1;
        self.free_meshes.push(id.0);
    }

    /// Drops the pixels of a texture and returns its slot to the free-list for reuse.
    /// False for textures inside a model (free the model), already-freed ids, and unknown ids.
    pub fn free_texture(&mut self, id: TextureId) -> bool {
        if self.texture(id).is_none() || self.embedded.values().any(|t| *t == id) || self.free_textures.contains(&id.0) {
            return false;
        }
        self.drop_texture(id);
        true
    }

    fn drop_texture(&mut self, id: TextureId) {
        let i = id.0 as usize;
        self.pinned.textures.remove(&id);
        self.level.textures.remove(&id);
        // An on_destroy callback can free and refill this slot before the old level is swept.
        if let Some(old) = &mut self.retiring {
            old.textures.retain(|&t| t != id);
        }
        self.imported.retain(|_, entry| !matches!(entry, Imported::Texture(t) if *t == id));
        self.textures[i] = ImageData::solid(Color::WHITE);
        self.texture_mips.remove(&id);
        self.cache_stamps.remove(&id);
        self.texture_uids[i] = self.uid();
        self.texture_edits += 1;
        let stamps = &mut self.stamps;
        self.texture_paths.retain(|p, t| {
            if *t == id {
                stamps.remove(p);
            }
            *t != id
        });
        if !self.free_textures.contains(&id.0) {
            self.free_textures.push(id.0);
        }
    }

    /// Number of textures freed so far (the renderer looks for changed [`Assets::texture_uid`]s).
    pub fn texture_edits(&self) -> u64 {
        self.texture_edits
    }

    // Hot reload can merge primitives. Each old recipe still owns a live slot, even when only
    // the first of several aliases occurs in the freshly decoded model's mesh list.
    pub(crate) fn model_recipes<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (MeshId, &'a MeshSource)> + 'a {
        self.mesh_sources.iter().enumerate().filter_map(move |(i, source)| match source {
            MeshSource::Asset { asset, .. } | MeshSource::AssetLod { asset, .. } if asset == path => Some((MeshId(i as u32), source)),
            _ => None,
        })
    }

    pub(crate) fn model_images<'a>(&'a self, path: &'a str) -> impl Iterator<Item = TextureId> + 'a {
        self.embedded.iter().filter_map(move |(key, &image)| embedded_in(key, path).then_some(image))
    }

    /// Drops a model with its meshes and the textures inside it (see [`crate::animation::free_model`], which looks for users).
    pub(crate) fn free_model(&mut self, id: ModelId) {
        let Some(model) = self.models.get_mut(id.0 as usize).and_then(Option::take) else { return };
        self.pinned.models.remove(&id);
        self.level.models.remove(&id);
        if let Some(old) = &mut self.retiring {
            old.models.retain(|&m| m != id);
        }
        self.imported.retain(|_, entry| !matches!(entry, Imported::Model(m) if *m == id));
        for mesh in model.mesh_ids() {
            self.drop_mesh(mesh);
        }
        let paths: Vec<PathBuf> = self.model_paths.iter().filter(|(_, m)| **m == id).map(|(p, _)| p.clone()).collect();
        for path in paths {
            let source = self.relative(&path);
            let aliases: Vec<_> = self.model_recipes(&source).map(|(mesh, _)| mesh).collect();
            self.free_copies(aliases);
            let inside: Vec<(String, TextureId)> =
                self.embedded.iter().filter(|(k, _)| embedded_in(k, &source)).map(|(k, t)| (k.clone(), *t)).collect();
            for (key, t) in inside {
                self.embedded.remove(&key);
                // A file the game may have loaded on its own stays.
                if !self.texture_paths.values().any(|x| *x == t) {
                    self.drop_texture(t);
                }
            }
            self.model_paths.remove(&path);
            self.stamps.remove(&path);
        }
    }

    /// Drops meshes made for a freed model.
    pub(crate) fn free_copies(&mut self, meshes: impl IntoIterator<Item = MeshId>) {
        for m in meshes {
            self.drop_mesh(m);
        }
    }

    /// Edit counter of one mesh (see [`Assets::update_mesh_vertices`]).
    pub fn mesh_version(&self, id: MeshId) -> u64 {
        self.mesh_versions.get(id.0 as usize).copied().unwrap_or(0)
    }

    /// Total number of in-place mesh edits so far.
    pub fn mesh_edits(&self) -> u64 {
        self.mesh_edits
    }

    /// Game code holds this texture: it is not unloaded with a level.
    pub fn pin_texture(&mut self, id: TextureId) {
        self.pinned.textures.insert(id);
    }

    /// Game code no longer holds this texture: a level reload may unload it again (see [`Assets::pin_texture`]).
    pub fn unpin_texture(&mut self, id: TextureId) {
        self.pinned.textures.remove(&id);
    }

    /// Whether game code holds this texture (see [`Assets::pin_texture`]).
    pub fn texture_is_pinned(&self, id: TextureId) -> bool {
        self.pinned.textures.contains(&id)
    }

    /// Whether game code holds this model (see [`Assets::pin_model`]).
    pub fn model_is_pinned(&self, id: ModelId) -> bool {
        self.pinned.models.contains(&id)
    }

    /// Whether game code holds this cubemap (see [`Assets::pin_cubemap`]).
    pub fn cubemap_is_pinned(&self, id: CubemapId) -> bool {
        self.pinned.cubemaps.contains(&id)
    }

    /// Whether this texture came inside a model file (its pixels go when the model does).
    pub fn texture_is_embedded(&self, id: TextureId) -> bool {
        self.embedded.values().any(|t| *t == id)
    }

    /// An embedded image can outlive the model's last mesh (e.g. a trail using robot.glb#0).
    pub fn model_texture_in_use(&self, id: ModelId, used: &HashSet<TextureId>) -> bool {
        !self.embedded.is_empty()
            && self
                .model_path(id)
                .is_some_and(|path| self.model_images(&path).any(|image| used.contains(&image) || self.texture_is_pinned(image)))
    }

    /// Game code holds this model: it is not unloaded with a level.
    pub fn pin_model(&mut self, id: ModelId) {
        self.pinned.models.insert(id);
    }

    /// Game code holds this cubemap: it is not unloaded with a level.
    pub fn pin_cubemap(&mut self, id: CubemapId) {
        self.pinned.cubemaps.insert(id);
    }

    /// The reverse of [`Assets::pin_cubemap`]: a level unload may free it again.
    pub fn unpin_cubemap(&mut self, id: CubemapId) {
        self.pinned.cubemaps.remove(&id);
    }

    /// Assets created by a staged load, including texture slots reused below the old high-water mark.
    pub fn additions_since(&self, since: AssetMark) -> LevelAssets {
        let reused = self.free_textures.reused_since(since.free_textures).iter().rev().copied().map(TextureId);
        LevelAssets {
            textures: reused.chain((since.textures..self.textures.len()).map(|i| TextureId(i as u32))).collect(),
            models: (since.models..self.models.len()).map(|i| ModelId(i as u32)).collect(),
            cubemaps: (since.cubemaps..self.cubemaps.len()).map(|i| CubemapId(i as u32)).collect(),
        }
    }

    /// Everything added since the mark was loaded by a level file.
    pub fn note_level_assets(&mut self, since: AssetMark) {
        self.keep_for_level(self.additions_since(since));
    }

    /// The level's assets that game code did not pin, forgetting the level (a new one starts).
    pub fn take_level_assets(&mut self) -> LevelAssets {
        let level = std::mem::take(&mut self.level);
        let mut out = LevelAssets {
            textures: level.textures.into_iter().filter(|t| !self.pinned.textures.contains(t)).collect(),
            models: level.models.into_iter().filter(|m| !self.pinned.models.contains(m)).collect(),
            cubemaps: level.cubemaps.into_iter().filter(|c| !self.pinned.cubemaps.contains(c)).collect(),
        };
        out.textures.sort();
        out.models.sort();
        out.cubemaps.sort();
        out
    }

    /// Hands assets back to the current level (those that are still in use when the old level was unloaded).
    pub fn keep_for_level(&mut self, kept: LevelAssets) {
        self.level.textures.extend(kept.textures);
        self.level.models.extend(kept.models);
        self.level.cubemaps.extend(kept.cubemaps);
    }

    /// Drops the pixels of a cubemap (like [`Assets::free_texture`]).
    pub fn free_cubemap(&mut self, id: CubemapId) -> bool {
        let i = id.0 as usize;
        if i >= self.cubemaps.len() {
            return false;
        }
        self.pinned.cubemaps.remove(&id);
        self.level.cubemaps.remove(&id);
        if let Some(old) = &mut self.retiring {
            old.cubemaps.retain(|&c| c != id);
        }
        self.imported.retain(|_, entry| !matches!(entry, Imported::Cubemap(c) if *c == id));
        self.cubemaps[i] = std::array::from_fn(|_| ImageData::solid(Color::WHITE));
        self.cubemap_uids[i] = self.uid();
        self.texture_edits += 1;
        let stamps = &mut self.stamps;
        self.cubemap_paths.retain(|p, c| {
            if *c == id {
                stamps.remove(p);
            }
            *c != id
        });
        true
    }

    /// During a staged load only add assets or roll back nested loads; do not free earlier assets.
    /// A point to go back to with [`Assets::rollback`].
    pub fn mark(&self) -> AssetMark {
        AssetMark {
            meshes: self.meshes.len(),
            textures: self.textures.len(),
            models: self.models.len(),
            cubemaps: self.cubemaps.len(),
            shaders: self.shaders.len(),
            free_meshes: self.free_meshes.available,
            free_textures: self.free_textures.available,
        }
    }

    /// Removes the meshes, textures, models, cubemaps and shaders added since `mark`, for a load that failed half-way.
    /// Nothing may use them yet; their ids are given out again (with new uids, so the renderer does not mix them up).
    pub fn rollback(&mut self, mark: AssetMark) {
        // The renderer can pre-upload every staged asset, even before an object uses it.
        // Appending into a truncated tail does not count as an in-place texture edit, and
        // new shaders can even have the same version. Invalidate those bindings only.
        if self.textures.len() > mark.textures || self.cubemaps.len() > mark.cubemaps || self.shaders.len() > mark.shaders {
            self.binding_rollbacks += 1;
        }
        // Releasing reused slots in reverse allocation order restores both free lists, including
        // their outer marks. Normal eviction also clears the file, mip, stamp and reference caches.
        for slot in self.free_meshes.reused_since(mark.free_meshes).to_vec() {
            self.cloth_meshes.remove(&MeshId(slot));
            self.drop_mesh(MeshId(slot));
        }
        let reused = self.free_textures.reused_since(mark.free_textures).to_vec();
        if !reused.is_empty() {
            let removed: HashSet<_> = reused.iter().copied().collect();
            self.embedded.retain(|_, id| !removed.contains(&id.0));
            for slot in reused {
                self.drop_texture(TextureId(slot));
            }
        }
        // Ids from here on are given out again: nobody holds them.
        for set in [&mut self.pinned, &mut self.level] {
            set.textures.retain(|t| (t.0 as usize) < mark.textures);
            set.models.retain(|m| (m.0 as usize) < mark.models);
            set.cubemaps.retain(|c| (c.0 as usize) < mark.cubemaps);
        }
        let stamps = &mut self.stamps;
        if self.models.len() > mark.models {
            self.models.truncate(mark.models);
            self.model_paths.retain(|p, id| {
                let keep = (id.0 as usize) < mark.models;
                if !keep {
                    stamps.remove(p);
                }
                keep
            });
        }
        if self.cubemaps.len() > mark.cubemaps {
            self.cubemaps.truncate(mark.cubemaps);
            self.cubemap_uids.truncate(mark.cubemaps);
            self.cubemap_paths.retain(|p, id| {
                let keep = (id.0 as usize) < mark.cubemaps;
                if !keep {
                    stamps.remove(p);
                }
                keep
            });
        }
        if self.shaders.len() > mark.shaders {
            self.shaders.truncate(mark.shaders);
            self.shader_paths.retain(|_, id| (id.0 as usize) < mark.shaders);
        }
        let (m, t) = (mark.meshes, mark.textures);
        if self.meshes.len() > m {
            self.cloth_meshes.retain(|id, _| (id.0 as usize) < m);
            self.meshes.truncate(m);
            self.mesh_versions.truncate(m);
            self.mesh_uids.truncate(m);
            self.mesh_sources.truncate(m);
            self.sources_changed();
            self.mesh_edits += 1;
        }
        if self.textures.len() > t {
            self.textures.truncate(t);
            self.texture_uids.truncate(t);
            self.texture_mips.retain(|id, _| (id.0 as usize) < t);
            self.cache_stamps.retain(|id, _| (id.0 as usize) < t);
            self.texture_edits += 1;
            let stamps = &mut self.stamps;
            self.texture_paths.retain(|p, id| {
                let keep = (id.0 as usize) < t;
                if !keep {
                    stamps.remove(p);
                }
                keep
            });
            self.embedded.retain(|_, id| (id.0 as usize) < t);
        }
        // A handle given out again must not be answered from the reference cache.
        self.imported.retain(|_, loaded| match loaded {
            Imported::Texture(id) => (id.0 as usize) < mark.textures,
            Imported::Model(id) => (id.0 as usize) < mark.models,
            Imported::Cubemap(id) => (id.0 as usize) < mark.cubemaps,
            Imported::Shader(id) => (id.0 as usize) < mark.shaders,
        });
    }

    /// Loads a glTF model (`.glb` / `.gltf`) once; later calls with the same path return the same id.
    /// A `guid:<hex>` reference is resolved through the import cache first (see [`Assets::load_texture`]).
    pub fn load_model(&mut self, path: &str) -> Result<ModelId, String> {
        if is_guid_reference(path) {
            let path = self.resolve_reference(path)?;
            return self.load_model(&path);
        }
        let full = self.resolve(path)?;
        if let Some(&id) = self.model_paths.get(&full) {
            return Ok(id);
        }
        let source_stamp = crate::vfs::modified(&full);
        let bytes = crate::vfs::read(&full).map_err(|e| format!("cannot load model '{}': {e}", full.display()))?;
        // Raw and cached files share the same local id space. Never charge the budget or
        // enumerate embedded images by assuming that a decoder only appends live slots.
        let prepared = crate::model_import::load_with_streams(&self.root, full, source_stamp, &bytes, &|| false)?;
        self.insert_prepared_model_with_streams(path, prepared)
    }

    /// Publish a decoded model. Its local resource ids are rebased onto the live asset arrays.
    pub fn insert_prepared_model(&mut self, path: &str, prepared: PreparedModel) -> Result<ModelId, String> {
        self.publish_model(path, prepared, SheenStreams::new())
    }

    /// Publish staged geometry and any alternate UVs in one operation. All checks
    /// precede allocation of live ids, even when reusing holes in the asset arrays.
    pub fn insert_prepared_model_with_streams(&mut self, path: &str, staged: PreparedModelWithStreams) -> Result<ModelId, String> {
        let (prepared, streams) = staged.into_parts();
        self.publish_model(path, prepared, streams)
    }

    fn publish_model(&mut self, path: &str, prepared: PreparedModel, mut streams: SheenStreams) -> Result<ModelId, String> {
        let full = self.resolve(path)?;
        if let Some(&id) = self.model_paths.get(&full) {
            return Ok(id);
        }
        let PreparedModel { path: source, stamp, mut model, meshes, textures } = prepared;
        if source != full || crate::vfs::modified(&full) != stamp {
            return Err(format!("model '{path}' changed during loading; start the load again"));
        }
        let geometry = meshes.iter().map(|(mesh, _)| mesh_bytes(mesh)).sum();
        let mut bytes = model_payload(&model, geometry, &textures);
        for (&id, uvs) in &streams {
            let (mesh, _) = meshes.get(id.0 as usize).ok_or("fabric coordinates reference a missing mesh")?;
            validate_sheen_uvs(mesh, uvs)?;
            bytes = bytes.saturating_add(std::mem::size_of_val(uvs.as_ref()) as u64);
        }
        self.check_budget(&full, bytes)?;
        if model.mesh_ids().any(|id| id.0 as usize >= meshes.len())
            || model.meshes.iter().flatten().any(|primitive| primitive.material.textures().any(|id| id.0 as usize >= textures.len()))
        {
            return Err(format!("model '{path}' references a missing mesh or texture"));
        }
        let mesh_ids: Vec<_> = meshes
            .into_iter()
            .enumerate()
            .map(|(i, (mesh, bounds))| {
                let sheen_uvs = streams.remove(&MeshId(i as u32));
                self.add_prepared_mesh(MeshSlot { mesh, bounds, sheen_uvs }, MeshSource::RuntimeOnly)
            })
            .collect();
        let texture_ids: Vec<_> = textures.into_iter().map(|image| self.add_texture(image)).collect();
        remap_model(&mut model, &mesh_ids, &texture_ids);
        Ok(self.store_model(full, stamp, model, &texture_ids))
    }

    fn store_model(&mut self, full: PathBuf, stamp: Option<SystemTime>, model: ModelData, textures: &[TextureId]) -> ModelId {
        let rel = self.relative(&full);
        for (index, &id) in textures.iter().enumerate() {
            self.embedded.insert(format!("{rel}#{index}"), id);
        }
        for (mesh, node) in crate::mesh_source::recipe_nodes(&model) {
            let Some(prims) = model.meshes.get(mesh) else { continue };
            for (pi, p) in prims.iter().enumerate() {
                // The first node using a mesh names it; meshes shared by several nodes keep that recipe.
                if self.mesh_source(p.mesh) == &MeshSource::RuntimeOnly {
                    let source = MeshSource::Asset { asset: rel.clone(), node: node.to_string(), primitive: pi as u32 };
                    self.set_mesh_source(p.mesh, source);
                }
                for (level, &(_, mesh)) in p.lod.iter().enumerate() {
                    if self.mesh_source(mesh) == &MeshSource::RuntimeOnly {
                        self.set_mesh_source(
                            mesh,
                            MeshSource::AssetLod { asset: rel.clone(), node: node.to_string(), primitive: pi as u32, level: level as u32 },
                        );
                    }
                }
            }
        }
        self.models.push(Some(model));
        let id = ModelId(self.models.len() as u32 - 1);
        self.stamps.insert(full.clone(), stamp);
        self.model_paths.insert(full, id);
        id
    }

    pub fn model(&self, id: ModelId) -> Option<&ModelData> {
        self.models.get(id.0 as usize)?.as_ref()
    }

    /// Number of model slots (a freed model keeps its slot; see [`Assets::model`]).
    pub fn model_count(&self) -> usize {
        self.models.len()
    }

    /// Adds a model built in code (a procedural rig, a test model) and returns its handle. It has no file path, so it
    /// lives until it is freed or the assets are restarted; meshes added to it are ordinary runtime meshes.
    pub fn add_model(&mut self, model: ModelData) -> ModelId {
        self.models.push(Some(model));
        ModelId(self.models.len() as u32 - 1)
    }

    /// Adds a retargeted clip to a loaded model after validating the complete conversion.
    pub fn retarget_animation(
        &mut self,
        target: ModelId,
        source: ModelId,
        clip: &str,
        name: &str,
        mapping: &std::collections::BTreeMap<String, String>,
        translation_scale: f32,
    ) -> Result<(), String> {
        let target_model = self.model(target).ok_or("target model was unloaded")?;
        let source_model = self.model(source).ok_or("source model was unloaded")?;
        let clip = target_model.retarget_clip(source_model, clip, name, mapping, translation_scale)?;
        self.models.get_mut(target.0 as usize).and_then(Option::as_mut).ok_or("target model was unloaded")?.clips.push(clip);
        Ok(())
    }

    /// Adds a proportion- and bind-frame-aware humanoid clip only after the whole rig validates.
    pub fn retarget_humanoid(
        &mut self,
        target: ModelId,
        source: ModelId,
        clip: &str,
        name: &str,
        mapping: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), String> {
        let from = self.model(source).ok_or("source model was unloaded")?;
        let to = self.model(target).ok_or("target model was unloaded")?;
        let clip = to.retarget_humanoid(from, clip, name, mapping)?;
        self.models.get_mut(target.0 as usize).and_then(Option::as_mut).ok_or("target model was unloaded")?.clips.push(clip);
        Ok(())
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Bytes in CPU vertex, index and fabric UV arrays (including meshes created at runtime).
    pub fn mesh_bytes(&self) -> u64 {
        self.meshes.iter().map(MeshSlot::bytes).sum()
    }

    pub fn add_texture(&mut self, image: ImageData) -> TextureId {
        let uid = self.uid();
        if let Some(slot) = self.free_textures.pop() {
            let i = slot as usize;
            self.textures[i] = image;
            self.texture_uids[i] = uid;
            self.texture_edits += 1;
            TextureId(slot)
        } else {
            self.textures.push(image);
            self.texture_uids.push(uid);
            TextureId(self.textures.len() as u32 - 1)
        }
    }

    /// Adds a runtime image with a caller-made mip tail. A tiled atlas uses this to generate every
    /// level per tile, so a lower mip never averages a neighbouring tile's colour.
    pub fn add_texture_with_mips(&mut self, image: ImageData, mips: TextureMips) -> TextureId {
        let id = self.add_texture(image);
        self.texture_mips.insert(id, StoredMips { chain: mips, runtime: true });
        id
    }

    /// Loads an image file once; later calls with the same path return the same id.
    /// `"model.glb#2"` is the third texture inside a model.
    ///
    /// A `guid:<hex>` reference is resolved through the import cache first (also when the file was renamed), so every
    /// caller of this gets rename safety; a project path behaves exactly as before.
    pub fn load_texture(&mut self, path: &str) -> Result<TextureId, String> {
        if let Some((model, index)) = embedded_reference(path) {
            let id = self.load_model(model)?;
            return self.embedded_texture(id, index);
        }
        if is_guid_reference(path) {
            let path = self.resolve_reference(path)?;
            return self.load_texture(&path);
        }
        let full = self.resolve(path)?;
        if let Some(&id) = self.texture_paths.get(&full) {
            return Ok(id);
        }
        let bytes = crate::vfs::read(&full)?;
        let (image, mips) = texture_import::load(&self.root, &full, &bytes)?;
        self.store_texture(full, image, mips)
    }

    fn embedded_texture(&self, id: ModelId, index: usize) -> Result<TextureId, String> {
        let model = self.model_path(id).ok_or("embedded texture has no model file")?;
        self.embedded.get(&format!("{model}#{index}")).copied().ok_or_else(|| format!("'{model}' has no texture #{index}"))
    }

    /// Adds an image that was decoded elsewhere (a loading thread) as the texture of `path`; a texture already loaded
    /// from that path is returned instead (the image is dropped), like [`Assets::load_texture`].
    pub fn insert_loaded_texture(&mut self, path: &str, image: ImageData) -> Result<TextureId, String> {
        self.insert_prepared_texture(path, image, None)
    }

    pub fn insert_prepared_texture(&mut self, path: &str, image: ImageData, mips: Option<TextureMips>) -> Result<TextureId, String> {
        let full = self.resolve(path)?;
        if let Some(&id) = self.texture_paths.get(&full) {
            return Ok(id);
        }
        self.store_texture(full, image, mips)
    }

    fn store_texture(&mut self, full: PathBuf, image: ImageData, mips: Option<TextureMips>) -> Result<TextureId, String> {
        image.validate().map_err(|e| format!("cannot load image '{}': {e}", full.display()))?;
        if mips.as_ref().is_some_and(|mips| !mips.matches(&image)) {
            return Err(format!("invalid mip byte count for '{}'", full.display()));
        }
        self.check_budget(&full, image.pixels.len() as u64 + mips.as_ref().map_or(0, TextureMips::bytes))?;
        let id = self.add_texture(image);
        if let Some(mips) = mips {
            self.texture_mips.insert(id, StoredMips { chain: mips, runtime: false });
        }
        let stamp = texture_import::runtime_cache_path(&self.root, &full).and_then(|path| crate::vfs::modified(&path));
        self.cache_stamps.insert(id, stamp);
        self.stamp(&full);
        self.texture_paths.insert(full, id);
        Ok(id)
    }

    pub fn texture_mips(&self, id: TextureId) -> Option<&TextureMips> {
        self.texture_mips.get(&id).map(|stored| &stored.chain)
    }

    /// Mips eligible for linear material maps: caller-supplied runtime levels or the linear
    /// BC5 normal chain. Never use the sRGB, alpha-weighted tail of a colour import as data.
    pub fn texture_data_mips(&self, id: TextureId) -> Option<&TextureMips> {
        let stored = self.texture_mips.get(&id)?;
        (stored.runtime || stored.chain.format.two_channel()).then_some(&stored.chain)
    }

    /// The bytes an asset occupies in memory (pixels of its textures, vertices and indices of its meshes), by project
    /// path: textures loaded from a file and models. For `spark inspect` and loading budgets.
    pub fn memory_by_path(&self) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = self
            .texture_paths
            .iter()
            .filter_map(|(p, id)| {
                self.textures
                    .get(id.0 as usize)
                    .map(|t| (self.relative(p), t.pixels.len() as u64 + self.texture_mips(*id).map_or(0, TextureMips::bytes)))
            })
            .collect();
        // Index once: checking every recipe separately for every model is quadratic.
        let mut recipes: HashMap<&str, Vec<MeshId>> = HashMap::new();
        for (i, source) in self.mesh_sources.iter().enumerate() {
            if let MeshSource::Asset { asset, .. } | MeshSource::AssetLod { asset, .. } = source {
                recipes.entry(asset).or_default().push(MeshId(i as u32));
            }
        }
        for (p, id) in &self.model_paths {
            if let Some(m) = self.model(*id) {
                let mut bytes = 0u64;
                let path = self.relative(p);
                // Old handles retained by editor undo may alias a merged primitive.
                let aliases = recipes.remove(path.as_str()).unwrap_or_default();
                for mesh in m.mesh_ids().chain(aliases).collect::<std::collections::BTreeSet<_>>() {
                    if let Some(slot) = self.meshes.get(mesh.0 as usize) {
                        bytes += slot.bytes();
                    }
                }
                bytes += self
                    .embedded
                    .iter()
                    .filter(|(key, _)| embedded_in(key, &path))
                    .filter_map(|(_, id)| self.texture(*id))
                    .map(|texture| texture.pixels.len() as u64)
                    .sum::<u64>();
                out.push((path, bytes));
            }
        }
        out.sort();
        out
    }

    /// The project path of a texture ([`Assets::load_texture`] gives the same texture for it): a file, or
    /// `"assets/robot.glb#2"` for one inside a model. `None` for textures made by code.
    pub fn texture_path(&self, id: TextureId) -> Option<String> {
        if let Some((p, _)) = self.texture_paths.iter().find(|(_, t)| **t == id) {
            return Some(self.relative(p));
        }
        self.embedded.iter().filter(|(_, t)| **t == id).map(|(p, _)| p.clone()).min()
    }

    /// The project path of a model ([`Assets::load_model`] gives the same model for it); `None` for one made by
    /// code.
    pub fn model_path(&self, id: ModelId) -> Option<String> {
        self.model_paths.iter().find(|(_, m)| **m == id).map(|(p, _)| self.relative(p))
    }

    /// The project path of a shader loaded from a file.
    pub fn shader_path(&self, id: ShaderId) -> Option<String> {
        self.shader_paths.iter().find(|(_, s)| **s == id).map(|(p, _)| self.relative(p))
    }

    /// The project path of a cubemap loaded from a file.
    pub fn cubemap_path(&self, id: CubemapId) -> Option<String> {
        self.cubemap_paths.iter().find(|(_, c)| **c == id).map(|(p, _)| self.relative(p))
    }

    fn relative(&self, full: &Path) -> String {
        full.strip_prefix(&self.root).unwrap_or(full).to_string_lossy().replace('\\', "/")
    }

    pub fn texture(&self, id: TextureId) -> Option<&ImageData> {
        self.textures.get(id.0 as usize)
    }

    /// Bytes of pixels of every loaded texture.
    pub fn texture_bytes(&self) -> u64 {
        self.textures.iter().map(|t| t.pixels.len() as u64).sum::<u64>()
            + self.texture_mips.values().map(|stored| stored.chain.bytes()).sum::<u64>()
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// Adds a cubemap from six square faces of the same size, in [`CUBE_FACES`] order
    /// (+X, -X, +Y, -Y, +Z, -Z; +Y is up, -Z is forward like the Spark camera).
    pub fn add_cubemap(&mut self, faces: [ImageData; 6]) -> Result<CubemapId, String> {
        Self::check_cube_faces(&faces)?;
        self.cubemaps.push(faces);
        let uid = self.uid();
        self.cubemap_uids.push(uid);
        Ok(CubemapId(self.cubemaps.len() as u32 - 1))
    }

    /// Replaces the faces of an existing cubemap in place (a re-baked sky): same id, new content. The renderer
    /// re-uploads it into the same slot, so replacing every second does not grow GPU memory.
    pub fn replace_cubemap(&mut self, id: CubemapId, faces: [ImageData; 6]) -> Result<(), String> {
        Self::check_cube_faces(&faces)?;
        let i = id.0 as usize;
        if i >= self.cubemaps.len() {
            return Err(format!("cubemap {} does not exist", id.0));
        }
        self.cubemaps[i] = faces;
        self.cubemap_uids[i] = self.uid();
        self.texture_edits += 1;
        Ok(())
    }

    fn check_cube_faces(faces: &[ImageData; 6]) -> Result<(), String> {
        let size = faces[0].width;
        if size == 0 {
            return Err("cubemap faces are empty".into());
        }
        for (f, name) in faces.iter().zip(CUBE_FACES) {
            f.validate().map_err(|e| format!("cubemap face {name}: {e}"))?;
            if f.width != size || f.height != size {
                return Err(format!("cubemap face {name} is {}x{}; all faces must be {size}x{size}", f.width, f.height));
            }
        }
        Ok(())
    }

    /// Loads a cubemap once from a horizontal strip image (6 square faces side by side, in
    /// +X, -X, +Y, -Y, +Z, -Z order, so the image is 6 times wider than tall).
    /// A `guid:<hex>` reference is resolved through the import cache first (see [`Assets::load_texture`]).
    pub fn load_cubemap(&mut self, path: &str) -> Result<CubemapId, String> {
        if is_guid_reference(path) {
            let path = self.resolve_reference(path)?;
            return self.load_cubemap(&path);
        }
        let full = self.resolve(path)?;
        if let Some(&id) = self.cubemap_paths.get(&full) {
            return Ok(id);
        }
        let strip = ImageData::load(&full)?;
        self.check_budget(&full, strip.pixels.len() as u64)?;
        let id = self.add_cubemap(split_strip(&strip).map_err(|e| format!("{path}: {e}"))?)?;
        self.stamp(&full);
        self.cubemap_paths.insert(full, id);
        Ok(id)
    }

    pub fn cubemap(&self, id: CubemapId) -> Option<&[ImageData; 6]> {
        self.cubemaps.get(id.0 as usize)
    }

    pub fn cubemap_count(&self) -> usize {
        self.cubemaps.len()
    }

    /// Compiles WGSL code (see [`crate::shader`]).
    pub fn add_shader(&mut self, name: &str, code: &str) -> Result<ShaderId, String> {
        self.shaders.push(ShaderData::compile(name, code)?);
        Ok(ShaderId(self.shaders.len() as u32 - 1))
    }

    /// Loads and compiles a `.wgsl` file once; later calls with the same path return the same id.
    /// A `guid:<hex>` reference is resolved through the import cache first (see [`Assets::load_texture`]).
    pub fn load_shader(&mut self, path: &str) -> Result<ShaderId, String> {
        if is_guid_reference(path) {
            let path = self.resolve_reference(path)?;
            return self.load_shader(&path);
        }
        let full = self.resolve(path)?;
        if let Some(&id) = self.shader_paths.get(&full) {
            return Ok(id);
        }
        let code = crate::vfs::read_string(&full).map_err(|e| format!("cannot read shader: {e}"))?;
        let id = self.add_shader(path, &code)?;
        self.shader_paths.insert(full, id);
        Ok(id)
    }

    pub fn shader(&self, id: ShaderId) -> Option<&ShaderData> {
        self.shaders.get(id.0 as usize)
    }

    pub fn shader_mut(&mut self, id: ShaderId) -> Option<&mut ShaderData> {
        self.shaders.get_mut(id.0 as usize)
    }

    pub fn shader_count(&self) -> usize {
        self.shaders.len()
    }

    /// Shaders loaded from files (for hot reload).
    pub fn shader_files(&self) -> impl Iterator<Item = (&Path, ShaderId)> {
        self.shader_paths.iter().map(|(p, id)| (p.as_path(), *id))
    }

    /// True when a texture, cubemap, model or shader was loaded from `path` (an editor reloads what shows it when the
    /// file changes). Compared by path components, so `a/b` and `a\b` are the same file.
    pub fn uses_file(&self, path: &Path) -> bool {
        self.texture_paths.contains_key(path)
            || self.cubemap_paths.contains_key(path)
            || self.model_paths.contains_key(path)
            || self.shader_paths.contains_key(path)
    }

    /// Resolves a path relative to [`Assets::root`]. With [`Assets::confine`] the path must stay inside the root.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        if self.confine {
            return crate::vfs::jail(&self.root, path);
        }
        let p = Path::new(path);
        Ok(if p.is_absolute() { p.to_path_buf() } else { self.root.join(p) })
    }

    /// Starts over for a restarted game: everything made by code goes, textures, cubemaps and models loaded from files that
    /// did not change stay (renumbered: old ids become invalid), so a restart does not decode and upload them again.
    /// A model that may refer to other files (`.gltf`, `.fbx`) is loaded again.
    pub fn reload(&mut self) {
        let keep_texture: Vec<(PathBuf, TextureId)> = sorted(&self.texture_paths, |p| {
            let id = &self.texture_paths[p];
            let stamp = texture_import::runtime_cache_path(&self.root, p).and_then(|path| crate::vfs::modified(&path));
            self.unchanged(p) && self.cache_stamps.get(id).copied().flatten() == stamp
        });
        let keep_cube: Vec<(PathBuf, CubemapId)> = sorted(&self.cubemap_paths, |p| self.unchanged(p));
        let keep_model: Vec<(PathBuf, ModelId)> = sorted(&self.model_paths, |p| {
            p.extension().is_some_and(|e| e.eq_ignore_ascii_case("glb"))
                && self.unchanged(p)
                && self.model(self.model_paths[p]).is_some_and(|model| model.dependencies.is_empty())
                && !crate::model_import::runtime_cache_path(&self.root, p).is_some_and(|cache| crate::vfs::is_file(&cache))
        });
        let mut old = std::mem::take(self);
        self.root = std::mem::take(&mut old.root);
        self.confine = old.confine;
        self.asset_memory_limit = old.asset_memory_limit;
        self.generation = old.generation + 1;
        self.next_uid = old.next_uid;
        self.mesh_edits = old.mesh_edits;
        self.texture_edits = old.texture_edits;
        let mut stamps = std::mem::take(&mut old.stamps);

        let mut textures: Vec<Option<ImageData>> = std::mem::take(&mut old.textures).into_iter().map(Some).collect();
        let mut moved: HashMap<TextureId, TextureId> = HashMap::new();
        let mut take_texture = |me: &mut Self, id: TextureId| -> Option<TextureId> {
            if let Some(new) = moved.get(&id) {
                return Some(*new);
            }
            let image = textures.get_mut(id.0 as usize)?.take()?;
            me.textures.push(image);
            me.texture_uids.push(old.texture_uids[id.0 as usize]);
            let new = TextureId(me.textures.len() as u32 - 1);
            if let Some(mips) = old.texture_mips.remove(&id) {
                me.texture_mips.insert(new, mips);
            }
            if let Some(stamp) = old.cache_stamps.remove(&id) {
                me.cache_stamps.insert(new, stamp);
            }
            moved.insert(id, new);
            Some(new)
        };
        for (path, id) in keep_texture {
            if let Some(new) = take_texture(self, id) {
                self.stamps.insert(path.clone(), stamps.remove(&path).flatten());
                self.texture_paths.insert(path, new);
            }
        }
        for (path, id) in keep_cube {
            let i = id.0 as usize;
            self.cubemaps.push(std::mem::replace(
                &mut old.cubemaps[i],
                std::array::from_fn(|_| ImageData { width: 0, height: 0, pixels: Vec::new() }),
            ));
            self.cubemap_uids.push(old.cubemap_uids[i]);
            self.stamps.insert(path.clone(), stamps.remove(&path).flatten());
            self.cubemap_paths.insert(path, CubemapId(self.cubemaps.len() as u32 - 1));
        }
        for (path, id) in keep_model {
            let Some(mut model) = old.models[id.0 as usize].take() else { continue };
            let mut meshes = HashMap::new();
            for id in model.mesh_ids() {
                meshes.entry(id).or_insert_with(|| {
                    let i = id.0 as usize;
                    self.meshes.push(std::mem::take(&mut old.meshes[i]));
                    self.mesh_versions.push(old.mesh_versions[i]);
                    self.mesh_uids.push(old.mesh_uids[i]);
                    self.mesh_sources.push(old.mesh_sources[i].clone());
                    MeshId(self.meshes.len() as u32 - 1)
                });
            }
            for p in model.meshes.iter_mut().flatten() {
                p.mesh = meshes[&p.mesh];
                for (_, mesh) in &mut p.lod {
                    *mesh = meshes[mesh];
                }
                for slot in p.material.texture_slots_mut() {
                    *slot = slot.and_then(|t| take_texture(self, t));
                }
            }
            let prefix = format!("{}#", self.relative(&path));
            let mut inside: Vec<(String, TextureId)> =
                old.embedded.iter().filter(|(k, _)| k.starts_with(&prefix)).map(|(k, t)| (k.clone(), *t)).collect();
            inside.sort();
            for (key, t) in inside {
                if let Some(new) = take_texture(self, t) {
                    self.embedded.insert(key, new);
                }
            }
            self.models.push(Some(model));
            self.stamps.insert(path.clone(), stamps.remove(&path).flatten());
            self.model_paths.insert(path, ModelId(self.models.len() as u32 - 1));
        }
    }

    /// Removes everything. Old ids become invalid.
    pub fn clear(&mut self) {
        self.cloth_meshes.clear();
        self.meshes.clear();
        self.free_meshes.clear();
        self.mesh_versions.clear();
        self.mesh_sources.clear();
        self.sources_changed();
        self.pinned = Pinned::default();
        self.level = Pinned::default();
        self.retiring = None;
        self.models.clear();
        self.model_paths.clear();
        self.textures.clear();
        self.free_textures.clear();
        self.texture_paths.clear();
        self.texture_mips.clear();
        self.cache_stamps.clear();
        self.cubemaps.clear();
        self.cubemap_paths.clear();
        self.shaders.clear();
        self.shader_paths.clear();
        self.stamps.clear();
        self.embedded.clear();
        self.mesh_uids.clear();
        self.texture_uids.clear();
        self.cubemap_uids.clear();
        // The handles a reference loaded are gone; the import cache itself (a file) stays as it was read.
        self.imported.clear();
        self.stats = ImportStats::default();
        self.generation += 1;
    }

    /// Kept for callers that already use this to switch worlds in renderer tests.
    pub fn clear_generation_for_tests(&mut self) {
        self.isolate_renderer_cache();
    }

    /// Give an independent world its own renderer cache identity. Local handles may start at zero
    /// in every document: both the generation and upload UIDs must differ when reusing one renderer.
    /// Call once when creating a replacement world, not for individual material or texture edits.
    pub fn isolate_renderer_cache(&mut self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1 << 40);
        let base = NEXT.fetch_add(1 << 20, Ordering::Relaxed);
        self.generation = base;
        for (i, u) in self.mesh_uids.iter_mut().chain(&mut self.texture_uids).chain(&mut self.cubemap_uids).enumerate() {
            *u = base + i as u64;
        }
        self.next_uid = base + (1 << 19);
    }

    /// Texture, sky or shader tails removed during this generation. A renderer must
    /// reconsider their bindings even if the same slot numbers have already been reused.
    pub fn binding_rollbacks(&self) -> u64 {
        self.binding_rollbacks
    }

    /// Changes every time [`Assets::clear`] or [`Assets::reload`] is called (ids are not valid any more).
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

// ---------------------------------------------------------------------------------------------------------
// Stable asset ids (GUID) and the import cache

impl Assets {
    /// The project's import cache (see [`crate::assets::guid`]), read from `<root>/spark.import_cache` on first use.
    ///
    /// An empty store when the file is missing, and also when it is damaged: the calls that report errors (see
    /// [`Assets::register_asset`], [`Assets::load_texture_ref`], [`Assets::save_import_cache`]) name the bad line.
    pub fn guid_store(&self) -> &GuidStore {
        self.guid_store.get_or_init(|| GuidStore::load(&self.root).unwrap_or_else(|_| GuidStore::new(&self.root)))
    }

    /// The import cache to change: read again when [`Assets::root`] changed since it was read.
    pub fn guid_store_mut(&mut self) -> &mut GuidStore {
        if self.guid_store.get().is_none_or(|store| !store.matches_root(&self.root)) {
            let store = GuidStore::load(&self.root).unwrap_or_else(|_| GuidStore::new(&self.root));
            self.guid_store = std::sync::OnceLock::from(store);
        }
        match self.guid_store.get_mut() {
            Some(store) => store,
            // `OnceLock::from` above is always initialized; the spare store keeps this function panic free.
            None => &mut self.guid_store_spare,
        }
    }

    /// The store for the calls that report a damaged sidecar, which is left unread so the next call reports it again.
    fn ensure_store(&mut self) -> Result<&mut GuidStore, String> {
        if self.guid_store.get().is_none_or(|store| !store.matches_root(&self.root)) {
            match GuidStore::load(&self.root) {
                Ok(store) => self.guid_store = std::sync::OnceLock::from(store),
                Err(e) => {
                    self.guid_store.take();
                    return Err(e);
                }
            }
        }
        match self.guid_store.get_mut() {
            Some(store) => Ok(store),
            None => Err(format!("the import cache of '{}' could not be read", self.root.display())),
        }
    }

    /// Writes `<root>/spark.import_cache` (what `spark assets --update` does; the editor and tools use it too).
    ///
    /// The text is canonical: saving twice with no change writes the same bytes, so an update does not dirty a tree.
    pub fn save_import_cache(&mut self) -> Result<(), String> {
        self.ensure_store()?.save()
    }

    /// Registers a project path in the import cache in memory, returning its stable id; hashes the file when it can.
    ///
    /// The id is *not* persisted: only `spark assets --update` records one. A save therefore writes `guid:` references
    /// for the assets the project has committed, and never just because a document loaded a file.
    pub fn register_asset(&mut self, path: &str) -> Result<AssetGuid, String> {
        Ok(self.ensure_store()?.remember(path))
    }

    /// The stable id of a project path, if the *persisted* cache knows it: what a writer may emit as a reference.
    ///
    /// `None` for a path this session merely loaded (see [`Assets::register_asset`]), so an un-updated project keeps
    /// writing paths.
    pub fn persisted_guid_of(&self, path: &str) -> Option<AssetGuid> {
        let store = self.guid_store();
        if !store.matches_root(&self.root) {
            return None;
        }
        store.persisted_guid_of(path)
    }

    /// The project path a reference means now: `guid:<hex>` is followed through the cache (also when the file was
    /// renamed), and a path alias is returned as the project path it is.
    pub fn resolve_reference(&mut self, reference: &str) -> Result<String, String> {
        Ok(self.ensure_store()?.resolve(reference)?.path)
    }

    /// The stable id a reference names; a path alias registers its id in memory (that is the migration).
    fn reference_guid(&mut self, reference: &str) -> Result<AssetGuid, String> {
        if is_guid_reference(reference) {
            return guid_of_reference(reference)
                .ok_or_else(|| format!("'{reference}' is not a stable asset id: expected \"guid:\" and 32 hex digits"));
        }
        Ok(self.ensure_store()?.remember(reference))
    }

    fn cached_texture(&self, guid: AssetGuid) -> Option<TextureId> {
        match self.imported.get(&guid) {
            Some(Imported::Texture(id)) => Some(*id),
            _ => None,
        }
    }

    fn cached_model(&self, guid: AssetGuid) -> Option<ModelId> {
        match self.imported.get(&guid) {
            Some(Imported::Model(id)) => Some(*id),
            _ => None,
        }
    }

    fn cached_cubemap(&self, guid: AssetGuid) -> Option<CubemapId> {
        match self.imported.get(&guid) {
            Some(Imported::Cubemap(id)) => Some(*id),
            _ => None,
        }
    }

    fn cached_shader(&self, guid: AssetGuid) -> Option<ShaderId> {
        match self.imported.get(&guid) {
            Some(Imported::Shader(id)) => Some(*id),
            _ => None,
        }
    }

    /// Loads a texture named by a reference: `guid:<hex>` (resolved through the import cache, rename aware) or a
    /// project path (the alias, which registers its id in memory the first time = the migration).
    ///
    /// Two references to one asset give the same [`TextureId`], and the file is decoded once.
    pub fn load_texture_ref(&mut self, reference: &str) -> Result<TextureId, String> {
        // The model is the file tracked by the import cache, not the synthetic "file#N" name.
        if let Some((model, index)) = embedded_reference(reference) {
            let id = self.load_model_ref(model)?;
            return self.embedded_texture(id, index);
        }
        let guid = self.reference_guid(reference)?;
        if let Some(id) = self.cached_texture(guid) {
            self.stats.shared += 1;
            return Ok(id);
        }
        let path = self.resolve_reference(reference)?;
        let id = self.load_texture(&path).map_err(|e| format!("reference '{reference}' (asset '{guid}'): {e}"))?;
        self.imported.insert(guid, Imported::Texture(id));
        self.stats.decoded += 1;
        Ok(id)
    }

    /// Loads a model named by a reference (see [`Assets::load_texture_ref`]).
    pub fn load_model_ref(&mut self, reference: &str) -> Result<ModelId, String> {
        let guid = self.reference_guid(reference)?;
        if let Some(id) = self.cached_model(guid) {
            self.stats.shared += 1;
            return Ok(id);
        }
        let path = self.resolve_reference(reference)?;
        let id = self.load_model(&path).map_err(|e| format!("reference '{reference}' (asset '{guid}'): {e}"))?;
        self.imported.insert(guid, Imported::Model(id));
        self.stats.decoded += 1;
        Ok(id)
    }

    /// Loads a cubemap named by a reference (see [`Assets::load_texture_ref`]).
    pub fn load_cubemap_ref(&mut self, reference: &str) -> Result<CubemapId, String> {
        let guid = self.reference_guid(reference)?;
        if let Some(id) = self.cached_cubemap(guid) {
            self.stats.shared += 1;
            return Ok(id);
        }
        let path = self.resolve_reference(reference)?;
        let id = self.load_cubemap(&path).map_err(|e| format!("reference '{reference}' (asset '{guid}'): {e}"))?;
        self.imported.insert(guid, Imported::Cubemap(id));
        self.stats.decoded += 1;
        Ok(id)
    }

    /// Loads and compiles a shader named by a reference (see [`Assets::load_texture_ref`]).
    pub fn load_shader_ref(&mut self, reference: &str) -> Result<ShaderId, String> {
        let guid = self.reference_guid(reference)?;
        if let Some(id) = self.cached_shader(guid) {
            self.stats.shared += 1;
            return Ok(id);
        }
        let path = self.resolve_reference(reference)?;
        let id = self.load_shader(&path).map_err(|e| format!("reference '{reference}' (asset '{guid}'): {e}"))?;
        self.imported.insert(guid, Imported::Shader(id));
        self.stats.decoded += 1;
        Ok(id)
    }

    /// The reference a saved document should carry for a texture: `guid:<hex>` when the persisted import cache knows
    /// the file, else its project path, else `None` (made by code).
    pub fn texture_ref(&self, id: TextureId) -> Option<String> {
        Some(self.reference_for(self.texture_path(id)?))
    }

    /// The reference a saved document should carry for a model (see [`Assets::texture_ref`]).
    pub fn model_ref(&self, id: ModelId) -> Option<String> {
        Some(self.reference_for(self.model_path(id)?))
    }

    /// The reference a saved document should carry for a cubemap (see [`Assets::texture_ref`]).
    pub fn cubemap_ref(&self, id: CubemapId) -> Option<String> {
        Some(self.reference_for(self.cubemap_path(id)?))
    }

    /// The reference a saved document should carry for a shader (see [`Assets::texture_ref`]).
    pub fn shader_ref(&self, id: ShaderId) -> Option<String> {
        Some(self.reference_for(self.shader_path(id)?))
    }

    fn reference_for(&self, path: String) -> String {
        match self.persisted_guid_of(&path) {
            Some(guid) => guid.reference(),
            None => path,
        }
    }

    /// Drops what a reference loaded (pixels / model / cubemap) and forgets its cache entry, so a later reference loads
    /// it again (with a new handle). False when the reference loaded nothing here.
    ///
    /// The stable id stays in the import cache: a reference keeps naming the same asset.
    pub fn unload_reference(&mut self, reference: &str) -> bool {
        let Ok(guid) = self.reference_guid(reference) else { return false };
        match self.imported.remove(&guid) {
            Some(Imported::Texture(id)) => self.free_texture(id),
            Some(Imported::Model(id)) => {
                let had = self.model(id).is_some();
                self.free_model(id);
                had
            }
            Some(Imported::Cubemap(id)) => self.free_cubemap(id),
            Some(Imported::Shader(id)) => {
                // A compiled shader has no storage to drop; forgetting its file makes a later load compile it again.
                self.shader_paths.retain(|_, s| *s != id);
                true
            }
            None => false,
        }
    }

    /// What the reference cache did for this session (see [`ImportStats`]).
    pub fn import_stats(&self) -> ImportStats {
        ImportStats { live: self.imported.len(), ..self.stats }
    }
}

/// Publish validated local handles using the actual slots, not offsets into the arrays.
fn remap_model(model: &mut ModelData, mesh_ids: &[MeshId], texture_ids: &[TextureId]) {
    for primitive in model.meshes.iter_mut().flatten() {
        primitive.mesh = mesh_ids[primitive.mesh.0 as usize];
        for (_, lod) in &mut primitive.lod {
            *lod = mesh_ids[lod.0 as usize];
        }
        for texture in primitive.material.texture_slots_mut().into_iter().flatten() {
            *texture = texture_ids[texture.0 as usize];
        }
    }
}

fn mesh_bytes(mesh: &MeshData) -> u64 {
    (std::mem::size_of_val(mesh.vertices.as_slice()) + std::mem::size_of_val(mesh.indices.as_slice())) as u64
}

fn model_payload(model: &ModelData, geometry: u64, textures: &[ImageData]) -> u64 {
    let images = textures.iter().map(|texture| texture.pixels.len() as u64).sum::<u64>();
    let deformation = model
        .meshes
        .iter()
        .flatten()
        .map(|primitive| {
            let skin = primitive
                .skin
                .as_ref()
                .map_or(0, |skin| std::mem::size_of_val(skin.joints.as_slice()) + std::mem::size_of_val(skin.weights.as_slice()));
            let morphs: usize = primitive
                .morph_targets
                .iter()
                .map(|target| {
                    std::mem::size_of_val(target.positions.as_slice())
                        + std::mem::size_of_val(target.normals.as_slice())
                        + std::mem::size_of_val(target.tangents.as_slice())
                })
                .sum();
            (skin + morphs) as u64
        })
        .sum::<u64>();
    geometry.saturating_add(images).saturating_add(deformation)
}
fn embedded_reference(reference: &str) -> Option<(&str, usize)> {
    let (model, index) = reference.rsplit_once('#')?;
    Some((model, index.parse().ok()?))
}

fn embedded_in(key: &str, path: &str) -> bool {
    key.rsplit_once('#').is_some_and(|(source, _)| source == path)
}

/// The entries whose path passes, in path order (a reload renumbers the same way every time).
fn sorted<T: Copy>(paths: &HashMap<PathBuf, T>, keep: impl Fn(&Path) -> bool) -> Vec<(PathBuf, T)> {
    let mut out: Vec<(PathBuf, T)> = paths.iter().filter(|(p, _)| keep(p)).map(|(p, id)| (p.clone(), *id)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Cuts a 6:1 horizontal strip into its six square faces.
fn split_strip(strip: &ImageData) -> Result<[ImageData; 6], String> {
    let size = strip.height;
    if size == 0 || strip.width != size * 6 {
        return Err(format!(
            "a cubemap strip must be 6 square faces side by side (width = 6 x height), got {}x{}",
            strip.width, strip.height
        ));
    }
    strip.validate()?;
    let (side, width) = (size as usize, strip.width as usize);
    Ok(std::array::from_fn(|face| {
        let mut pixels = Vec::with_capacity(side * side * 4);
        for y in 0..side {
            let start = (y * width + face * side) * 4;
            pixels.extend_from_slice(&strip.pixels[start..start + side * 4]);
        }
        ImageData::new(size, size, pixels)
    }))
}

#[cfg(test)]
mod reload_tests {
    use super::*;

    #[test]
    fn a_reload_keeps_unchanged_files_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("spark-assets-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let red = ImageData::solid(Color::RED);
        red.save_png(&dir.join("a.png")).unwrap();
        red.save_png(&dir.join("b.png")).unwrap();
        let mut a = Assets::new();
        a.root = dir.clone();
        let mut kept = None;
        for round in 0..20 {
            a.add_texture(ImageData::solid(Color::WHITE));
            let ta = a.load_texture("a.png").unwrap();
            let tb = a.load_texture("b.png").unwrap();
            a.add_mesh(MeshData::cube(1.0));
            let uids = (a.texture_uid(ta), a.texture_uid(tb));
            if let Some(old) = kept {
                assert_eq!(uids, old, "round {round}: not loaded again");
            }
            kept = Some(uids);
            a.reload();
            assert_eq!((a.texture_count(), a.mesh_count(), a.model_paths.len()), (2, 0, 0), "nothing made by code stays");
        }
        // A changed file is read again.
        std::fs::write(dir.join("b.png"), std::fs::read(dir.join("a.png")).unwrap()).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(dir.join("b.png")).unwrap().set_modified(later).unwrap();
        a.reload();
        assert_eq!(a.texture_count(), 1);
        let tb = a.load_texture("b.png").unwrap();
        assert_ne!(a.texture_uid(tb), kept.unwrap().1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_load_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("spark-assets-rollback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ImageData::solid(Color::RED).save_png(&dir.join("a.png")).unwrap();
        // A glb with a good image chunk but a bad mesh after it is hard to write by hand: a `.gltf` that names a
        // missing buffer fails after nothing, so test the mark directly, then a model that fails.
        let mut a = Assets::new();
        a.root = dir.clone();
        a.add_mesh(MeshData::cube(1.0));
        let kept = a.load_texture("a.png").unwrap();
        let mark = a.mark();
        a.add_mesh(MeshData::cube(2.0));
        a.add_texture(ImageData::solid(Color::WHITE));
        std::fs::copy(dir.join("a.png"), dir.join("b.png")).unwrap();
        a.load_texture("b.png").unwrap();
        a.add_shader("s", "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(1.0); }").ok();
        a.rollback(mark);
        assert_eq!((a.mesh_count(), a.texture_count(), a.shader_count()), (1, 1, 0));
        assert!(!a.uses_file(&dir.join("b.png")) && a.uses_file(&dir.join("a.png")));
        assert_eq!(a.load_texture("a.png").unwrap(), kept);
        // Loading b.png again works and gets a fresh identity.
        let b = a.load_texture("b.png").unwrap();
        assert_eq!(b.0, 1);
        // A model file that is not a model adds nothing.
        std::fs::write(dir.join("bad.glb"), b"glTF\x02\x00\x00\x00garbage").unwrap();
        let before = (a.mesh_count(), a.texture_count());
        assert!(a.load_model("bad.glb").is_err());
        assert_eq!((a.mesh_count(), a.texture_count()), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const TEXTURED_TRIANGLE: &[u8] = br#"{
          "asset":{"version":"2.0"},
          "buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA","byteLength":36}],
          "bufferViews":[{"buffer":0,"byteLength":36}],
          "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
          "images":[{"uri":"base.png"}],"textures":[{"source":0}],
          "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
          "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
          "nodes":[{"name":"piece","mesh":0}],"scene":0,"scenes":[{"nodes":[0]}]
        }"#;

    #[test]
    fn sheen_streams_are_checked_before_allocating_and_follow_vertex_identity() {
        let mut a = Assets::new();
        let mesh = MeshData::quad(1.0, 1.0);
        let count = mesh.vertices.len();
        for bad in [vec![], vec![[0.0; 4]; count - 1], vec![[f32::NAN; 4]; count]] {
            assert!(a.add_mesh_with_sheen_uvs(mesh.clone(), bad).is_err());
        }
        assert_eq!(a.mesh_count(), 0);
        let coords = vec![[1.0, 2.0, 3.0, 4.0]; count];
        let id = a.add_mesh_with_sheen_uvs(mesh.clone(), coords.clone()).unwrap();
        assert_eq!(a.mesh_bytes(), mesh_bytes(&mesh) + (16 * count) as u64);
        a.update_mesh_vertices(id, mesh.vertices.clone());
        assert_eq!(a.mesh_sheen_uvs(id), Some(coords.as_slice()));
        a.update_mesh_vertices(id, Vec::new());
        assert!(a.mesh_sheen_uvs(id).is_none());
        assert!(a.free_mesh(id));
        let mark = a.mark();
        let reused = a.add_mesh_with_sheen_uvs(mesh.clone(), coords.clone()).unwrap();
        let appended = a.add_mesh_with_sheen_uvs(mesh.clone(), coords).unwrap();
        assert_eq!(reused, id);
        a.rollback(mark);
        assert!(a.mesh_sheen_uvs(reused).is_none() && a.mesh_sheen_uvs(appended).is_none());
        assert_eq!(a.mesh_bytes(), 0);
        assert_eq!(a.add_mesh(mesh), id);
        assert!(a.mesh_sheen_uvs(id).is_none());
    }

    #[test]
    fn sheen_streams_remap_charge_aliases_and_survive_failed_reload() {
        // Reuse the example's UV0 accessor as the second set. Import tests exercise
        // different numeric formats; this one targets publication and slot lifetime.
        let fixture = include_bytes!("../../../tests/fixtures/games/graphics/material-import/assets/velvet.glb");
        let length = u32::from_le_bytes(fixture[12..16].try_into().unwrap()) as usize;
        let model = |alternate: bool, merged: bool| {
            let mut doc: serde_json::Value = serde_json::from_slice(&fixture[20..20 + length]).unwrap();
            if alternate {
                doc["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_1"] = 3.into();
                doc["materials"][0]["extensions"]["KHR_materials_sheen"]["sheenColorTexture"]["texCoord"] = 1.into();
            }
            if merged {
                doc["nodes"][1]["mesh"] = 0.into();
                doc["meshes"].as_array_mut().unwrap().truncate(1);
            }
            let mut json = serde_json::to_vec(&doc).unwrap();
            json.resize(json.len().next_multiple_of(4), b' ');
            let mut file = fixture[..20].to_vec();
            file[12..16].copy_from_slice(&(json.len() as u32).to_le_bytes());
            file.extend(json);
            file.extend_from_slice(&fixture[20 + length..]);
            let total = file.len() as u32;
            file[8..12].copy_from_slice(&total.to_le_bytes());
            file
        };
        let root = std::env::temp_dir().join(format!("spark-sheen-streams-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("cloth.glb");
        std::fs::write(&file, model(true, false)).unwrap();
        let mut a = Assets { root: root.clone(), ..Assets::new() };
        a.add_mesh(MeshData::cube(1.0));
        let m = a.load_model("cloth.glb").unwrap();
        let id = a.model(m).unwrap().meshes[0][0].mesh;
        let uid = a.mesh_uid(id);
        let uvs = a.mesh_sheen_uvs(id).unwrap().to_vec();
        let bytes = a.memory_by_path()[0].1;
        let uv_bytes = (16 * uvs.len()) as u64;
        assert_eq!(id, MeshId(1));
        assert!(a.mesh_sheen_uvs(MeshId(0)).is_none());
        a.reload();
        let m = a.load_model("cloth.glb").unwrap();
        let first = a.model(m).unwrap().meshes[0][0].mesh;
        let second = a.model(m).unwrap().meshes[1][0].mesh;
        assert_eq!(first, MeshId(0));
        assert_eq!(a.mesh_uid(first), uid);
        assert_eq!(a.mesh_sheen_uvs(first), Some(uvs.as_slice()));
        assert!(a.mesh_sheen_uvs(second).is_none());
        a.isolate_renderer_cache();
        assert_ne!(a.mesh_uid(first), uid);
        assert_eq!(a.mesh_sheen_uvs(first), Some(uvs.as_slice()));

        let mut limited = Assets { root: root.clone(), asset_memory_limit: Some(bytes - 1), ..Assets::new() };
        assert!(limited.load_model("cloth.glb").is_err());
        assert_eq!((limited.mesh_count(), limited.texture_count(), limited.model_count()), (0, 0, 0));
        let refresh = |a: &mut Assets| a.refresh_document_files(&[file.clone()].into());
        let before = a.mesh_version(second);
        std::fs::write(&file, model(true, true)).unwrap();
        a.asset_memory_limit = Some(bytes);
        let (updated, errors) = refresh(&mut a);
        assert!(updated.is_empty() && errors.len() == 1, "{errors:?}");
        assert_eq!(a.mesh_version(second), before);
        assert!(a.mesh_sheen_uvs(second).is_none());
        a.asset_memory_limit = Some(bytes + uv_bytes);
        let (updated, errors) = refresh(&mut a);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(updated, HashSet::from([first, second]));
        assert_eq!(a.memory_by_path()[0].1, bytes + uv_bytes);
        assert_eq!(a.mesh_sheen_uvs(second), Some(uvs.as_slice()));
        std::fs::write(&file, model(false, true)).unwrap();
        assert!(refresh(&mut a).1.is_empty());
        assert!(a.mesh_sheen_uvs(first).is_none() && a.mesh_sheen_uvs(second).is_none());
        assert_eq!(a.memory_by_path()[0].1, bytes - uv_bytes);
        std::fs::write(&file, model(true, true)).unwrap();
        assert!(refresh(&mut a).1.is_empty());
        a.free_model(m);
        assert!(a.mesh_sheen_uvs(first).is_none() && a.mesh_sheen_uvs(second).is_none());
        assert_eq!(a.mesh_bytes(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_staged_model_reuses_freed_slots_without_aliasing_files_or_leaking_on_rollback() {
        let root = std::env::temp_dir().join(format!("spark-model-reuse-{}", std::process::id()));
        let path = root.join("tri.gltf");
        ImageData::solid(Color::RED).save_png(&root.join("base.png")).unwrap();
        std::fs::write(&path, TEXTURED_TRIANGLE).unwrap();
        let mut a = Assets { root: root.clone(), ..Assets::new() };
        let mesh = a.add_mesh(MeshData::cube(2.0));
        let image = a.load_texture_ref("base.png").unwrap();
        let kept = a.add_texture(ImageData::solid(Color::WHITE));
        assert!(a.free_mesh(mesh) && a.free_texture(image));

        let mark = a.mark();
        let mut staged = PreparedModel::from_bytes(path.clone(), crate::vfs::modified(&path), TEXTURED_TRIANGLE).unwrap();
        let lod = MeshData::cube(1.0);
        staged.meshes.push((lod.clone(), lod.bounds()));
        staged.model.meshes[0][0].lod.push((10.0, MeshId(1)));
        let id = a.insert_prepared_model("tri.gltf", staged).unwrap();
        let primitive = &a.model(id).unwrap().meshes[0][0];
        assert_eq!((primitive.mesh, primitive.lod[0].1, primitive.material.texture), (mesh, MeshId(1), Some(image)));
        assert_eq!(a.load_texture_ref("tri.gltf#0").unwrap(), image);
        assert_eq!(a.texture_path(image).as_deref(), Some("tri.gltf#0"));
        assert_eq!(a.additions_since(mark).textures, [image]);
        assert_ne!(a.load_texture_ref("base.png").unwrap(), image, "the old file must not alias an embedded image");

        a.rollback(mark);
        assert_eq!((a.mesh_count(), a.texture_count(), a.model_count()), (1, 2, 0));
        assert_eq!(a.texture(kept), Some(&ImageData::solid(Color::WHITE)));
        assert!(a.texture_path(image).is_none());
        assert_eq!(a.import_stats().live, 0);
        let id = a.load_model_ref("tri.gltf").unwrap();
        assert_eq!(a.model(id).unwrap().meshes[0][0].mesh, mesh);
        assert_eq!(a.load_texture_ref("tri.gltf#0").unwrap(), image);
        a.free_model(id);
        assert_ne!(a.load_model_ref("tri.gltf").unwrap(), id);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staged_replacement_respects_late_pins_reused_slots_and_live_model_aliases() {
        use crate::doc::{FileKind, SceneFile, finish_replacing, instantiate_staged};

        let mut world = crate::World::new();
        let root = std::env::temp_dir().join(format!("spark-model-retire-{}", std::process::id()));
        let path = root.join("tri.gltf");
        ImageData::solid(Color::RED).save_png(&root.join("base.png")).unwrap();
        std::fs::write(&path, TEXTURED_TRIANGLE).unwrap();
        world.assets.root = root.clone();
        let old = world.spawn_empty();
        let old_id = world.node_id(old).unwrap();
        let mark = world.assets.mark();
        let model = world.assets.load_model("tri.gltf").unwrap();
        let embedded = world.assets.load_texture("tri.gltf#0").unwrap();
        let mesh = world.assets.model(model).unwrap().meshes[0][0].mesh;
        let recipe = world.assets.mesh_source(mesh).clone();
        let copy = world.assets.mesh(mesh).unwrap().clone();
        let alias = world.assets.add_mesh_with_source(copy, recipe.clone());
        let (updated, errors) = world.assets.refresh_document_files(&[path].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(updated, HashSet::from([mesh, alias]));
        let pinned = world.assets.load_texture("base.png").unwrap();
        let cube = world.assets.add_cubemap(std::array::from_fn(|_| ImageData::solid(Color::RED))).unwrap();
        let released = world.assets.add_texture(ImageData::solid(Color::WHITE));
        world.assets.note_level_assets(mark);

        let done = instantiate_staged(&SceneFile::new(FileKind::Scene), &mut world, &[old_id]).unwrap();
        assert_eq!(done.replaced, [old]);
        // A script's on_destroy runs between these two calls.
        world.assets.pin_model(model);
        world.assets.pin_texture(pinned);
        world.assets.pin_cubemap(cube);
        assert!(world.assets.free_texture(released));
        let reused = world.assets.add_texture(ImageData::solid(Color::RED));
        assert_eq!(reused, released);
        finish_replacing(&mut world, done.replaced);
        assert!(world.assets.model_is_pinned(model) && world.assets.texture_is_pinned(pinned) && world.assets.cubemap_is_pinned(cube));
        assert_eq!(world.assets.texture(reused), Some(&ImageData::solid(Color::RED)));

        let user = world.spawn_empty();
        world.scene[user].material.texture = Some(embedded);
        assert!(crate::animation::free_model(&mut world, model).is_err());
        world.scene[user].material.texture = None;
        world.scene[user].mesh = Some(alias);
        assert!(crate::animation::free_model(&mut world, model).is_err());
        assert!(world.destroy_object(user));
        crate::animation::free_model(&mut world, model).unwrap();
        assert_eq!(world.assets.mesh_with_source(&recipe), None);
        assert_ne!(world.assets.load_model("tri.gltf").unwrap(), model);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn meshes_are_found_by_their_recipe() {
        let mut a = Assets::new();
        let cube = |s: f32| MeshSource::Cube { size: s };
        assert_eq!(a.mesh_with_source(&cube(1.0)), None);
        let one = a.add_mesh_with_source(MeshData::cube(1.0), cube(1.0));
        let _again = a.add_mesh_with_source(MeshData::cube(1.0), cube(1.0));
        let code = a.add_mesh(MeshData::cube(2.0));
        assert_eq!(a.mesh_with_source(&cube(1.0)), Some(one), "the first one");
        assert_eq!(a.mesh_with_source(&MeshSource::RuntimeOnly), None);
        // Added after the index was built.
        let two = a.add_mesh_with_source(MeshData::cube(2.0), cube(2.0));
        assert_eq!(a.mesh_with_source(&cube(2.0)), Some(two));
        // A recipe given later, and a rollback.
        let mark = a.mark();
        a.set_mesh_source(code, cube(3.0));
        assert_eq!(a.mesh_with_source(&cube(3.0)), Some(code));
        let four = a.add_mesh_with_source(MeshData::cube(4.0), cube(4.0));
        assert_eq!(a.mesh_with_source(&cube(4.0)), Some(four));
        a.rollback(mark);
        assert_eq!(a.mesh_with_source(&cube(4.0)), None);
    }

    #[test]
    fn the_files_an_asset_came_from_are_known() {
        let dir = std::env::temp_dir().join(format!("spark-assets-uses-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ImageData::solid(Color::RED).save_png(&dir.join("tex").join("a.png")).unwrap();
        let mut a = Assets::new();
        a.root = dir.clone();
        a.confine = true;
        assert!(!a.uses_file(&dir.join("tex").join("a.png")));
        a.load_texture("tex/a.png").unwrap();
        // The watcher's path (system separators) and the loader's (`/`) are the same file.
        assert!(a.uses_file(&dir.join("tex").join("a.png")));
        assert!(a.uses_file(&dir.join("tex/a.png")));
        assert!(!a.uses_file(&dir.join("tex").join("b.png")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod cubemap_tests {
    use super::*;

    fn face(c: u8, size: u32) -> ImageData {
        ImageData::new(size, size, [c, c, c, 255].repeat((size * size) as usize))
    }

    #[test]
    fn image_size_is_checked() {
        assert_eq!(ImageData::byte_len(2, 3), Some(24));
        assert_eq!(ImageData::byte_len(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE), Some(MAX_IMAGE_SIDE as usize * MAX_IMAGE_SIDE as usize * 4));
        assert_eq!(ImageData::byte_len(MAX_IMAGE_SIDE + 1, 1), None);
        // 65536 * 65536 * 4 overflowed u32 (to 0) before; now it is refused, not silently "valid" for an empty buffer
        assert_eq!(ImageData::byte_len(65536, 65536), None);
        assert!(ImageData::try_new(65536, 65536, Vec::new()).unwrap_err().contains("too large"));
        assert!(ImageData::try_new(u32::MAX, u32::MAX, Vec::new()).is_err());
        assert!(ImageData::try_new(2, 2, vec![0; 15]).unwrap_err().contains("needs 16 bytes"));
        assert!(ImageData::try_new(2, 2, vec![0; 17]).is_err());
        assert!(ImageData::try_new(2, 2, vec![0; 16]).is_ok());
        assert!(ImageData::try_new(0, 0, Vec::new()).is_ok());
    }

    #[test]
    fn mismatched_public_fields_are_caught_by_consumers() {
        let bad = ImageData { width: 4, height: 4, pixels: vec![0; 8] };
        assert!(bad.validate().is_err());
        let dir = std::env::temp_dir().join(format!("spark-imagedata-test-{}", std::process::id()));
        let err = bad.save_png(&dir.join("bad.png")).unwrap_err();
        assert!(err.contains("needs 64 bytes"), "{err}");
        assert!(!dir.join("bad.png").exists());
        let mut a = Assets::new();
        let mut faces: [ImageData; 6] = std::array::from_fn(|_| face(0, 4));
        faces[2].pixels.truncate(8);
        assert!(a.add_cubemap(faces).unwrap_err().contains("+Y"));
        assert!(split_strip(&ImageData { width: 12, height: 2, pixels: vec![0; 4] }).is_err());
    }

    #[test]
    #[should_panic(expected = "ImageData::new")]
    fn new_panics_on_mismatch() {
        let _ = ImageData::new(2, 2, vec![0; 3]);
    }

    #[test]
    fn strip_splits_into_faces_in_order() {
        // 6 faces of 2x2, face i filled with value i * 10.
        let (size, w) = (2u32, 12u32);
        let mut pixels = Vec::new();
        for _y in 0..size {
            for x in 0..w {
                let v = (x / size) as u8 * 10;
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let faces = split_strip(&ImageData::new(w, size, pixels)).unwrap();
        for (i, f) in faces.iter().enumerate() {
            assert_eq!(*f, face(i as u8 * 10, size), "face {}", CUBE_FACES[i]);
        }
        assert!(split_strip(&ImageData::new(4, 2, vec![0; 32])).is_err(), "not 6:1");
    }

    #[test]
    fn cubemap_faces_must_match() {
        let mut a = Assets::new();
        let ok = a.add_cubemap(std::array::from_fn(|i| face(i as u8, 4))).unwrap();
        assert_eq!(a.cubemap(ok).unwrap()[5], face(5, 4));
        let mut bad: [ImageData; 6] = std::array::from_fn(|_| face(0, 4));
        bad[3] = face(0, 2);
        assert!(a.add_cubemap(bad).unwrap_err().contains("-Y"));
        assert!(a.add_cubemap(std::array::from_fn(|_| face(0, 0))).is_err());
        a.clear();
        assert_eq!(a.cubemap_count(), 0);
    }

    #[test]
    fn free_mesh_and_texture_reuse_slots_over_1000_cycles() {
        let mut assets = Assets::default();
        let initial_mesh = assets.add_mesh(MeshData::default());
        let initial_tex = assets.add_texture(ImageData::solid(Color::WHITE));
        assert!(assets.free_mesh(initial_mesh));
        assert!(!assets.free_mesh(initial_mesh), "double free_mesh must return false");
        assert!(assets.free_texture(initial_tex));
        assert!(!assets.free_texture(initial_tex), "double free_texture must return false");

        for _ in 0..1000 {
            let m = assets.add_mesh(MeshData::default());
            let t = assets.add_texture(ImageData::solid(Color::WHITE));
            assert_eq!(m, initial_mesh, "freed mesh slot must be reused");
            assert_eq!(t, initial_tex, "freed texture slot must be reused");
            assert!(assets.free_mesh(m));
            assert!(assets.free_texture(t));
        }
        assert_eq!(assets.mesh_count(), 1, "meshes Vec must not grow across 1000 add/free cycles");
        assert_eq!(assets.texture_count(), 1, "textures Vec must not grow across 1000 add/free cycles");
    }
}

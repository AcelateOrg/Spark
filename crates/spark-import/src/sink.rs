use std::collections::BTreeMap;
use std::path::PathBuf;

use spark_types::clock::SystemTime;
use spark_types::virtual_mesh::VirtualMesh;
use spark_types::{Aabb, ImageData, MeshData, MeshId, TextureId};

use crate::model::ModelData;

/// Minimal sink used by model importers (glTF, FBX) to register decoded meshes and textures
/// without coupling the import pipeline to `spark_core::Assets`.
pub trait AssetSink {
    fn add_mesh(&mut self, mesh: MeshData) -> MeshId;
    fn mesh_bounds(&self, id: MeshId) -> Aabb;
    fn add_texture(&mut self, image: ImageData) -> TextureId;
    fn texture(&self, id: TextureId) -> Option<&ImageData>;
    /// The second UV set of a mesh just added, one pair per vertex. Only maps that read it lose something without it.
    fn set_mesh_uv2(&mut self, id: MeshId, uvs: Vec<[f32; 2]>) {
        let _ = (id, uvs);
    }
}

/// Mesh ids to their second UV set. Most meshes have none.
pub type Uv2Streams = BTreeMap<MeshId, Box<[[f32; 2]]>>;

/// Standalone staging buffer implementing [`AssetSink`] for worker-thread model decoding.
#[derive(Default)]
pub struct StagingAssets {
    pub meshes: Vec<(MeshData, Aabb)>,
    pub textures: Vec<ImageData>,
    pub uv2: Uv2Streams,
}

impl AssetSink for StagingAssets {
    fn add_mesh(&mut self, mesh: MeshData) -> MeshId {
        let bounds = mesh.bounds();
        self.meshes.push((mesh, bounds));
        MeshId(self.meshes.len() as u32 - 1)
    }

    fn mesh_bounds(&self, id: MeshId) -> Aabb {
        self.meshes.get(id.0 as usize).map(|(_, b)| *b).unwrap_or(Aabb::EMPTY)
    }

    fn add_texture(&mut self, image: ImageData) -> TextureId {
        self.textures.push(image);
        TextureId(self.textures.len() as u32 - 1)
    }

    fn texture(&self, id: TextureId) -> Option<&ImageData> {
        self.textures.get(id.0 as usize)
    }

    fn set_mesh_uv2(&mut self, id: MeshId, uvs: Vec<[f32; 2]>) {
        self.uv2.insert(id, uvs.into_boxed_slice());
    }
}

/// Model and its resources, prepared without access to the live game's asset ids.
/// This original payload keeps the UV0-only contract. For independent fabric UV sets,
/// use [`PreparedModelWithStreams`] and retain it until the model is published.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PreparedModel {
    #[serde(skip)]
    pub path: PathBuf,
    #[serde(skip)]
    pub stamp: Option<SystemTime>,
    pub model: ModelData,
    pub meshes: Vec<(MeshData, Aabb)>,
    pub textures: Vec<ImageData>,
    /// Second UV sets by local mesh id. The cache keeps them in a table of their own.
    #[serde(skip)]
    pub uv2: Uv2Streams,
    /// Virtual geometry by local mesh id. It has a file of its own beside the cache.
    #[serde(skip)]
    pub clusters: BTreeMap<MeshId, VirtualMesh>,
}

impl PreparedModel {
    /// Decode geometry, animation and textures on a worker thread.
    pub fn from_bytes(path: PathBuf, stamp: Option<SystemTime>, bytes: &[u8]) -> Result<Self, String> {
        Self::from_bytes_cancellable(path, stamp, bytes, &|| false)
    }

    pub fn from_bytes_cancellable(
        path: PathBuf,
        stamp: Option<SystemTime>,
        bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        PreparedModelWithStreams::read(path, stamp, bytes, cancelled, false).map(|p| p.prepared)
    }
}

/// Local mesh ids to RGB.xy / roughness.zw coordinates. Only alternate channels allocate.
pub type SheenStreams = BTreeMap<MeshId, Box<[[f32; 4]]>>;

/// A prepared model plus source-derived vertex inputs. They are never appended to a
/// positional mesh record or serialized by themselves. Private fields prevent moving
/// vertices independently of their streams before publication.
pub struct PreparedModelWithStreams {
    pub(crate) prepared: PreparedModel,
    pub(crate) sheen_uvs: SheenStreams,
}

impl PreparedModelWithStreams {
    /// Decode from source, retaining per-map alternate UVs for eligible glTF primitives.
    pub fn from_bytes(path: PathBuf, stamp: Option<SystemTime>, bytes: &[u8]) -> Result<Self, String> {
        Self::read(path, stamp, bytes, &|| false, true)
    }

    pub(crate) fn read(
        path: PathBuf,
        stamp: Option<SystemTime>,
        bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
        with_streams: bool,
    ) -> Result<Self, String> {
        let mut staging = StagingAssets::default();
        let mut sheen_uvs = SheenStreams::new();
        let model = ModelData::load_bytes_cancellable(&path, bytes, &mut staging, cancelled, with_streams.then_some(&mut sheen_uvs))?;
        let prepared = PreparedModel {
            path,
            stamp,
            model,
            meshes: staging.meshes,
            textures: staging.textures,
            uv2: staging.uv2,
            clusters: BTreeMap::new(),
        };
        Ok(Self { prepared, sheen_uvs })
    }

    /// The original payload, with mesh-local ids.
    pub fn prepared(&self) -> &PreparedModel {
        &self.prepared
    }

    /// Extra coordinates for a local mesh id, before rebasing.
    pub fn mesh_sheen_uvs(&self, id: MeshId) -> Option<&[[f32; 4]]> {
        self.sheen_uvs.get(&id).map(Box::as_ref)
    }

    /// Move both parts together into an asset store, keyed by local mesh id.
    pub fn into_parts(self) -> (PreparedModel, SheenStreams) {
        (self.prepared, self.sheen_uvs)
    }
}

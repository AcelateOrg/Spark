//! Virtual geometry of the loaded meshes (`spark_types::virtual_mesh`). A mesh that has it keeps its bounds; its
//! vertices are those of the coarse stand-in, which everything but the cluster renderer goes on using.

use std::sync::Arc;

use spark_clusters::{Built, Options, Streams};
use spark_types::virtual_mesh::VirtualMesh;

use super::Assets;
use crate::mesh::MeshData;
use crate::{MeshId, MeshSource};

/// Everything a task needs to build the clusters of a mesh, without the assets.
pub struct ClusterJob {
    id: MeshId,
    /// The mesh as it was: an edit in the meantime makes the result useless.
    state: (u64, u64),
    mesh: MeshData,
    uv2: Option<Box<[[f32; 2]]>>,
    sheen: Option<Box<[[f32; 4]]>>,
    options: Options,
}

pub struct FinishedClusters {
    id: MeshId,
    state: (u64, u64),
    built: Built,
}

impl ClusterJob {
    pub fn mesh(&self) -> MeshId {
        self.id
    }

    /// Whether this build can make clusters; a mesh stays an ordinary one otherwise.
    pub fn is_possible() -> bool {
        spark_clusters::AVAILABLE
    }

    /// Slow: seconds for millions of triangles.
    pub fn run(self, cancel: &dyn Fn() -> bool) -> Result<FinishedClusters, String> {
        let streams = Streams { uv2: self.uv2.as_deref(), sheen: self.sheen.as_deref() };
        let built = spark_clusters::build(&self.mesh, streams, self.options, cancel)?;
        Ok(FinishedClusters { id: self.id, state: self.state, built })
    }
}

impl Assets {
    /// The clusters of a mesh, unless they are switched off.
    pub fn mesh_clusters(&self, id: MeshId) -> Option<&Arc<VirtualMesh>> {
        self.meshes.get(id.0 as usize).filter(|s| !s.clusters_off)?.clusters.as_ref()
    }

    /// Whether a mesh has clusters at all, and whether they are drawn.
    pub fn mesh_clusters_state(&self, id: MeshId) -> (bool, bool) {
        self.meshes.get(id.0 as usize).map_or((false, false), |s| (s.clusters.is_some(), s.clusters.is_some() && !s.clusters_off))
    }

    /// Triangles of a mesh in full detail.
    pub fn mesh_triangles(&self, id: MeshId) -> u64 {
        let Some(slot) = self.meshes.get(id.0 as usize) else { return 0 };
        slot.clusters.as_ref().map_or(slot.mesh.triangle_count() as u64, |c| c.table.triangles)
    }

    /// Draws the clusters of a mesh or its coarse stand-in. False when it has no clusters.
    pub fn use_mesh_clusters(&mut self, id: MeshId, on: bool) -> bool {
        let Some(slot) = self.meshes.get_mut(id.0 as usize).filter(|s| s.clusters.is_some()) else { return false };
        slot.clusters_off = !on;
        true
    }

    /// Takes a copy of a mesh for a task that builds its clusters. The stand-in gets at most `fallback` triangles.
    pub fn cluster_job(&self, id: MeshId, fallback: usize) -> Result<ClusterJob, String> {
        let slot = self.meshes.get(id.0 as usize).ok_or("the mesh was freed")?;
        if slot.clusters.is_some() {
            return Err("the mesh has virtual geometry already".into());
        }
        if self.cloth_meshes.contains_key(&id) {
            return Err("cloth bends: it cannot be virtual".into());
        }
        // Others may share a mesh that has a recipe, and a save would build it again without its clusters.
        if self.mesh_source(id) != &MeshSource::RuntimeOnly {
            return Err(
                "only meshes made by code (Mesh.custom) can be virtualized; for a file set virtual = true in spark.import.toml".into()
            );
        }
        spark_clusters::check(&slot.mesh)?;
        Ok(ClusterJob {
            id,
            state: self.mesh_state(id),
            mesh: slot.mesh.clone(),
            uv2: slot.uv2.clone(),
            sheen: slot.sheen_uvs.clone(),
            options: Options { fallback },
        })
    }

    fn mesh_state(&self, id: MeshId) -> (u64, u64) {
        (self.mesh_uid(id), self.mesh_version(id))
    }

    /// Gives a mesh its clusters. The mesh in the slot becomes the stand-in.
    pub fn insert_clusters(&mut self, done: FinishedClusters) -> Result<MeshId, String> {
        let FinishedClusters { id, state, built } = done;
        if self.mesh_state(id) != state {
            return Err("the mesh changed or was freed in the meantime".into());
        }
        let i = id.0 as usize;
        let slot = &mut self.meshes[i];
        slot.uv2 = slot.uv2.take().map(|uvs| built.kept.iter().map(|&k| uvs[k as usize]).collect());
        slot.sheen_uvs = slot.sheen_uvs.take().map(|uvs| built.kept.iter().map(|&k| uvs[k as usize]).collect());
        slot.mesh = built.fallback;
        slot.clusters = Some(Arc::new(built.mesh));
        self.renew_mesh(i);
        Ok(id)
    }
}

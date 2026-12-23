//! A cloth creates a mutable mesh. Detaching keeps its last pose, and the same mesh can
//! also be in another object's LOD list or a script variable long after its owner is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Assets, MeshData, MeshId, MeshSource};
use crate::scene::{Object, ObjectId, Scene};

/// Keeps an engine-generated cloth mesh valid while a caller holds its numeric handle.
/// Like all mesh handles it belongs to one generation of the asset store.
#[derive(Debug)]
pub struct ClothMeshLease {
    owner: ObjectId,
    last_alias: Option<ObjectId>,
    exported: AtomicBool,
    /// What a soft body was made of.
    rest: Option<MeshId>,
}

/// A rewind entry owns only the meshes its payload references. Clones keep the same slots
/// alive; dropping or evicting the last entry releases its references automatically.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClothCheckpoint(BTreeMap<MeshId, Arc<ClothMeshLease>>);

impl ClothCheckpoint {
    pub(crate) fn retain(&mut self, assets: &Assets, object: &Object) {
        if assets.cloth_meshes.is_empty() {
            return;
        }
        for id in object.mesh.into_iter().chain(object.lod.iter().map(|&(_, id)| id)) {
            if let Some(entry) = assets.cloth_meshes.get(&id) {
                self.0.entry(id).or_insert_with(|| Arc::clone(entry));
            }
        }
    }

    /// A file or raw byte buffer outlives the handle we can track. Only a successful
    /// export needs to reserve these numeric slots until the asset store is reset.
    pub(crate) fn mark_exported(&self) {
        for entry in self.0.values() {
            entry.exported.store(true, Ordering::Relaxed);
        }
    }
}

fn draws(object: &Object, mesh: MeshId) -> bool {
    object.mesh == Some(mesh) || object.cloth.as_ref().is_some_and(|c| c.mesh == Some(mesh)) || object.lod.iter().any(|&(_, m)| m == mesh)
}

impl Assets {
    pub(crate) fn add_cloth_mesh(&mut self, owner: ObjectId, data: MeshData) -> MeshId {
        let id = self.add_mesh(data);
        self.cloth_meshes.insert(id, Arc::new(ClothMeshLease { owner, last_alias: None, exported: AtomicBool::new(false), rest: None }));
        id
    }

    /// The mesh a soft body is drawn as. `rest` is the one it was made of.
    pub(crate) fn add_soft_mesh(&mut self, owner: ObjectId, rest: MeshId, data: MeshData) -> MeshId {
        let id = self.add_mesh(data);
        let lease = ClothMeshLease { owner, last_alias: None, exported: AtomicBool::new(false), rest: Some(rest) };
        self.cloth_meshes.insert(id, Arc::new(lease));
        id
    }

    /// The mesh as it was made: another one than `id` only for the mesh of a soft body.
    pub fn rest_mesh(&self, id: MeshId) -> MeshId {
        self.cloth_meshes.get(&id).and_then(|entry| entry.rest).unwrap_or(id)
    }

    pub(crate) fn owns_cloth_mesh(&self, owner: ObjectId, id: MeshId) -> bool {
        self.cloth_meshes.get(&id).is_some_and(|entry| entry.owner == owner)
    }

    /// Keep a cloth mesh outside the scene, for example in a Lua Mesh userdata. Ordinary
    /// assets do not require a lease. Drop the returned value when the handle is gone.
    pub fn retain_cloth_mesh(&self, id: MeshId) -> Option<Arc<ClothMeshLease>> {
        self.cloth_meshes.get(&id).cloned()
    }

    pub(crate) fn reclaim_cloth_meshes(&mut self, scene: &Scene) {
        // Test the owner first. No additional scene walk for a steady cloth or after detach.
        let mut retired = BTreeSet::new();
        for (&mesh, token) in &mut self.cloth_meshes {
            if let Some(entry) = Arc::get_mut(token)
                && !*entry.exported.get_mut()
                && !scene.get(entry.owner).is_some_and(|o| draws(o, mesh))
                && !entry.last_alias.and_then(|id| scene.get(id)).is_some_and(|o| draws(o, mesh))
            {
                retired.insert(mesh);
            }
        }
        if retired.is_empty() {
            return;
        }
        // Batch all replacements and removals. Check even engine helpers, secondary LODs
        // and procedural models: freeing a slot under one of them would silently change its geometry.
        for (id, object) in scene.iter() {
            for mesh in object.mesh.into_iter().chain(object.cloth.as_ref().and_then(|c| c.mesh)).chain(object.lod.iter().map(|&(_, m)| m))
            {
                if retired.remove(&mesh)
                    && let Some(entry) = self.cloth_meshes.get_mut(&mesh).and_then(Arc::get_mut)
                {
                    // A long-lived clone or LOD should not force another whole-scene scan next frame.
                    entry.last_alias = Some(id);
                }
            }
            if retired.is_empty() {
                return;
            }
        }
        for model in self.models.iter().flatten() {
            for mesh in model.mesh_ids() {
                retired.remove(&mesh);
            }
        }
        // Deterministic order matters: a later allocation reuses the most recently freed slot.
        for mesh in retired {
            self.cloth_meshes.remove(&mesh);
            if self.mesh_source(mesh) == &MeshSource::RuntimeOnly {
                self.recycle_live_mesh(mesh);
            }
        }
    }
}

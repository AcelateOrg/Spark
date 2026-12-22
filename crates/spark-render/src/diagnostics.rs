//! Portable triangle edges for the geometry diagnostic. The same index list works for static meshes,
//! CPU-deformed meshes and GPU skinning: the scene pass still binds the batch's current vertex stream.

use std::collections::HashSet;

use spark_core::{MeshId, World};
use wgpu::util::DeviceExt;

use crate::renderer::Renderer;
use crate::resources::Candidate;

pub(crate) struct WireEdges {
    uid: u64,
    version: u64,
    pub(crate) buffer: wgpu::Buffer,
    pub(crate) count: u32,
}

impl Renderer {
    /// Expand complete triangles to explicit line pairs once per visible mesh revision. Independent
    /// pairs prevent spurious edges between unrelated triangles, even on indexed, shared vertices.
    pub(crate) fn prepare_edges(&mut self, world: &World, candidates: &[Candidate], wire: bool) -> Result<(), String> {
        if !wire {
            self.wire_edges.clear();
            return Ok(());
        }
        let mut visible = HashSet::new();
        for mesh in candidates.iter().filter(|c| c.in_view || c.set).map(|c| c.mesh) {
            if !visible.insert(mesh) {
                continue;
            }
            let id = MeshId(mesh as u32);
            let uid = world.assets.mesh_uid(id);
            let version = world.assets.mesh_version(id);
            if self.wire_edges.get(&mesh).is_some_and(|e| (e.uid, e.version) == (uid, version)) {
                continue;
            }
            self.wire_edges.remove(&mesh);
            let Some(data) = world.assets.mesh(id) else { continue };
            let (triangles, _) = data.indices.as_chunks::<3>();
            if triangles.is_empty() {
                continue;
            }
            let count = triangles.len() as u64 * 6;
            if count > u64::from(u32::MAX) || count * 4 > self.device.limits().max_buffer_size {
                return Err(format!("wireframe: mesh {mesh} exceeds the device's index buffer limit"));
            }
            let mut indices = Vec::with_capacity(count as usize);
            for &[a, b, c] in triangles {
                indices.extend_from_slice(&[a, b, b, c, c, a]);
            }
            let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("spark wireframe edges"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            self.wire_edges.insert(mesh, WireEdges { uid, version, buffer, count: count as u32 });
        }
        self.wire_edges.retain(|mesh, _| visible.contains(mesh));
        Ok(())
    }
}

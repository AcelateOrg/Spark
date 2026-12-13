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
        for mesh in candidates.iter().filter(|c| c.in_view).map(|c| c.mesh) {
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

#[cfg(test)]
mod tests {
    use crate::test_support::{gpu_guard, gpu_renderer};
    use spark_core::{Color, Material, MeshData, Sky, Vec3, World, render::DebugView};

    #[test]
    fn geometry_views_count_hidden_layers_respect_cutouts_and_release_the_edges() {
        let _guard = gpu_guard();
        let Some(mut renderer) = gpu_renderer(64, 64) else { return };
        let mut world = World::new();
        world.scene.camera.position = Vec3::ZERO;
        world.scene.camera.look_at(Vec3::NEG_Z);
        world.scene.camera.fov = 90.0;
        world.scene.sky = Some(Sky::gradient(Color::WHITE, Color::WHITE));
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.taa = true;
        let mesh = world.add_mesh(MeshData::quad(2.0, 2.0));
        let front = world.spawn(mesh, Material::unlit(Color::WHITE));
        world.scene[front].transform.position.z = -2.0;
        world.render.debug_view = DebugView::parse("overdraw").unwrap();
        let first = renderer.screenshot(&world).unwrap();
        let one = first.pixel(32, 32);
        assert!(one[0] > one[1] && one[1] > one[2] && one[2] > 0, "unexpected one-layer ramp: {one:?}");
        assert_eq!(first.pixel(0, 0), [0, 0, 0, 255], "the sky must not be counted");
        let back = world.spawn(mesh, Material::unlit(Color::WHITE));
        world.scene[back].transform.position.z = -3.0;
        world.time.frame += 1;
        let two = renderer.screenshot(&world).unwrap().pixel(32, 32);
        assert!(two[0] > one[0] && two[1] > one[1], "the hidden layer was lost: {one:?} / {two:?}");
        world.time.frame += 1;
        world.scene[back].material.color.a = 0.0;
        assert_eq!(renderer.screenshot(&world).unwrap().pixel(32, 32), one);

        world.time.frame += 1;
        world.render.debug_view = DebugView::parse("wireframe").unwrap();
        let wire = renderer.screenshot(&world).unwrap();
        let lit = wire.pixels.as_chunks::<4>().0.iter().filter(|p| p[2] > 100).count();
        assert!((64..400).contains(&lit), "expected outlines and diagonals, not filled quads: {lit} pixels");
        assert_eq!(renderer.wire_edges.len(), 1, "two instances should share their edges");
        assert_eq!(renderer.wire_edges[&(mesh.0 as usize)].count, 12);
        assert!(renderer.taa.is_none());

        // A new world can reuse the same local mesh index, uid and revision for a different shape.
        let mut next = World::new();
        next.render.debug_view = DebugView::Wireframe;
        next.scene.camera.position = Vec3::Z * 3.0;
        next.scene.camera.look_at(Vec3::ZERO);
        let cube = next.add_mesh(MeshData::cube(1.0));
        next.spawn(cube, Material::unlit(Color::WHITE));
        assert_eq!(mesh, cube);
        renderer.screenshot(&next).unwrap();
        assert_eq!(renderer.wire_edges[&(cube.0 as usize)].count, 72, "the cube must not inherit the quad's edges");

        world.time.frame += 1;
        world.render.debug_view = DebugView::Off;
        assert!(renderer.screenshot(&world).unwrap().pixel(32, 32)[0] > 200);
        assert!(renderer.wire_edges.is_empty());
    }
}

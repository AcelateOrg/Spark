//! Motion of opaque surfaces for temporal AA. The fullscreen pass handles a moving camera. In the same render
//! pass a second pipeline replaces its answer where a visible object moved or deformed. It reads the scene's
//! resolved depth, not the camera's instance list: GPU culling can compact that list in any order.
//!
//! The previous model belongs to the generational object id, never a batch slot. Vertex buffers turn over only
//! when a previously visible mesh is about to be overwritten. A still pose therefore needs neither a copy nor a
//! motion draw, and the renderer retains no per-object motion state at all when TAA is off.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use spark_core::{ObjectId, Vertex};

use crate::consts::{VARIANT_ADDITIVE, VARIANT_ALPHA};
use crate::renderer::Renderer;
use crate::resources::Batch3;

/// CPU-deformed meshes are shared by identity. GPU-deformed instances of one mesh have independent poses.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    Mesh(u64),
    Skin(ObjectId, (u64, u64)),
}

type Model = [[f32; 4]; 4];

struct Pose {
    source: Source,
    vertices: u64,
    model: Model,
}

struct SavedVertices {
    /// The frame that replaced these vertices. A held pose on a later frame must not repeat the last motion.
    replaced: u64,
    buffer: wgpu::Buffer,
}

struct Draw {
    batch: usize,
    instances: Range<u32>,
    source: Source,
}

#[derive(Default)]
pub(crate) struct Motion {
    previous: HashMap<ObjectId, Pose>,
    current: HashMap<ObjectId, Pose>,
    visible: HashSet<Source>,
    saved: HashMap<Source, SavedVertices>,
    instances: Vec<[Model; 2]>,
    buffer: Option<wgpu::Buffer>,
    draws: Vec<Draw>,
}

/// This layout is private to the velocity stage. In particular it doesn't grow the public object record, the
/// shadow shader's storage binding or the GPU culling budget.
pub(crate) fn layouts() -> [Option<wgpu::VertexBufferLayout<'static>>; 3] {
    const NOW: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
    const BEFORE: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![1 => Float32x3];
    const MODELS: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
        2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4,
        6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4
    ];
    let vertex = |attributes: &'static [wgpu::VertexAttribute]| {
        Some(wgpu::VertexBufferLayout { array_stride: size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes })
    };
    [
        vertex(&NOW),
        vertex(&BEFORE),
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<[Model; 2]>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &MODELS,
        }),
    ]
}

impl Motion {
    /// Swap before a CPU upload or a skinning dispatch; no readback and no buffer-to-buffer copy. If the scene is
    /// encoded again for the same frame the writer reuses its destination and the read side stays immutable.
    pub(crate) fn before_write(&mut self, device: &wgpu::Device, key: Source, vertices: &mut wgpu::Buffer, frame: u64) {
        if !self.visible.contains(&key) {
            return;
        }
        if let Some(saved) = self.saved.get_mut(&key)
            && saved.buffer.size() == vertices.size()
        {
            if saved.replaced != frame {
                std::mem::swap(vertices, &mut saved.buffer);
                saved.replaced = frame;
            }
            return;
        }
        let next = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark temporal vertices"),
            size: vertices.size(),
            usage: vertices.usage(),
            mapped_at_creation: false,
        });
        self.saved.insert(key, SavedVertices { replaced: frame, buffer: std::mem::replace(vertices, next) });
    }

    fn old_vertices(&self, source: Source, frame: u64, bytes: u64) -> Option<&wgpu::Buffer> {
        self.saved.get(&source).filter(|v| v.replaced == frame && v.buffer.size() == bytes).map(|v| &v.buffer)
    }

    pub(crate) fn prepare(&mut self, renderer: &Renderer, frame: u64, advance: bool, usable: bool) {
        if advance {
            std::mem::swap(&mut self.previous, &mut self.current);
        }
        if !usable {
            self.previous.clear();
            self.saved.clear();
        }
        self.current.clear();
        self.visible.clear();
        self.instances.clear();
        self.draws.clear();

        for (index, batch) in renderer.batches.iter().enumerate() {
            // Alpha/additive surfaces don't write scene depth; no single surface motion describes the composite.
            if batch.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) != 0 {
                continue;
            }
            let Some((source, vertices)) = vertex_source(renderer, batch) else { continue };
            let bytes = vertices.size();
            let deformed = self.old_vertices(source, frame, bytes).is_some();
            let start = self.instances.len() as u32;
            let mut visible = false;
            for slot in batch.first..batch.first + batch.count {
                let c = &renderer.candidates[renderer.order[slot as usize] as usize];
                if !c.in_view {
                    continue;
                }
                let model = c.uniform.model;
                self.current.insert(c.id, Pose { source, vertices: bytes, model });
                visible = true;
                if !usable {
                    continue;
                }
                let previous = self.previous.get(&c.id).filter(|p| p.source == source && p.vertices == bytes);
                if !deformed && previous.is_some_and(|p| p.model == model) {
                    continue;
                }
                // A zero previous matrix produces w=0. New/replaced shapes explicitly reject history, even at
                // exactly the same depth as their predecessor (a recycled object slot or a mesh LOD switch).
                self.instances.push([model, previous.map_or([[0.0; 4]; 4], |p| p.model)]);
            }
            if visible {
                self.visible.insert(source);
            }
            let end = self.instances.len() as u32;
            if start != end {
                self.draws.push(Draw { batch: index, instances: start..end, source });
            }
        }
        self.saved.retain(|source, _| self.visible.contains(source));
        if self.instances.is_empty() {
            return;
        }
        // The scene already checked the budget for a larger record per instance. This buffer holds only the
        // moving subset, in one upload; batches with several moving instances remain instanced.
        let data = bytemuck::cast_slice(&self.instances);
        if self.buffer.as_ref().is_none_or(|b| b.size() < data.len() as u64) {
            self.buffer = Some(renderer.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("spark temporal models"),
                size: (data.len() as u64).next_power_of_two().min(renderer.device.limits().max_buffer_size),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &self.buffer {
            renderer.queue.write_buffer(buffer, 0, data);
        }
    }

    pub(crate) fn draw(&self, renderer: &Renderer, pass: &mut wgpu::RenderPass<'_>, frame: u64, pipeline: &wgpu::RenderPipeline) {
        let Some(buffer) = &self.buffer else { return };
        if self.draws.is_empty() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(2, buffer.slice(..));
        for draw in &self.draws {
            let batch = &renderer.batches[draw.batch];
            let Some(mesh) = &renderer.meshes[batch.mesh] else { continue };
            let Some((_, vertices)) = vertex_source(renderer, batch) else { continue };
            let previous = self.old_vertices(draw.source, frame, vertices.size()).unwrap_or(vertices);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_vertex_buffer(1, previous.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, draw.instances.clone());
        }
    }
}

fn vertex_source<'a>(renderer: &'a Renderer, batch: &Batch3) -> Option<(Source, &'a wgpu::Buffer)> {
    if let Some(id) = batch.skin {
        let draw = renderer.skinning.as_ref()?.draw(id)?;
        return Some((Source::Skin(id, draw.source), &draw.vertices));
    }
    let mesh = renderer.meshes.get(batch.mesh)?.as_ref()?;
    Some((Source::Mesh(renderer.mesh_uids[batch.mesh]), &mesh.vertices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consts::{COLOR_FORMAT, DATA_FORMAT, HDR_FORMAT};
    use crate::gpu_util::extent;
    use crate::ibl::half_to_f32;
    use crate::pass_graph::Resource;
    use crate::test_support::{gpu_guard, gpu_renderer};
    use spark_core::{Color, Mat4, Material, MeshData, MeshId, ModelData, Vec3, World};

    fn scene() -> (World, MeshId, ObjectId) {
        let mut world = World::new();
        world.render.postfx.taa = true;
        world.render.postfx.dither = false;
        world.render.shadows = false;
        world.render.msaa = 1;
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::ZERO;
        world.scene.camera.look_at(Vec3::NEG_Z);
        world.scene.camera.fov = 90.0;
        let mesh = world.add_mesh(MeshData::quad(2.0, 2.0));
        let id = world.spawn(mesh, Material::unlit(Color::WHITE));
        world.scene.get_mut(id).unwrap().transform.position.z = -4.0;
        (world, mesh, id)
    }

    fn map(renderer: &Renderer, buffer: &wgpu::Buffer) -> Vec<u8> {
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        renderer.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = slice.get_mapped_range().unwrap().to_vec();
        buffer.unmap();
        data
    }

    /// Sample the real velocity output, not the CPU's decision to draw a moving object.
    fn center_motion(renderer: &Renderer) -> [f32; 4] {
        let pass = renderer.graph.pass(renderer.graph.index_of("fx:taa:velocity").expect("velocity ran")).unwrap();
        let Resource::PostImage(slot) = pass.outputs[0] else { panic!("no velocity target") };
        let texture = &renderer.post_targets[slot]._texture;
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        let read = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let origin = wgpu::Origin3d { x: texture.width() / 2, y: texture.height() / 2, z: 0 };
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { origin, ..texture.as_image_copy() },
            wgpu::TexelCopyBufferInfo { buffer: &read, layout: Default::default() },
            extent((1, 1)),
        );
        renderer.queue.submit([encoder.finish()]);
        let data = map(renderer, &read);
        let half = |at: usize| half_to_f32(u16::from_le_bytes([data[at], data[at + 1]]));
        match texture.format() {
            HDR_FORMAT => [half(0), half(2), half(4), half(6)],
            DATA_FORMAT if data[2..4] == [255, 255] => [0.0; 4],
            DATA_FORMAT => {
                let decode = |byte: u8| {
                    let x = (f32::from(byte) - 128.0) / 127.0;
                    x * x.abs()
                };
                [decode(data[0]), decode(data[1]), half(2), 1.0]
            }
            other => panic!("velocity in a color target: {other:?}"),
        }
    }

    fn expect_motion(renderer: &Renderer, x: f32, y: f32) {
        let v = center_motion(renderer);
        // The 8-bit path rounds the square root to 1/127; near 0.06 the largest decoded error is 0.002.
        let eps = if renderer.scene_format == HDR_FORMAT { 0.0001 } else { 0.0021 };
        assert!((v[0] - x).abs() < eps && (v[1] - y).abs() < eps, "expected uv motion ({x}, {y}), got {v:?}");
        assert!((0.024..0.026).contains(&v[2]) && v[3] == 1.0, "missing reprojected surface: {v:?}");
    }

    #[test]
    fn camera_rigid_and_cpu_deformation_use_one_previous_frame_and_reset_on_cuts_and_resize() {
        let _guard = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        r.set_occlusion(false);
        r.set_gpu_culling(false);
        let (mut w, mesh, id) = scene();
        r.draw_timed(&w).unwrap();
        assert!(!r.taa.as_ref().unwrap().usable);
        // At z=-4 and a 90 degree vertical FOV one world unit is 1/8 of the viewport.
        w.time.frame += 1;
        w.scene.camera.position.x = 0.125;
        w.scene.get_mut(id).unwrap().transform.position.x = 0.375;
        r.draw_timed(&w).unwrap();
        expect_motion(&r, 0.03125, 0.0);
        w.time.frame += 1;
        w.scene.camera.position.x = 0.375;
        r.draw_timed(&w).unwrap();
        expect_motion(&r, -0.03125, 0.0);
        w.time.frame += 1;
        let mut vertices = w.assets.mesh(mesh).unwrap().vertices.clone();
        for v in &mut vertices {
            v.position[1] += 0.5;
        }
        w.assets.update_mesh_vertices(mesh, vertices);
        r.draw_timed(&w).unwrap();
        expect_motion(&r, 0.0, -0.0625);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        expect_motion(&r, 0.0, 0.0);
        assert!(w.assets.free_mesh(mesh));
        assert_eq!(w.add_mesh(MeshData::quad(2.0, 2.0)), mesh);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        assert_eq!(center_motion(&r)[3], 0.0, "a recycled mesh inherited a different shape's history");
        assert!(w.destroy_object(id));
        let next = w.spawn(mesh, Material::unlit(Color::WHITE));
        w.scene.get_mut(next).unwrap().transform.position = Vec3::new(0.375, 0.0, -4.0);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        assert_eq!(center_motion(&r)[3], 0.0, "a new object inherited the old object's history");
        w.time.frame += 1;
        w.scene.camera.position.x += 12.0;
        w.scene.get_mut(next).unwrap().transform.position.x += 12.0;
        r.draw_timed(&w).unwrap();
        assert!(!r.taa.as_ref().unwrap().usable);
        expect_motion(&r, 0.0, 0.0);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        assert!(r.taa.as_ref().unwrap().usable);
        // Same output and history resolution; only the jittered source and depth changed.
        w.render.scale = 0.75;
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        let h = r.taa.as_ref().unwrap();
        assert_eq!((h.size, h.scene_size, h.usable), ((64, 64), (48, 48), false));
        r.resize(80, 80);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        assert!(!r.taa.as_ref().unwrap().usable);

        // The editor samples the preceding submission even if this view's graph just changed.
        // Fence in the test only so the readback has a deterministic arrival frame.
        let target = r.capture.take().unwrap();
        let mut profiler = crate::ViewProfiler::default();
        for (i, taa) in [true, false, true].into_iter().enumerate() {
            w.time.frame += 1;
            w.render.postfx.taa = taa;
            let (_, sample) = r.render_profiled_to_view(&w, &target.view, COLOR_FORMAT, Some(&mut profiler)).unwrap();
            assert_eq!(sample.skipped, 0);
            let measured = r.pass_timings_supported() && i != 0;
            assert_eq!(sample.passes_ms.is_some(), measured);
            assert_eq!(sample.taa_velocity_ms.is_some(), measured && i == 1);
            if r.pass_timings_supported() {
                r.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
        }
        r.capture = Some(target);
    }

    #[test]
    fn skinned_motion_includes_model_and_camera_but_does_not_repeat_a_held_pose() {
        use spark_core::animation::GpuSkinJob;
        use spark_core::model::{Primitive, SkinWeights};

        let _guard = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        if !r.supports_gpu_skinning() {
            crate::test_support::unavailable("the adapter cannot skin a moving object");
            return;
        }
        r.set_occlusion(false);
        let (mut w, mesh, object) = scene();
        r.configure_skinning(&mut w);
        let n = w.assets.mesh(mesh).unwrap().vertices.len();
        let skin = SkinWeights { joints: vec![[0; 4]; n], weights: vec![[1.0, 0.0, 0.0, 0.0]; n] };
        let prim = Primitive { mesh, material: Material::unlit(Color::WHITE), skin: Some(skin), morph_targets: vec![], lod: vec![] };
        let model = w.assets.add_model(ModelData { meshes: vec![vec![prim]], ..Default::default() });
        w.animator.gpu_jobs.insert(object, GpuSkinJob { object, mesh, model, mesh_index: 0, primitive: 0, joints: vec![Mat4::IDENTITY] });
        r.draw_timed(&w).unwrap();
        w.time.frame += 1;
        w.scene.camera.position.x = 0.125;
        w.scene.get_mut(object).unwrap().transform.position.x = 0.375;
        w.animator.gpu_jobs.get_mut(&object).unwrap().joints[0] = Mat4::from_translation(Vec3::Y * 0.5);
        r.draw_timed(&w).unwrap();
        expect_motion(&r, 0.03125, -0.0625);
        r.screenshot(&w).unwrap();
        expect_motion(&r, 0.03125, -0.0625);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        expect_motion(&r, 0.0, 0.0);
        w.time.frame += 1;
        w.animator.gpu_jobs.get_mut(&object).unwrap().joints[0] = Mat4::IDENTITY;
        r.draw_timed(&w).unwrap();
        expect_motion(&r, 0.0, 0.0625);

        // A rejected frame has encoded the new pose, but its compute pass is never submitted.
        // Retrying that very pose must dispatch it again, not display the old ping-pong buffer.
        w.time.frame += 1;
        w.animator.gpu_jobs.get_mut(&object).unwrap().joints[0] = Mat4::from_translation(Vec3::Y * 2.0);
        let limit = r.instance_binding_limit;
        r.instance_binding_limit = crate::resources::INSTANCE_RECORD_BYTES - 1;
        assert!(r.draw_timed(&w).unwrap_err().starts_with(crate::resources::INSTANCE_BUDGET_CODE));
        r.instance_binding_limit = limit;
        let retry = r.screenshot(&w).unwrap();
        assert!(!r.taa.as_ref().unwrap().usable);
        assert!(retry.pixels[4 * (16 * 64 + 32)] > 240, "the retried pose did not reach the GPU");
    }

    fn bar() -> (World, ObjectId) {
        let (mut w, mesh, id) = scene();
        // A 1.125 px bar on a pixel boundary. The surface behind it is geometry, not sky.
        w.scene.get_mut(id).unwrap().transform.scale.x = 1.125 / 16.0;
        let wall = w.spawn(mesh, Material::unlit(Color::BLACK));
        let transform = &mut w.scene.get_mut(wall).unwrap().transform;
        transform.position.z = -8.0;
        transform.scale = Vec3::splat(10.0);
        (w, id)
    }

    fn pair(r: &mut Renderer, w: &World) -> [u8; 2] {
        let frame = r.screenshot(w).unwrap();
        [31, 32].map(|x| frame.pixels[4 * (32 * 64 + x)])
    }

    #[test]
    fn translucent_motion_rejects_both_the_new_and_vacated_pixels() {
        let _guard = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        r.set_occlusion(false);
        let (mut w, id) = bar();
        let obj = w.scene.get_mut(id).unwrap();
        obj.material = Material::unlit(Color::rgba(1.0, 1.0, 1.0, 0.5));
        obj.transform.position.x = 0.0625;
        let [left, right] = pair(&mut r, &w);
        assert!(left < 4 && right > 120, "unexpected initial coverage: {left} / {right}");
        let resolve = r.graph.pass(r.graph.index_of("fx:taa:resolve").unwrap()).unwrap();
        assert!(resolve.inputs.contains(&Resource::Transmission));
        assert_eq!(r.transmission.target().unwrap().texture.mip_level_count(), 1);
        assert!(r.taa.as_ref().unwrap().current.reactive.is_some());

        // Both pixels keep the velocity and depth of the stationary wall. Neighbourhood clipping
        // alone cannot tell the vacated pixel apart from a thin, stationary, jittered edge.
        w.time.frame += 1;
        w.scene.get_mut(id).unwrap().transform.position.x = -0.03125;
        let [left, right] = pair(&mut r, &w);
        assert!(left > 120 && right < 4, "moving alpha leaked: {left} / {right}");
        assert!(w.destroy_object(id));
        w.time.frame += 1;
        assert_eq!(pair(&mut r, &w), [0, 0]);
        let h = r.taa.as_ref().unwrap();
        assert!(r.transmission.target().is_none() && h.current.reactive.is_none() && h.previous.reactive.is_some());
        w.time.frame += 1;
        assert_eq!(pair(&mut r, &w), [0, 0]);
        assert!(r.taa.as_ref().unwrap().previous.reactive.is_none());
    }

    #[test]
    fn a_thin_static_bar_accumulates_coverage_but_a_moving_one_does_not_leave_a_trail() {
        let _guard = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        r.set_occlusion(false);

        let (mut w, _) = bar();
        for frame in 0..16 {
            w.time.frame = frame;
            let pixels = pair(&mut r, &w);
            if frame >= 8 {
                assert!(pixels.iter().all(|&red| red > 0), "lost coverage at frame {frame}: {pixels:?}");
            }
        }

        let (mut w, id) = bar();
        w.scene.get_mut(id).unwrap().transform.position.x = 0.0625;
        assert!(pair(&mut r, &w)[1] > 240);
        w.time.frame += 1;
        w.scene.get_mut(id).unwrap().transform.position.x = -0.03125;
        let [left, right] = pair(&mut r, &w);
        assert!(left > 240 && right < 4, "moving coverage leaked: {left} / {right}");
    }

    #[test]
    fn f12_reuses_immutable_history_and_a_disoccluded_edge_rejects_the_nearer_previous_depth() {
        use spark_core::{Align, Layer, Vec2, render::DebugView, shader::PostFxKind};

        let _guard = gpu_guard();
        let Some(mut r) = gpu_renderer(64, 64) else { return };
        r.set_occlusion(false);
        r.set_pass_timings(false);
        let (mut w, _, id) = scene();
        let center = 4 * (32 * 64 + 32);
        assert!(r.screenshot(&w).unwrap().pixels[center] > 240);
        w.time.frame += 1;
        // The left edge is now exactly at x=33 (9.25 pixels of motion plus -0.25 pixels of jitter).
        // Pixel 32 was white, and still has a white neighbour: a neighborhood clamp alone leaves a ghost.
        w.scene.get_mut(id).unwrap().transform.position.x = 1.15625;
        let pixels = double_post(&mut r, &w);
        assert!(r.taa.as_ref().unwrap().usable);
        assert!(pixels[center] < 4, "disoccluded pixel retained a bright trail: {}", pixels[center]);
        assert!(pixels[center + 4] > 160, "the current edge was not present");

        // Fallback must draw a translucent scene layer exactly once, even with two post encodes.
        w.canvas.set_output_size(64, 64);
        w.canvas.set_layer(Layer::Scene);
        w.canvas.rect(Vec2::ZERO, w.canvas.size() * 0.25, Color::rgba(1.0, 1.0, 1.0, 0.5), Align::TOP_LEFT);
        let fallback = |r: &mut Renderer, w: &mut World| {
            w.time.frame += 1;
            let pixels = double_post(r, w);
            let (_, plain, actual) = r.camera_history.unwrap();
            assert_eq!(actual, plain, "a missing resolve left the scene jittered");
            assert!(r.taa.is_none() && r.graph.index_of("scene_layer").is_some());
            assert!(!r.graph.names().iter().any(|name| name.starts_with("fx:taa:")));
            assert!(pixels[4 * (4 * 64 + 4)] > 100, "missing scene layer");
        };
        for stage in ["fx:taa:velocity", "fx:taa:resolve"] {
            r.set_pass_enabled(stage, false);
            fallback(&mut r, &mut w);
            r.set_pass_enabled(stage, true);
        }
        w.render.debug_view = DebugView::Albedo;
        fallback(&mut r, &mut w);
        w.render.debug_view = DebugView::Off;
        w.render.scale = 0.75;
        r.set_pass_enabled("fx:taa:sharpen", false);
        w.time.frame += 1;
        r.draw_timed(&w).unwrap();
        assert_eq!(r.taa.as_ref().unwrap().size, (48, 48));
        assert!(r.graph.index_of("fx:taa:resolve").is_some() && r.graph.index_of("fx:taa:sharpen").is_none());
        // Simulate a cached failure of a named velocity pipeline without raising an actual device error.
        for ((_, variant, _), pipeline) in &mut r.built_in_post[PostFxKind::Taa as usize].pipelines {
            if *variant != 0 {
                *pipeline = None;
            }
        }
        fallback(&mut r, &mut w);

        // A failed default surface cannot fall back like a post effect. A screenshot must not
        // report success with an empty buffer; the diagnostic must reach callers without a logger.
        assert!(!r.default_surface.pipelines.is_empty());
        for (key, pipeline) in &mut r.default_surface.pipelines {
            *pipeline = None;
            r.default_surface.errors.push((Some(*key), "backend shader compilation failed".into()));
        }
        w.time.frame += 1;
        let err = r.screenshot(&w).expect_err("a failed default surface must abort the draw");
        assert!(err.contains("default surface") && err.contains("backend shader compilation failed"), "{err}");
        assert!(r.camera_history.is_none());
    }

    fn double_post(r: &mut Renderer, w: &World) -> Vec<u8> {
        let capture = r.capture.take().unwrap();
        let mut encoder = r.device.create_command_encoder(&Default::default());
        r.draw_scene(&mut encoder, w, true).unwrap();
        r.draw_post(&mut encoder, &capture.view, COLOR_FORMAT, w);
        let first = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64 * 64 * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            capture.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &first,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: Some(64) },
            },
            extent((64, 64)),
        );
        // The real render_and_capture path draws twice into one encoder and submits only after the second draw.
        r.rewind_post_graph();
        r.draw_post(&mut encoder, &capture.view, COLOR_FORMAT, w);
        r.capture = Some(capture);
        let second = r.read_capture(encoder).unwrap();
        assert!(map(r, &first) == second.pixels, "F12 accumulated the displayed frame a second time");
        second.pixels
    }
}

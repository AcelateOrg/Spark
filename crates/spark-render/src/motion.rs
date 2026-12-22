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
    pub(crate) fn shift(&mut self, by: spark_core::Vec3) {
        for pose in self.previous.values_mut().chain(self.current.values_mut()) {
            for (at, by) in pose.model[3].iter_mut().zip(by.to_array()) {
                *at += by;
            }
        }
    }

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

pub(crate) fn vertex_source<'a>(renderer: &'a Renderer, batch: &Batch3) -> Option<(Source, &'a wgpu::Buffer)> {
    if let Some(id) = batch.skin {
        let draw = renderer.skinning.as_ref()?.draw(id)?;
        return Some((Source::Skin(id, draw.source), &draw.vertices));
    }
    let mesh = renderer.meshes.get(batch.mesh)?.as_ref()?;
    Some((Source::Mesh(renderer.mesh_uids[batch.mesh]), &mesh.vertices))
}

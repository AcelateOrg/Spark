//! Hair and fur for rays: a compute pass turns the strands of the frame (`crate::hair`) into ribbons in the buffer of the
//! rays' triangles. A coat gets fewer and wider strands than on the screen.

use std::hash::{Hash, Hasher};

use bytemuck::{Pod, Zeroable};
use spark_core::hair::Hair;
use spark_core::{ObjectId, World};

use super::scene::{SEEN, SEEN_HAIR, Scene, Shape, mask_of};
use crate::gpu_util::*;
use crate::renderer::Renderer;

/// Triangles of one coat, and of all coats made anew in one frame.
const MOST_TRIANGLES: u64 = 240_000;
const FRAME_TRIANGLES: u64 = 480_000;
/// Pieces a strand is made of at most.
const PIECES: u32 = 8;
/// A ribbon has some turn; seen from all sides it looks this much narrower than it is.
const NARROW: f32 = 1.57;
const GROUP: u32 = 64;

/// Matches `struct Coat` in shaders/raytrace_hair.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CoatUniform {
    color: [f32; 4],
    tip: [f32; 4],
    counts: [u32; 4],
    place: [u32; 4],
    width: [f32; 4],
}

pub(super) struct Coats {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

/// One coat in the scene of this frame.
pub(super) struct Coat {
    pub(super) id: ObjectId,
    pub(super) mask: u8,
    /// The light that comes through its strands.
    through: [f32; 3],
    /// How much of it is lost in a metre of hair (see `hair_through` in shaders/hair/color.wgsl).
    lost: f32,
}

impl Coats {
    fn new(device: &wgpu::Device) -> Self {
        let compute = wgpu::ShaderStages::COMPUTE;
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: compute,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = bind_group_layout(
            device,
            "spark ray hair",
            &[uniform_entry(0, false, size_of::<CoatUniform>() as u64, compute), storage(1, true), storage(2, true), storage(3, false)],
        );
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("spark ray hair"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spark ray hair"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            })),
            module: &wgsl(device, "spark ray hair", include_str!("../shaders/raytrace_hair.wgsl")),
            entry_point: Some("coat_mesh"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { layout, pipeline }
    }
}

/// How a coat is cut for rays: strands, points to a piece, pieces.
fn cut(total: u32, placed: u32, points: u32) -> (u32, u32, u32) {
    let step = (points - 1).div_ceil(PIECES).max(1);
    let pieces = (points - 1).div_ceil(step);
    let most = (MOST_TRIANGLES / u64::from(pieces * 2)) as u32;
    // Halves, so that the size stays while the camera comes nearer.
    let mut strands = total;
    while strands > 1 && strands > placed.min(most) {
        strands = strands.div_ceil(2);
    }
    (strands.min(placed), step, pieces)
}

impl Renderer {
    /// Brings the coats within `reach` up to date. Returns those that rays meet and the shapes to build; the last is whether
    /// all that throw shadows are there.
    pub(super) fn trace_coats(
        &self,
        scene: &mut Scene,
        encoder: &mut wgpu::CommandEncoder,
        world: &World,
        camera: &spark_core::Camera,
        all_now: bool,
    ) -> (Vec<Coat>, Vec<ObjectId>, bool) {
        let frame = world.time.frame;
        let (mut out, mut build, mut complete) = (Vec::new(), Vec::new(), true);
        // The longest waiting come first, near ones sooner.
        let mut wanted: Vec<(f32, ObjectId, &Hair, u8)> = Vec::new();
        for (id, hair) in world.hairs.iter().filter(|(_, h)| !h.is_empty()) {
            let index = hair.target.index() as usize;
            if self.world_visible.get(index) != Some(&true) {
                continue;
            }
            let Some(object) = world.scene.get(hair.target) else { continue };
            let mut mask = mask_of(world, camera, object.material.layers, hair.spec.cast_shadow);
            if mask & SEEN != 0 {
                mask = mask & !SEEN | SEEN_HAIR;
            }
            let distance = self.world_matrices[index].w_axis.truncate().distance(camera.position);
            if mask == 0 || distance > world.render.rt_distance + hair.groom.length {
                continue;
            }
            let waited = scene.coats.get(&id).map_or(1e9, |s| frame.saturating_sub(s.built) as f32);
            wanted.push((-waited / (1.0 + distance), id, hair, mask));
        }
        wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut left = FRAME_TRIANGLES;
        for (_, id, hair, mask) in wanted {
            let Some(strands) = self.hair.as_ref().and_then(|h| h.strands(id)) else {
                // Beyond the distance where the coat is drawn at all.
                continue;
            };
            let (count, step, pieces) = cut(strands.total, strands.placed, strands.points);
            if count == 0 {
                continue;
            }
            let spec = &hair.spec;
            let rgb = |c: spark_core::Color, w: f32| {
                let [r, g, b, _] = c.to_linear();
                [r, g, b, w]
            };
            let mut uniform = CoatUniform {
                color: rgb(spec.color, spec.color_variation.clamp(0.0, 1.0)),
                tip: rgb(spec.tip_color, spec.tip_width.clamp(0.0, 1.0)),
                counts: [count, strands.points, step, pieces],
                place: [0; 4],
                // As much hair as before in fewer strands.
                width: [spec.width * NARROW * (strands.total as f32 / count as f32).powf(0.9), 0.0, 0.0, 0.0],
            };
            let mut h = std::hash::DefaultHasher::new();
            strands.key.hash(&mut h);
            bytemuck::bytes_of(&uniform).hash(&mut h);
            let holds = (strands.version, h.finish(), None);
            let triangles = u64::from(count) * u64::from(pieces) * 2;
            let vertices = count * (pieces + 1) * 2;
            let shape = scene.coats.get_mut(&id).map(|s| {
                s.used = frame;
                &*s
            });
            let same =
                shape.is_some_and(|s| s.size.vertex_count == vertices && u64::from(s.size.index_count.unwrap_or(0)) == triangles * 3);
            if !same || shape.is_some_and(|s| s.holds != holds) {
                if left == 0 && !all_now {
                    // It keeps the pose it had.
                    if shape.is_none() {
                        complete &= !hair.spec.cast_shadow;
                        continue;
                    }
                } else if (same || self.coat_shape(scene, encoder, id, vertices, triangles as u32 * 3, frame))
                    && let Some(shape) = scene.coats.get_mut(&id)
                {
                    left = left.saturating_sub(triangles);
                    uniform.place = [(shape.at / 4) as u32, (shape.index_at / 4) as u32, 0, 0];
                    (shape.holds, shape.built) = (holds, frame);
                    self.coat_mesh(scene, encoder, &uniform, strands.points_buffer, strands.roots);
                    build.push(id);
                } else {
                    complete &= !hair.spec.cast_shadow;
                    continue;
                }
            }
            let [r, g, b, _] = spec.scatter_color.to_linear();
            let scatter = spec.scatter.max(0.0);
            let through = [r * scatter, g * scatter, b * scatter];
            out.push(Coat { id, mask, through, lost: 60.0 * spec.self_shadow.max(0.0) });
        }
        (out, build, complete)
    }

    /// Room for a coat of this size.
    fn coat_shape(
        &self,
        scene: &mut Scene,
        encoder: &mut wgpu::CommandEncoder,
        id: ObjectId,
        vertices: u32,
        indices: u32,
        frame: u64,
    ) -> bool {
        scene.drop_coat(id);
        let size = wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: vertices,
            index_format: Some(wgpu::IndexFormat::Uint32),
            index_count: Some(indices),
            flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
        };
        let Some(shape) = scene.make_shape(&self.device, encoder, size, true, frame) else { return false };
        scene.coats.insert(id, shape);
        true
    }

    fn coat_mesh(
        &self,
        scene: &mut Scene,
        encoder: &mut wgpu::CommandEncoder,
        uniform: &CoatUniform,
        points: &wgpu::Buffer,
        roots: &wgpu::Buffer,
    ) {
        use wgpu::util::DeviceExt;
        let coats = scene.coat_pass.get_or_insert_with(|| Coats::new(&self.device));
        let numbers = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("spark ray hair"),
            contents: bytemuck::bytes_of(uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry { binding, resource: buffer.as_entire_binding() }
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark ray hair"),
            layout: &coats.layout,
            entries: &[entry(0, &numbers), entry(1, points), entry(2, roots), entry(3, &scene.store.buffer)],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark ray hair"), timestamp_writes: None });
        pass.set_pipeline(&coats.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(uniform.counts[0].div_ceil(GROUP), 1, 1);
    }
}

/// The material rays see on a coat: its color is in the vertices.
pub(super) fn thing(shape: &Shape, coat: &Coat) -> super::scene::Thing {
    let [r, g, b] = coat.through;
    super::scene::Thing {
        color: [1.0; 4],
        glow: [r, g, b, 0.0],
        uv: [1.0, 1.0, 0.0, 0.0],
        surface: [0.0, 1.0, 0.0, coat.lost],
        info: [(shape.at / 4) as u32, (shape.index_at / 4) as u32, 0, super::scene::STRANDS],
    }
}

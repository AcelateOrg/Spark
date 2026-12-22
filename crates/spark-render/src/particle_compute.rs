//! Persistent particle simulation and billboard generation. The ordinary mesh owns the
//! vertex buffer; the compute pass writes it in place before the transparent scene pass.
//! The CPU never maps it, and two renderers of the same world cannot advance one another.

use std::collections::HashMap;

use spark_core::{
    Camera, MeshId, Vec3, Vertex, World,
    material::BlendMode,
    particles::{ComputeFrame, ComputeParticle},
};

use crate::{gpu_util::uniform_buffer, renderer::Renderer};

const SHADER: &str = include_str!("shaders/particle_compute.wgsl");
const GROUP: u32 = 64;

#[repr(C)]
#[derive(bytemuck::Pod, bytemuck::Zeroable, Clone, Copy)]
struct Frame {
    local_to_world: [[f32; 4]; 4],
    right_size: [f32; 4],
    up_size: [f32; 4],
    start: [f32; 4],
    finish: [f32; 4],
    gravity_dt: [f32; 4],
    controls: [f32; 4],
    draw: [u32; 4],
    colors: [[f32; 4]; 33],
    sizes: [[f32; 4]; 9],
}

// Match the storage and uniform strides in particle_compute.wgsl, including the exact
// packed mesh vertex layout. A format change must update both sides of the binding.
const _: () = assert!(size_of::<Vertex>() == 64 && size_of::<ComputeParticle>() == 48 && size_of::<Frame>() == 848);

struct Draw {
    vertices: wgpu::Buffer,
    state: wgpu::Buffer,
    births: wgpu::Buffer,
    ranks: wgpu::Buffer,
    uniform: wgpu::Buffer,
    spawn: wgpu::BindGroup,
    simulate: wgpu::BindGroup,
    revision: u64,
    sorted: bool,
    new_particles: u32,
    slots: u32,
}

impl Draw {
    fn new(device: &wgpu::Device, vertices: &wgpu::Buffer, pipelines: &ParticleCompute) -> Self {
        let capacity = vertices.size() / (4 * size_of::<Vertex>()) as u64;
        let storage = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: capacity * size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let state = storage("particle state", size_of::<ComputeParticle>() as u64);
        let births = storage("particle births", size_of::<ComputeParticle>() as u64);
        let ranks = storage("particle order", size_of::<u32>() as u64);
        let uniform = uniform_buffer(device, "particle frame", size_of::<Frame>() as u64);
        let spawn = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particle spawn"),
            layout: &pipelines.spawn.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: state.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: births.as_entire_binding() },
            ],
        });
        let simulate = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particle simulation"),
            layout: &pipelines.simulate.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: state.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: vertices.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: ranks.as_entire_binding() },
            ],
        });
        Self {
            vertices: vertices.clone(),
            state,
            births,
            ranks,
            uniform,
            spawn,
            simulate,
            revision: 0,
            sorted: false,
            new_particles: 0,
            slots: 0,
        }
    }

    fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        packet: &ComputeFrame,
        scratch: &mut Scratch,
    ) {
        let sorted = packet.spec.blend != BlendMode::Additive;
        let repeat = self.revision == packet.revision;
        let restore = !repeat && self.revision != packet.previous;
        let incoming = if repeat {
            &[][..]
        } else if restore {
            // Missed updates, a new mesh, another world, or device recovery. Include only live
            // slots, already at the current time, and invalidate every other slot before spawn.
            encoder.clear_buffer(&self.state, 0, None);
            scratch.recovery.clear();
            scratch.recovery.extend(packet.snapshot());
            &scratch.recovery[..]
        } else {
            &packet.births[..]
        };
        if !incoming.is_empty() {
            queue.write_buffer(&self.births, 0, bytemuck::cast_slice(incoming));
        }
        // Alpha ranks are compact, unlike persistent simulation slots. Clear the tail even
        // when switching back to additive, or a previous draw can leave a ghost quad.
        if self.revision == 0 || restore || sorted || self.sorted {
            encoder.clear_buffer(&self.vertices, 0, None);
        }
        if sorted {
            packet.alpha_order_in_view(camera, &mut scratch.depths, &mut scratch.ranks);
            queue.write_buffer(&self.ranks, 0, bytemuck::cast_slice(&scratch.ranks));
        }
        self.revision = packet.revision;
        self.sorted = sorted;
        self.new_particles = incoming.len() as u32;
        self.slots = packet.slots;
        let spec = &packet.spec;
        let [cols, rows] = spec.grid.map(|n| n.max(1) as f32);
        let [start, finish] = spec.color.map(|c| [c.r, c.g, c.b, c.a]);
        let curved = !spec.colors.is_empty() || !spec.size_curve.is_empty();
        let mut colors = [[0.0; 4]; 33];
        let mut sizes = [[1.0; 4]; 9];
        if curved {
            for (i, color) in colors.iter_mut().enumerate() {
                let k = i as f32 / 32.0;
                let c = spec.color_at(k);
                *color = [c.r, c.g, c.b, c.a];
                if !spec.size_curve.is_empty() {
                    sizes[i / 4][i % 4] = spec.size_curve.at(k);
                }
            }
        }
        let frame = Frame {
            local_to_world: packet.local_to_world.to_cols_array_2d(),
            right_size: camera.right().extend(spec.size[0]).to_array(),
            up_size: (camera.rotation * Vec3::Y).extend(spec.size[1]).to_array(),
            start,
            finish,
            gravity_dt: spec.gravity.extend(if repeat || restore { 0.0 } else { packet.dt }).to_array(),
            controls: [packet.keep, cols, rows, self.new_particles as f32],
            draw: [packet.slots, u32::from(sorted), u32::from(curved), 0],
            colors,
            sizes,
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&frame));
    }
}

#[derive(Default)]
struct Scratch {
    recovery: Vec<ComputeParticle>,
    depths: Vec<(u32, f32, u64)>,
    ranks: Vec<u32>,
}

pub(crate) struct ParticleCompute {
    spawn: wgpu::ComputePipeline,
    simulate: wgpu::ComputePipeline,
    draws: HashMap<MeshId, Draw>,
    scratch: Scratch,
}

impl ParticleCompute {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark particles"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self { spawn: pipeline("spawn"), simulate: pipeline("simulate"), draws: HashMap::new(), scratch: Scratch::default() }
    }

    fn dispatch(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.draws.is_empty() {
            return;
        }
        let mut pass =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("simulate particles"), timestamp_writes: None });
        pass.set_pipeline(&self.spawn);
        for draw in self.draws.values().filter(|d| d.new_particles != 0) {
            pass.set_bind_group(0, &draw.spawn, &[]);
            pass.dispatch_workgroups(draw.new_particles.div_ceil(GROUP), 1, 1);
        }
        pass.set_pipeline(&self.simulate);
        for draw in self.draws.values() {
            pass.set_bind_group(0, &draw.simulate, &[]);
            pass.dispatch_workgroups(draw.slots.div_ceil(GROUP), 1, 1);
        }
    }
}

fn supported(limits: &wgpu::Limits, bytes: u64, slots: u32) -> bool {
    limits.max_storage_buffers_per_shader_stage >= 4
        && limits.max_compute_workgroup_size_x >= GROUP
        && limits.max_compute_invocations_per_workgroup >= GROUP
        && limits.max_compute_workgroups_per_dimension >= slots.div_ceil(GROUP)
        && bytes <= limits.max_storage_buffer_binding_size.min(limits.max_buffer_size)
}

impl Renderer {
    /// Allocated compute storage and uniforms. The output mesh is counted by asset_memory_bytes.
    pub fn particle_memory_bytes(&self) -> u64 {
        self.particle_compute
            .iter()
            .flat_map(|p| p.draws.values())
            .map(|d| d.state.size() + d.births.size() + d.ranks.size() + d.uniform.size())
            .sum()
    }

    pub(crate) fn compute_particles(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World) {
        let mut packets = world.particles().compute_draws().peekable();
        if packets.peek().is_none() {
            if let Some(compute) = &mut self.particle_compute {
                compute.draws.clear();
            }
            return;
        }
        let limits = self.device.limits();
        if let Some(compute) = &mut self.particle_compute {
            for draw in compute.draws.values_mut() {
                draw.slots = 0;
            }
        }
        let camera = &world.scene.camera;
        for (mesh, packet) in packets {
            let Some(Some(gpu)) = self.meshes.get(mesh.0 as usize) else { continue };
            if !supported(&limits, gpu.vertices.size(), packet.slots) || gpu.vertex_count / 4 < packet.slots as usize {
                let quads = packet.cpu_vertices(camera, gpu.vertex_count / 4);
                self.queue.write_buffer(&gpu.vertices, 0, bytemuck::cast_slice(&quads));
                continue;
            }
            let compute = self.particle_compute.get_or_insert_with(|| ParticleCompute::new(&self.device));
            if compute.draws.get(&mesh).is_none_or(|d| d.vertices != gpu.vertices) {
                let draw = Draw::new(&self.device, &gpu.vertices, compute);
                compute.draws.insert(mesh, draw);
            }
            if let Some(draw) = compute.draws.get_mut(&mesh) {
                draw.prepare(&self.queue, encoder, camera, packet, &mut compute.scratch);
            }
        }
        if let Some(compute) = &mut self.particle_compute {
            compute.draws.retain(|_, d| d.slots != 0);
            compute.dispatch(encoder);
        }
    }
}

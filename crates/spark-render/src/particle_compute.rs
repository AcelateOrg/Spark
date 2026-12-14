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
}

// Match the storage and uniform strides in particle_compute.wgsl, including the exact
// packed mesh vertex layout. A format change must update both sides of the binding.
const _: () = assert!(size_of::<Vertex>() == 64 && size_of::<ComputeParticle>() == 48 && size_of::<Frame>() == 176);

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
        let spec = packet.spec;
        let [cols, rows] = spec.grid.map(|n| n.max(1) as f32);
        let [start, finish] = spec.color.map(|c| [c.r, c.g, c.b, c.a]);
        let frame = Frame {
            local_to_world: packet.local_to_world.to_cols_array_2d(),
            right_size: camera.right().extend(spec.size[0]).to_array(),
            up_size: (camera.rotation * Vec3::Y).extend(spec.size[1]).to_array(),
            start,
            finish,
            gravity_dt: spec.gravity.extend(if repeat || restore { 0.0 } else { packet.dt }).to_array(),
            controls: [packet.keep, cols, rows, self.new_particles as f32],
            draw: [packet.slots, u32::from(sorted), 0, 0],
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

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::{
        Color,
        particles::{self, EmitShape, ParticleSpec},
    };

    // Exercise the real render path, not a second implementation of the shader in Rust.
    // Reuse a single adapter for the reference run and keep the GPU stream contiguous:
    // interleaving two worlds would silently exercise only the recovery path.
    fn fountain(renderer: &mut Renderer, compute: bool) -> Vec<Vec<u8>> {
        let mut world = World::new();
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::new(0.0, 0.0, 4.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(4.0);
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let owner = world.spawn_empty();
        particles::attach(
            &mut world,
            owner,
            ParticleSpec {
                blend: BlendMode::Additive,
                rate: 38.0,
                max: 73,
                life: [0.19, 0.67],
                spin: [-2.0, 2.0],
                color: [Color::rgba(0.9, 0.3, 0.1, 0.8), Color::rgba(0.1, 0.7, 1.0, 0.3)],
                size: [0.42, 0.2],
                speed: [1.0, 3.0],
                gravity: Vec3::NEG_Y * 2.0,
                drag: 0.7,
                seed: 33,
                shape: EmitShape::Box { size: Vec3::new(2.2, 0.7, 0.8) },
                local: true,
                ..Default::default()
            },
        );
        assert!(particles::set_compute(&mut world, owner, compute));
        assert!(particles::burst(&mut world, owner, 69));
        let mut images = Vec::new();
        for (i, dt) in [0.04, 0.12, 0.085, 0.09, 0.11, 0.055].into_iter().enumerate() {
            if i == 1 || i == 3 {
                assert!(particles::burst(&mut world, owner, 17));
            }
            if i == 3 {
                world.scene[owner].transform.position.x = -0.5;
                world.scene[owner].emitter.as_mut().unwrap().blend = BlendMode::Alpha;
            }
            if i == 5 {
                world.destroy_object(owner);
            }
            particles::update(&mut world, dt);
            // Skip a simulation packet; the next render must restore it.
            if i == 2 {
                continue;
            }
            // Simulate device replacement: the new renderer has no simulation history.
            if i == 5 {
                renderer.particle_compute = None;
            }
            let image = renderer.screenshot(&world).unwrap();
            assert_eq!(renderer.particle_memory_bytes() > 0, compute);
            if compute && i == 1 {
                let again = renderer.screenshot(&world).unwrap();
                assert!(image.pixels == again.pixels, "a second view must not simulate twice");
            }
            images.push(image.pixels);
        }
        particles::update(&mut world, 1.0);
        renderer.screenshot(&world).unwrap();
        assert_eq!(renderer.particle_memory_bytes(), 0, "expired tails release their storage");
        images
    }

    #[test]
    fn off_axis_smoke_sorts_by_view_depth_through_growth_and_camera_changes() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(96, 96) else { return };
        let mut reference: Option<Vec<u8>> = None;
        for compute in [false, true] {
            let mut world = World::new();
            world.scene.background = Color::BLACK;
            world.scene.camera.position = Vec3::Z * 4.0;
            world.scene.camera.look_at(Vec3::ZERO);
            world.scene.camera.ortho = Some(4.0);
            world.render.shadows = false;
            world.render.msaa = 1;
            world.render.postfx.dither = false;
            let owner = world.spawn_empty();
            let white = world.assets.add_texture(spark_core::ImageData::solid(Color::WHITE));
            particles::attach(
                &mut world,
                owner,
                ParticleSpec {
                    rate: 0.0,
                    max: 20_000,
                    speed: [0.0; 2],
                    size: [1.5; 2],
                    texture: Some(white),
                    color: [Color::rgba(1.0, 0.0, 0.0, 0.85), Color::rgba(0.0, 0.0, 1.0, 0.85)],
                    ..Default::default()
                },
            );
            assert!(particles::set_compute(&mut world, owner, compute));
            // An old blue puff. Its centre is closer to the eye in Euclidean distance
            // than the red one, but its entire billboard is behind it in view space.
            world.scene[owner].transform.position = Vec3::new(-0.2, 0.0, 0.0);
            assert!(particles::burst(&mut world, owner, 1));
            particles::update(&mut world, 0.90);
            renderer.screenshot(&world).unwrap();
            let sparse = renderer.particle_memory_bytes();
            world.scene[owner].transform.position = Vec3::new(0.8, 0.0, 0.02);
            assert!(particles::burst(&mut world, owner, 1));
            // More smoke outside the frame forces the resident stream to outgrow its first mesh.
            world.scene[owner].transform.position.x = 8.0;
            assert!(particles::burst(&mut world, owner, 128));
            particles::update(&mut world, 0.0);
            for side in [1.0, -1.0] {
                world.scene.camera.position = Vec3::Z * (side * 4.0);
                world.scene.camera.look_at(Vec3::ZERO);
                if !compute {
                    particles::update(&mut world, 0.0);
                } else {
                    let (_, packet) = world.particles().compute_draws().next().unwrap();
                    let fallback = packet.cpu_vertices(&world.scene.camera, packet.slots as usize);
                    let blue = if side > 0.0 { fallback[0] } else { fallback[fallback.len() - 4] };
                    assert!(blue.normal[2] > blue.normal[0], "the fallback must preserve the same layer order");
                }
                let image = renderer.screenshot(&world).unwrap();
                // Sample the overlap at world x = 0.3 in both views, with no background in front.
                let at = (48 * 96 + if side > 0.0 { 55 } else { 41 }) * 4;
                let (red, blue) = (image.pixels[at], image.pixels[at + 2]);
                let (front, back) = if side > 0.0 { (red, blue) } else { (blue, red) };
                assert!(front > back.saturating_add(32), "compute={compute}, side={side}: red={red}, blue={blue}");
            }
            if compute && supported(&renderer.device.limits(), 256 * 4 * size_of::<Vertex>() as u64, 256) {
                let grown = renderer.particle_memory_bytes();
                let slot_bytes = 2 * size_of::<ComputeParticle>() + size_of::<u32>();
                let limit = (256 * slot_bytes + size_of::<Frame>()) as u64;
                assert!(sparse > 0 && sparse < grown && grown <= limit, "sparse={sparse}, grown={grown}");
            }
            // A single long-lived puff remains in the last slot after the peak disappears.
            // Render right on the resize tick: a stale slot or double step changes the image.
            world.scene[owner].emitter.as_mut().unwrap().life = [4.0; 2];
            world.scene[owner].transform.position = Vec3::ZERO;
            particles::update(&mut world, 0.0);
            assert!(particles::burst(&mut world, owner, 1));
            particles::update(&mut world, 1.0);
            renderer.screenshot(&world).unwrap();
            particles::update(&mut world, 1.0);
            let image = renderer.screenshot(&world).unwrap();
            assert!(image.pixels[(48 * 96 + 48) * 4] > 32);
            if compute {
                assert_eq!(renderer.particle_memory_bytes(), sparse);
                let cpu = reference.as_ref().unwrap();
                assert!(cpu.iter().zip(&image.pixels).all(|(&a, &b)| a.abs_diff(b) <= 1), "tail diverged from CPU");
                renderer.particle_compute = None;
                assert!(renderer.screenshot(&world).unwrap().pixels == image.pixels);
            } else {
                reference = Some(image.pixels);
            }
        }
    }

    #[test]
    fn compute_particles_match_the_cpu_after_redraw_and_recovery() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(96, 96) else { return };
        if !supported(&renderer.device.limits(), 73 * 4 * size_of::<Vertex>() as u64, 73) {
            crate::test_support::unavailable("the adapter cannot run compute particles");
            return;
        }
        let gpu = fountain(&mut renderer, true);
        let cpu = fountain(&mut renderer, false);
        for (frame, (a, b)) in gpu.iter().zip(&cpu).enumerate() {
            let (mut signal, mut error) = (0u64, 0u64);
            for (p, q) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
                for (&actual, &reference) in p[..3].iter().zip(&q[..3]) {
                    signal += u64::from(reference);
                    error += u64::from(actual.abs_diff(reference));
                }
            }
            // Relative to the effect, not the black background. Allow subpixel edge
            // differences from shader trigonometry and fused multiply-add operations.
            assert!(signal > 10_000 && error * 50 < signal, "frame {frame}: {error} / {signal} RGB error");
        }
    }
}

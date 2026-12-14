//! GPU skinning: one joint palette and one deformed vertex buffer per drawn instance.
//!
//! A palette belongs to a draw, never to a mesh: two instances of one model pose the same mesh
//! differently, so they must keep their own bones and their own skinned vertices. The frame's
//! palettes are packed into one storage buffer and every draw reads its own slice of it, which means
//! the whole frame is skinned by one compute pass.
use crate::renderer::Renderer;
use crate::resources::Batch3;
use spark_core::{Mat4, MeshId, ObjectId, Vertex, World};
use std::collections::{BTreeMap, HashMap, HashSet};
use wgpu::util::DeviceExt;

const SHADER: &str = r#"
override vertex_words: u32;
struct Influence { joints: vec4<u32>, weights: vec4<f32> };
@group(0) @binding(0) var<storage, read> source: array<f32>;
@group(0) @binding(1) var<storage, read> influences: array<Influence>;
// This draw's palette: a slice of the frame's joint buffer, so its bone indices stay its own.
@group(0) @binding(2) var<storage, read> bones: array<mat4x4<f32>>;
@group(0) @binding(3) var<storage, read_write> output: array<f32>;
fn unit_or(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    if dot(v, v) > 1e-20 { return normalize(v); }
    return fallback;
}
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if i >= arrayLength(&influences) { return; }
    let k = i * vertex_words;
    let inf = influences[i];
    var m = mat4x4<f32>();
    for (var j = 0u; j < 4u; j++) {
        if inf.weights[j] > 0.0 {
            var bone = mat4x4<f32>(vec4<f32>(1,0,0,0), vec4<f32>(0,1,0,0), vec4<f32>(0,0,1,0), vec4<f32>(0,0,0,1));
            if inf.joints[j] < arrayLength(&bones) { bone = bones[inf.joints[j]]; }
            m += bone * inf.weights[j];
        }
    }
    let p = (m * vec4<f32>(source[k], source[k+1u], source[k+2u], 1)).xyz;
    let x = m[0].xyz; let y = m[1].xyz; let z = m[2].xyz;
    let c = mat3x3<f32>(cross(y,z), cross(z,x), cross(x,y));
    let sign_flip = select(1.0, -1.0, dot(cross(x,y),z) < 0.0);
    let n = unit_or(sign_flip * c * vec3<f32>(source[k+3u], source[k+4u], source[k+5u]), vec3<f32>(0,1,0));
    let t = unit_or((m * vec4<f32>(source[k+8u], source[k+9u], source[k+10u], 0)).xyz, vec3<f32>(0));
    output[k]=p.x; output[k+1u]=p.y; output[k+2u]=p.z;
    output[k+3u]=n.x; output[k+4u]=n.y; output[k+5u]=n.z;
    output[k+6u]=source[k+6u]; output[k+7u]=source[k+7u];
    output[k+8u]=t.x; output[k+9u]=t.y; output[k+10u]=t.z; output[k+11u]=source[k+11u];
    // The linear vertex color is not transformed by the joint palette.
    for (var word = 12u; word < vertex_words; word++) { output[k+word] = source[k+word]; }
}
"#;

/// Bytes of one joint matrix inside the palette (`array<mat4x4<f32>>`).
const JOINT_BYTES: u64 = 64;
/// Palette slices start every four joints: 256 bytes, the storage-buffer offset alignment of every backend.
const PALETTE_ALIGN_JOINTS: u32 = 4;
/// Vertices one workgroup deforms: the shader's `@workgroup_size`.
const SKIN_WORKGROUP: u32 = 64;
/// One layout for the rest mesh, the storage buffer and the draw's vertex buffer.
const VERTEX_BYTES: u64 = size_of::<Vertex>() as u64;
const VERTEX_WORDS: usize = size_of::<Vertex>() / size_of::<f32>();
const _: () = assert!(std::mem::offset_of!(Vertex, color) == 12 * size_of::<f32>());
/// First value of a pose hash (FNV-1a).
const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Hash of a palette: two poses that did not move hash the same, so their upload and dispatch are skipped.
fn pose_hash(joints: &[Mat4]) -> u64 {
    hash_bytes(HASH_SEED, bytemuck::cast_slice(joints))
}

/// Where the joint matrices of one drawn instance live in the frame's palette buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaletteSlice {
    /// Index of the first joint matrix.
    pub(crate) first: u32,
    /// Joint matrices in the slice.
    pub(crate) len: u32,
}

impl PaletteSlice {
    /// Bytes this slice covers in the palette buffer.
    pub(crate) fn bytes(&self) -> std::ops::Range<u64> {
        let start = u64::from(self.first) * JOINT_BYTES;
        start..start + u64::from(self.len) * JOINT_BYTES
    }
}

/// The joint palettes of every skinned draw of one frame, packed into one buffer image.
///
/// Pure CPU work, so the layout is testable without a device: each draw keeps a slice of its own even
/// when another draw poses the same mesh, and slices stay where they were while the draw set and the
/// poses do not change.
#[derive(Default, Debug)]
pub(crate) struct PalettePlan {
    joints: Vec<Mat4>,
    slices: BTreeMap<ObjectId, PaletteSlice>,
}

impl PalettePlan {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Appends one draw's joint matrices and returns the slice they were packed into.
    pub(crate) fn push(&mut self, draw: ObjectId, joints: &[Mat4]) -> PaletteSlice {
        let aligned = (self.joints.len() as u32).div_ceil(PALETTE_ALIGN_JOINTS) * PALETTE_ALIGN_JOINTS;
        // Padding joints read as identity: a malformed influence can never pick up another draw's bone.
        self.joints.resize(aligned as usize, Mat4::IDENTITY);
        self.joints.extend_from_slice(joints);
        let slice = PaletteSlice { first: aligned, len: joints.len() as u32 };
        self.slices.insert(draw, slice);
        slice
    }

    /// The palette of one draw.
    pub(crate) fn slice(&self, draw: ObjectId) -> Option<PaletteSlice> {
        self.slices.get(&draw).copied()
    }

    /// Every palette, back to back.
    pub(crate) fn joints(&self) -> &[Mat4] {
        &self.joints
    }

    /// Identity of the whole pack (poses and layout): an equal value means the palette buffer is current.
    pub(crate) fn state(&self) -> u64 {
        let mut hash = pose_hash(&self.joints);
        for (draw, slice) in &self.slices {
            hash = hash_bytes(hash ^ draw.to_bits(), &slice.first.to_le_bytes());
            hash = hash_bytes(hash, &slice.len.to_le_bytes());
        }
        hash
    }
}

/// The frame's joint palettes: every draw gets a slice, and one upload covers all of them.
struct PaletteBuffer {
    buffer: wgpu::Buffer,
    /// Joint matrices it holds.
    joints: usize,
}

/// Skinning inputs of one mesh: its rest-pose vertices and the per-vertex bone influences.
struct SkinMesh {
    source_uid: u64,
    /// `Assets::mesh_version` of the uploaded source: an edited mesh gets new buffers.
    version: u64,
    vertices: usize,
    source: wgpu::Buffer,
    influences: wgpu::Buffer,
}

/// One drawn instance of a skinned mesh.
pub(crate) struct SkinDraw {
    /// The deformed vertices of this instance; the draw binds them instead of the mesh's own buffer.
    pub(crate) vertices: wgpu::Buffer,
    vertex_count: usize,
    /// Pose the buffer above already holds (`None` = it holds nothing yet).
    pose: Option<u64>,
    /// The source mesh and its version the pose above was computed from.
    pub(crate) source: (u64, u64),
}

pub(crate) struct Skinning {
    pipeline: wgpu::ComputePipeline,
    meshes: HashMap<MeshId, SkinMesh>,
    draws: HashMap<ObjectId, SkinDraw>,
    palette: Option<PaletteBuffer>,
    /// [`PalettePlan::state`] of what the palette buffer holds.
    uploaded: u64,
    generation: u64,
}

impl Skinning {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark skinning"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("spark skinning"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("vertex_words", VERTEX_WORDS as f64)],
                ..Default::default()
            },
            cache: None,
        });
        Self { pipeline, meshes: HashMap::new(), draws: HashMap::new(), palette: None, uploaded: 0, generation: 0 }
    }

    /// The deformed vertices of one drawn instance, when it is skinned this frame.
    pub(crate) fn draw(&self, object: ObjectId) -> Option<&SkinDraw> {
        self.draws.get(&object)
    }
}

impl Renderer {
    /// True when this device has the compute/storage limits required by the skinning pass.
    pub fn supports_gpu_skinning(&self) -> bool {
        let l = self.device.limits();
        l.max_storage_buffers_per_shader_stage >= 4 && l.max_compute_workgroup_size_x >= 64 && l.max_compute_invocations_per_workgroup >= 64
    }

    /// Selects GPU skinning for a world when this renderer supports it; otherwise CPU skinning remains active.
    /// Call again after [`Self::recover`] to preserve held poses on a less capable replacement device.
    pub fn configure_skinning(&self, world: &mut World) {
        let limits = self.device.limits();
        spark_core::animation::configure_gpu_skinning(
            world,
            self.supports_gpu_skinning(),
            limits.max_storage_buffer_binding_size.min(limits.max_buffer_size),
            limits.max_compute_workgroups_per_dimension,
        );
    }

    /// Deforms every skinned instance of this frame.
    ///
    /// The palettes of all draws are packed into one buffer and uploaded once, then one compute pass
    /// dispatches every draw whose pose changed. A draw whose pose did not change keeps the deformed
    /// vertices from the frame before, so a held pose costs nothing.
    pub(crate) fn skin_models(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World, before_probes: bool) {
        if !world.gpu_skinning() || !self.supports_gpu_skinning() {
            if let Some(skinning) = self.skinning.as_mut() {
                skinning.draws.clear();
            }
            return;
        }
        let skinning = self.skinning.get_or_insert_with(|| Skinning::new(&self.device));
        if skinning.generation != world.assets.generation() {
            // Reloaded assets are new meshes: the deformed copies no longer match them.
            skinning.meshes.clear();
            skinning.draws.clear();
            skinning.generation = world.assets.generation();
        }
        let max = self.device.limits().max_storage_buffer_binding_size;

        // 1. Pack one palette per draw and upload the inputs of every mesh that skins.
        let mut plan = PalettePlan::new();
        let mut draws: Vec<(ObjectId, MeshId, usize)> = Vec::new();
        for job in world.animator().gpu_jobs() {
            let Some(prim) = world.assets.model(job.model).and_then(|m| m.meshes.get(job.mesh_index)).and_then(|m| m.get(job.primitive))
            else {
                continue;
            };
            let (Some(mesh), Some(weights)) = (world.assets.mesh(prim.mesh), prim.skin.as_ref()) else {
                continue;
            };
            let count = mesh.vertices.len();
            if count == 0 || job.joints.is_empty() || weights.joints.len() < count || weights.weights.len() < count {
                continue;
            }
            if (job.joints.len() as u64) * JOINT_BYTES > max || (count as u64) * VERTEX_BYTES > max {
                continue;
            }
            let uid = world.assets.mesh_uid(prim.mesh);
            let version = world.assets.mesh_version(prim.mesh);
            if skinning.meshes.get(&prim.mesh).is_none_or(|m| m.source_uid != uid || m.version != version || m.vertices != count) {
                let mut packed = Vec::<u32>::with_capacity(count * 8);
                for (j, w) in weights.joints.iter().take(count).zip(weights.weights.iter().take(count)) {
                    packed.extend(j.iter().map(|&v| u32::from(v)));
                    packed.extend(w.iter().map(|v| v.to_bits()));
                }
                let create = |label, data: &[u8], usage| {
                    self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: data, usage })
                };
                let storage = wgpu::BufferUsages::STORAGE;
                skinning.meshes.insert(
                    prim.mesh,
                    SkinMesh {
                        source_uid: uid,
                        version,
                        vertices: count,
                        source: create("skin source", bytemuck::cast_slice(&mesh.vertices), storage),
                        influences: create("skin influences", bytemuck::cast_slice(&packed), storage),
                    },
                );
            }
            plan.push(job.object, &job.joints);
            draws.push((job.object, prim.mesh, count));
        }

        // 2. One palette buffer for the whole frame, uploaded only when a pose or the layout changed.
        if !plan.joints().is_empty() {
            let needed = plan.joints().len();
            let grown = skinning.palette.as_ref().is_none_or(|p| p.joints < needed);
            if grown {
                let joints = needed.next_power_of_two().max(64);
                skinning.palette = Some(PaletteBuffer {
                    buffer: self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("spark skin palettes"),
                        size: joints as u64 * JOINT_BYTES,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
                    joints,
                });
            }
            let state = plan.state();
            if (grown || skinning.uploaded != state)
                && let Some(palette) = skinning.palette.as_ref()
            {
                self.queue.write_buffer(&palette.buffer, 0, bytemuck::cast_slice(plan.joints()));
                skinning.uploaded = state;
            }
        }

        // 3. One compute pass for every draw whose pose moved. The jobs are collected first: a `ComputePass` borrows
        // the encoder for its whole life, so it cannot be created inside a loop that still needs the encoder.
        let mut alive = HashSet::new();
        let mut jobs: Vec<(wgpu::BindGroup, u32)> = Vec::new();
        if let Some(palette) = skinning.palette.as_ref() {
            for &(object, source, count) in &draws {
                let (Some(slice), Some(inputs)) = (plan.slice(object), skinning.meshes.get(&source)) else { continue };
                alive.insert(object);
                if skinning.draws.get(&object).is_none_or(|d| d.vertex_count != count) {
                    skinning.draws.insert(
                        object,
                        SkinDraw {
                            vertices: self.device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("spark skinned vertices"),
                                size: count as u64 * VERTEX_BYTES,
                                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
                                mapped_at_creation: false,
                            }),
                            vertex_count: count,
                            pose: None,
                            source: (0, 0),
                        },
                    );
                }
                let Some(draw) = skinning.draws.get_mut(&object) else { continue };
                let pose = pose_hash(&plan.joints()[slice.first as usize..][..slice.len as usize]);
                let source = (inputs.source_uid, inputs.version);
                if draw.pose == Some(pose) && draw.source == source {
                    continue;
                }
                if draw.pose.is_some()
                    && draw.source == source
                    && let Some(h) = &mut self.taa
                {
                    let key = crate::motion::Source::Skin(object, source);
                    h.motion.before_write(&self.device, key, &mut draw.vertices, world.time.frame);
                }
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("skin inputs"),
                    layout: &skinning.pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: inputs.source.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: inputs.influences.as_entire_binding() },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &palette.buffer,
                                offset: slice.bytes().start,
                                size: wgpu::BufferSize::new(slice.bytes().end - slice.bytes().start),
                            }),
                        },
                        wgpu::BindGroupEntry { binding: 3, resource: draw.vertices.as_entire_binding() },
                    ],
                });
                jobs.push((group, (count as u32).div_ceil(SKIN_WORKGROUP)));
                draw.pose = Some(pose);
                draw.source = source;
            }
        }
        if !jobs.is_empty() {
            // Probe faces have their own submissions, before the main command buffer. On those frames the new pose
            // must reach the queue first, or a one-shot capture sees an empty vertex buffer and never corrects it.
            let mut early = before_probes
                .then(|| self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark skin before probes") }));
            let mut pass = early
                .as_mut()
                .unwrap_or(encoder)
                .begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("skin models"), timestamp_writes: None });
            pass.set_pipeline(&skinning.pipeline);
            for (group, groups) in &jobs {
                pass.set_bind_group(0, group, &[]);
                pass.dispatch_workgroups(*groups, 1, 1);
            }
            drop(pass);
            if let Some(early) = early {
                self.queue.submit([early.finish()]);
            }
        }
        skinning.draws.retain(|id, _| alive.contains(id));
    }

    /// The vertex buffer a batch draws: the deformed copy of a skinned instance, else the mesh's own.
    pub(crate) fn batch_vertices(&self, batch: &Batch3) -> wgpu::BufferSlice<'_> {
        let deformed = batch.skin.and_then(|id| self.skinning.as_ref()?.draw(id));
        match deformed {
            Some(draw) => draw.vertices.slice(..),
            None => self.meshes[batch.mesh].as_ref().expect("uploaded mesh").vertices.slice(..),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::Vec3;

    /// Two instances of one mesh: each keeps its own palette, so both poses reach the shader.
    /// Before the fix a palette belonged to a `MeshId`, and the last instance to pose it won.
    #[test]
    fn two_instances_of_one_mesh_keep_their_own_palette() {
        let walker = ObjectId::from_bits(0x0000_0001_0000_0001);
        let runner = ObjectId::from_bits(0x0000_0001_0000_0002);
        let walk = Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0));
        let run = Mat4::from_translation(Vec3::new(-2.0, 3.0, 0.0));
        let mut plan = PalettePlan::new();
        let a = plan.push(walker, &[walk, Mat4::IDENTITY]);
        let b = plan.push(runner, &[run, Mat4::IDENTITY]);
        assert_ne!(a.first, b.first, "the second instance overwrote the first instance's palette");
        let packed = plan.joints();
        let slice = |s: PaletteSlice| packed[s.first as usize..s.first as usize + s.len as usize].to_vec();
        assert_eq!(slice(a), vec![walk, Mat4::IDENTITY]);
        assert_eq!(slice(b), vec![run, Mat4::IDENTITY]);
        assert_eq!(plan.slice(walker), Some(a));
        assert_eq!(plan.slice(runner), Some(b));
    }

    /// Every slice a dispatch binds starts on a storage-buffer offset boundary, and the padding between
    /// two palettes is identity so no influence can pick up another draw's bone.
    #[test]
    fn palette_slices_start_on_a_storage_buffer_boundary() {
        let mut plan = PalettePlan::new();
        let walk = Mat4::from_translation(Vec3::X);
        let a = plan.push(ObjectId::from_bits(1), &[walk, Mat4::IDENTITY, Mat4::IDENTITY]);
        assert_eq!((a.first, a.len), (0, 3));
        assert_eq!(a.bytes().start % 256, 0);
        assert_eq!(a.bytes().end - a.bytes().start, 3 * JOINT_BYTES);
        let b = plan.push(ObjectId::from_bits(2), &[Mat4::from_translation(Vec3::Y)]);
        assert_eq!((b.first, b.len), (4, 1));
        assert_eq!(b.bytes().start % 256, 0);
        assert_eq!(plan.joints()[3], Mat4::IDENTITY, "the pad after a palette is not identity");
        assert_eq!(plan.joints()[b.first as usize], Mat4::from_translation(Vec3::Y));
    }

    /// An unchanged pose is not uploaded or dispatched again; a moved bone is.
    #[test]
    fn a_held_pose_is_not_uploaded_again() {
        let walker = ObjectId::from_bits(7);
        let still = [Mat4::from_translation(Vec3::X)];
        let mut first = PalettePlan::new();
        first.push(walker, &still);
        let mut again = PalettePlan::new();
        again.push(walker, &still);
        assert_eq!(first.state(), again.state(), "a held pose must not upload");
        let mut moved = PalettePlan::new();
        moved.push(walker, &[Mat4::from_translation(Vec3::Y)]);
        assert_ne!(first.state(), moved.state(), "a moved bone must upload");
    }

    #[test]
    fn skinned_gltf_vertex_colors_reach_the_screen_before_mask_and_blend() {
        use spark_core::{Color, ImageData, animation, material::BlendMode, model_import};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(64, 64) else { return };
        if !renderer.supports_gpu_skinning() {
            crate::test_support::unavailable("the adapter does not support GPU skinning");
            return;
        }

        // Re-import a one-bone model with a red and alpha gradient. Its one-unit
        // width maps to the whole frame; the two sample points lie inside the triangle.
        let mut world = World::default();
        world.assets.root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();
        let path = world.assets.resolve("painted-mesh.gltf").unwrap();
        // Interleaved float3 position, normalised RGBA8, four joint IDs and four weights.
        let source: &[u8] = br#"{
            "asset":{"version":"2.0"},
            "extensionsUsed":["KHR_materials_unlit"],
            "buffers":[{"byteLength":72,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAID/AAAAAAD/AAAAAACAPwAAAAAAAAAA/4D//wAAAAD/AAAAAAAAPwAAgD8AAAAAgID/gAAAAAD/AAAA"}],
            "bufferViews":[{"buffer":0,"byteLength":72,"byteStride":24,"target":34962}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0],"byteOffset":0},{"bufferView":0,"componentType":5121,"normalized":true,"count":3,"type":"VEC4","byteOffset":12},{"bufferView":0,"componentType":5121,"count":3,"type":"VEC4","byteOffset":16},{"bufferView":0,"componentType":5121,"normalized":true,"count":3,"type":"VEC4","byteOffset":20}],
            "materials":[{"extensions":{"KHR_materials_unlit":{}},"pbrMetallicRoughness":{"baseColorFactor":[0.5,1,0.25,1]},"alphaMode":"MASK","alphaCutoff":0.5}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"COLOR_0":1,"JOINTS_0":2,"WEIGHTS_0":3},"material":0}]}],
            "skins":[{"joints":[1]}],
            "nodes":[{"name":"Painted","mesh":0,"skin":0},{"name":"Joint"}],
            "scene":0,
            "scenes":[{"nodes":[0,1]}]
        }"#;
        let cache = model_import::compile(&path, source, None).unwrap();
        let staged = model_import::decode(&path, spark_core::vfs::modified(&path), source, &cache).unwrap();
        let model = world.assets.insert_prepared_model("painted-mesh.gltf", staged).unwrap();
        renderer.configure_skinning(&mut world);
        animation::spawn_model(&mut world, model, None).unwrap();
        animation::update(&mut world, 1.0 / 60.0);
        let id = world.scene.find("Painted").unwrap();
        assert!(world.animator().gpu_job(id).is_some());
        let texture = world.assets.add_texture(ImageData::new(1, 1, vec![255, 188, 128, 255]));
        world.scene[id].material.texture = Some(texture);
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::new(0.5, 0.5, 2.0);
        world.scene.camera.look_at(Vec3::new(0.5, 0.5, 0.0));
        world.scene.camera.ortho = Some(1.0);
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;

        // Right: linear (0.696, 0.502, 1) * (0.5, 1, 0.25) * sRGB(255, 188, 128).
        // Left: interpolated alpha < 0.5, so MASK must leave the background visible.
        let masked = renderer.screenshot(&world).unwrap();
        let right = masked.pixel(44, 32);
        assert!(right[0].abs_diff(159) <= 3 && right[1].abs_diff(138) <= 3 && right[2].abs_diff(66) <= 3, "{right:?}");
        assert_eq!(&masked.pixel(20, 32)[..3], &[0, 0, 0]);
        animation::configure_gpu_skinning(&mut world, false, 0, 0);
        assert!(world.animator().gpu_job(id).is_none());
        let cpu = renderer.screenshot(&world).unwrap();
        for x in [20, 44] {
            assert_eq!(cpu.pixel(x, 32), masked.pixel(x, 32), "CPU and GPU poses disagree");
        }

        world.scene[id].material.alpha_cutoff = 0.0;
        let opaque = renderer.screenshot(&world).unwrap();
        assert!(opaque.pixel(20, 32)[1].abs_diff(138) <= 3);
        world.scene[id].material.blend = BlendMode::Alpha;
        let blended = renderer.screenshot(&world).unwrap();
        let (left, right) = (blended.pixel(20, 32)[1], blended.pixel(44, 32)[1]);
        assert!(left.abs_diff(80) <= 3 && right.abs_diff(116) <= 3, "green: {left} / {right}");
    }

    /// One translated joint. UV0 samples transparent black. The RGB and roughness
    /// maps share a 2x2 image but sample its top-right and bottom-left texels.
    #[test]
    fn skinned_sheen_keeps_its_bind_pose_uvs_on_gpu_cpu_and_recycled_meshes() {
        use spark_core::{Color, ImageData, animation, model_import};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(64, 64) else { return };
        if !renderer.supports_gpu_skinning() {
            crate::test_support::unavailable("the adapter does not support GPU skinning");
            return;
        }
        let mut world = World::default();
        world.assets.root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();
        let path = world.assets.resolve("cloth.gltf").unwrap();
        // Float3 position, joints (4x u8), normalized weights (4x u8), three float2 UV sets.
        let source: &[u8] = br#"{
            "asset":{"version":"2.0"},
            "extensionsUsed":["KHR_materials_sheen"],"extensionsRequired":["KHR_materials_sheen"],
            "buffers":[{"byteLength":132,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAP8AAAAAAIA+AACAPgAAQD8AAIA+AACAPgAAQD8AAIA/AAAAAAAAAAAAAAAA/wAAAAAAgD4AAIA+AABAPwAAgD4AAIA+AABAPwAAAD8AAIA/AAAAAAAAAAD/AAAAAACAPgAAgD4AAEA/AACAPgAAgD4AAEA/"}],
            "bufferViews":[{"buffer":0,"byteLength":132,"byteStride":44,"target":34962}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                {"bufferView":0,"componentType":5121,"count":3,"type":"VEC4","byteOffset":12},
                {"bufferView":0,"componentType":5121,"normalized":true,"count":3,"type":"VEC4","byteOffset":16},
                {"bufferView":0,"componentType":5126,"count":3,"type":"VEC2","byteOffset":20},
                {"bufferView":0,"componentType":5126,"count":3,"type":"VEC2","byteOffset":28},
                {"bufferView":0,"componentType":5126,"count":3,"type":"VEC2","byteOffset":36}],
            "images":[{"uri":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAE0lEQVR4nGNgAIL/DQ4MYBpEAAAawAK/MW6J7wAAAABJRU5ErkJggg=="}],
            "textures":[{"source":0}],
            "materials":[{"pbrMetallicRoughness":{"baseColorFactor":[0,0,0,1],"metallicFactor":0,"roughnessFactor":0.8},
                "extensions":{"KHR_materials_sheen":{"sheenColorFactor":[1,1,1],"sheenRoughnessFactor":1,
                    "sheenColorTexture":{"index":0,"texCoord":1},"sheenRoughnessTexture":{"index":0,"texCoord":2}}}}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2,"TEXCOORD_0":3,"TEXCOORD_1":4,"TEXCOORD_2":5},"material":0}]}],
            "skins":[{"joints":[1]}],
            "nodes":[{"name":"Scarf","mesh":0,"skin":0},{"name":"Joint","translation":[0.125,0,0]}],
            "scene":0,"scenes":[{"nodes":[0,1]}]
        }"#;
        let cache = model_import::compile(&path, source, None).unwrap();
        assert_eq!(&cache[..8], b"SPKMDL04");
        assert!(model_import::decode(&path, None, source, &cache).is_none());
        let cooked = model_import::decode_with_streams(&path, spark_core::vfs::modified(&path), source, &cache).unwrap();
        let model = world.assets.insert_prepared_model_with_streams("cloth.gltf", cooked).unwrap();
        let original = world.assets.model(model).unwrap().meshes[0][0].mesh;
        renderer.configure_skinning(&mut world);
        let root = animation::spawn_model(&mut world, model, None).unwrap();
        animation::update(&mut world, 1.0 / 60.0);
        let id = world.scene.find("Scarf").unwrap();
        let private = world.scene[id].mesh.unwrap();
        assert_ne!(original, private);
        assert!(world.animator().gpu_job(id).is_some());
        assert_eq!(world.assets.mesh_sheen_uvs(private).unwrap(), &[[0.75, 0.25, 0.25, 0.75]; 3]);
        world.scene.camera.position = Vec3::new(0.5, 0.5, 2.0);
        world.scene.camera.look_at(Vec3::new(0.5, 0.5, 0.0));
        world.scene.camera.ortho = Some(1.25);
        world.scene.sun.direction = Vec3::new(-1.0, -0.2, -0.25).normalize();
        world.scene.sun.intensity = 3.0;
        world.scene.ambient = Color::WHITE;
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let gpu = renderer.screenshot(&world).unwrap().pixels;
        animation::configure_gpu_skinning(&mut world, false, 0, 0);
        assert!(world.animator().gpu_job(id).is_none());
        assert_eq!(world.assets.mesh(private).unwrap().vertices[0].position[0], 0.125);
        let cpu = renderer.screenshot(&world).unwrap().pixels;
        let diff = |pixels: &[u8]| gpu.iter().zip(pixels).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(diff(&cpu) <= 3, "CPU/GPU mismatch: {}", diff(&cpu));

        // Compare to precombined texels and to each channel failing independently.
        let material = world.scene[id].material;
        let mut draw = |rgba: [u8; 4]| {
            let texture = world.assets.add_texture(ImageData::new(1, 1, rgba.to_vec()));
            world.scene[id].material = material.with_sheen_maps(Some(texture), Some(texture));
            renderer.screenshot(&world).unwrap().pixels
        };
        assert!(diff(&draw([255, 128, 64, 255])) <= 3);
        assert!(diff(&draw([0, 0, 0, 255])) > 8, "missing RGB mapping");
        assert!(diff(&draw([255, 128, 64, 0])) > 8, "missing roughness mapping");

        assert!(world.destroy_object(root));
        let next = animation::spawn_model(&mut world, model, None).unwrap();
        let recycled = world.scene.find("Scarf").unwrap();
        assert_eq!(world.scene[recycled].mesh, Some(private));
        assert_eq!(world.assets.mesh_sheen_uvs(private), world.assets.mesh_sheen_uvs(original));
        assert!(world.destroy_object(next));
        animation::free_model(&mut world, model).unwrap();
        assert!(world.assets.mesh_sheen_uvs(private).is_none());
    }

    /// The shader deforms a vertex through a slice of the palette buffer.
    #[test]
    fn compute_moves_a_skinned_vertex() {
        let _guard = crate::test_support::gpu_guard();
        let Some(renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        if !renderer.supports_gpu_skinning() {
            // A capability skip, not a pass: the gate counts adapters that took this test, and
            // SPARK_REQUIRE_GPU_TESTS turns this into a failure on an adapter without compute.
            crate::test_support::unavailable("the adapter does not support GPU skinning");
            return;
        }
        let device = &renderer.device;
        let skin = Skinning::new(device);
        let create =
            |data: &[u8], usage| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: data, usage });
        let first = Vertex { tangent: [1.0, 0.0, 0.0, 1.0], color: [0.1, 0.5, 0.9, 0.4], ..Vertex::new(Vec3::ZERO, Vec3::Y, [0.0; 2]) };
        let second = Vertex::new(Vec3::X, Vec3::Y, [0.25, 0.5]);
        let vertices = [first, second];
        let bytes = std::mem::size_of_val(&vertices) as u64;
        let influence = [0u32, 0, 0, 0, 1.0f32.to_bits(), 0, 0, 0];
        let bone = spark_core::Mat4::from_translation(spark_core::Vec3::new(2.0, 3.0, 4.0));
        let source = create(bytemuck::cast_slice(&vertices), wgpu::BufferUsages::STORAGE);
        let weights = create(bytemuck::cast_slice(&[influence; 2]), wgpu::BufferUsages::STORAGE);
        let bones = create(bytemuck::bytes_of(&bone), wgpu::BufferUsages::STORAGE);
        // Do not seed the output with its input: an omitted copy must fail.
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &skin.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: source.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: weights.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: bones.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: out.as_entire_binding() },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: None });
            pass.set_pipeline(&skin.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, bytes);
        renderer.queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = slice.get_mapped_range().unwrap();
        let values: &[Vertex] = bytemuck::cast_slice(&data);
        assert_eq!(values[0], Vertex { position: [2.0, 3.0, 4.0], ..first });
        assert_eq!(values[1], Vertex { position: [3.0, 3.0, 4.0], ..second });
    }
}

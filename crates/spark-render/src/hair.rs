//! Draws the hair and fur of [`spark_core::hair`].
//!
//! A compute pass puts every strand in place once per frame: on the skin as the vertex shaders see it, along the guides
//! the engine simulated. The points stay in a buffer that all cameras, the shadow maps and the motion vectors of the
//! temporal antialiasing read; the points of the frame before lie in a second one. A strand is an instance and a strip
//! of triangles that turns to the eye (`shaders/hair/strand.wgsl`).
//!
//! The strands are stored in an order where the first part of them is a thinner coat of the same form. So distance,
//! shadow maps and the limits of a device only change how many are drawn, and how wide.
//!
//! Without a `hair` component nothing here is ever made.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};
use spark_core::hair::{Hair, MAX_COLLIDERS, StrandRoot};
use spark_core::mesh::Aabb;
use spark_core::shader::{HAIR_POSE, TAA_POST, compose, hair_motion_source, hair_shadow_source, hair_source};
use spark_core::{Camera, Mat3, Mat4, ObjectId, ShaderKind, Vec3, Vec4, World};

use crate::consts::*;
use crate::culling::outside_frustum;
use crate::gpu_util::*;
use crate::lamp_shadows::{LampCaster, LampRender};
use crate::occlusion::hidden as hidden_by;
use crate::renderer::Renderer;

/// Strands placed by one group of the compute shader.
const GROUP: u32 = 64;
/// Fewest strands a coat is thinned to while it is seen at all.
const FEWEST: u32 = 64;
/// Shadow maps draw a strand at least this many texels wide, and fewer of them for it.
const SHADOW_TEXELS: f32 = 1.25;
/// Points of a strand to a piece of its shadow.
const SHADOW_STEP: u32 = 2;

/// Matches `struct HairView` in `shaders/hair/strand.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    clip: [[f32; 4]; 4],
    eye: [f32; 4],
    lens: [f32; 4],
    color: [f32; 4],
    tip: [f32; 4],
    scatter: [f32; 4],
    shade: [f32; 4],
    counts: [u32; 4],
}

/// Matches `struct HairPlace` in `shaders/hair/pose.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PlaceUniform {
    model: [[f32; 4]; 4],
    normals: [[f32; 4]; 4],
    turn: [[f32; 4]; 4],
    info: [f32; 4],
    push: [f32; 4],
    wind: [f32; 4],
    origin: [f32; 4],
    counts: [u32; 4],
    colliders: [[[f32; 4]; 2]; MAX_COLLIDERS],
}

/// What the camera of this picture is.
pub(crate) struct HairCamera<'a> {
    pub(crate) camera: &'a Camera,
    pub(crate) view_proj: Mat4,
    pub(crate) proj: Mat4,
    /// Height of the image in pixels.
    pub(crate) height: f32,
    pub(crate) samples: u32,
    pub(crate) taa: bool,
    /// Another camera than the main one.
    pub(crate) extra: bool,
    /// A picture of the geometry alone (wireframe, overdraw).
    pub(crate) geometry: bool,
}

/// The strands of one object on the graphics card.
struct Strands {
    version: u64,
    total: u32,
    points: u32,
    roots: wgpu::Buffer,
    shape: wgpu::Buffer,
    guides: wgpu::Buffer,
    place: wgpu::Buffer,
    /// Points of all strands in the world: of this frame and of the one before.
    poses: [wgpu::Buffer; 2],
    now: usize,
    /// `views[now][1]` reads the other buffer as the frame before; `views[now][0]` reads the same: it stood still.
    views: [[wgpu::BindGroup; 2]; 2],
    /// How many strands are in place, now and in the frame before.
    placed: [u32; 2],
    /// What the pose was made of.
    key: u64,
    /// The frame the pose changed in.
    moved: u64,
    /// The object was drawn in this frame, by any camera.
    seen: u64,
}

/// One draw of one object.
struct Draw {
    id: ObjectId,
    /// Place of its numbers in the buffer of views.
    slot: u32,
    strands: u32,
    vertices: u32,
}

/// An object whose hair is in a picture or throws a shadow into it.
struct Shown {
    id: ObjectId,
    model: Mat4,
    bounds: Aabb,
    /// Share of all strands at this distance.
    share: f32,
    in_view: bool,
    casts: bool,
    layers: u32,
}

pub(crate) struct HairPass {
    objects: HashMap<ObjectId, Strands>,
    pose_layout: wgpu::BindGroupLayout,
    pose: wgpu::ComputePipeline,
    view_layout: wgpu::BindGroupLayout,
    color_layout: wgpu::PipelineLayout,
    color_shader: wgpu::ShaderModule,
    /// For the depth and for the light, one after the other.
    color: HashMap<(wgpu::TextureFormat, u32, bool), [wgpu::RenderPipeline; 2]>,
    shadow: wgpu::RenderPipeline,
    motion_layout: wgpu::PipelineLayout,
    motion_shader: Option<wgpu::ShaderModule>,
    motion: Option<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    views: wgpu::Buffer,
    stride: u64,
    shown: Vec<Shown>,
    drawn: Vec<Draw>,
    cascades: Vec<Vec<Draw>>,
    tiles: Vec<Vec<Draw>>,
    epoch: u64,
}

/// The strands of an object as they stand in this frame, for the rays.
pub(crate) struct PlacedStrands<'a> {
    pub(crate) version: u64,
    /// Changes with the pose.
    pub(crate) key: u64,
    pub(crate) total: u32,
    pub(crate) placed: u32,
    pub(crate) points: u32,
    pub(crate) points_buffer: &'a wgpu::Buffer,
    pub(crate) roots: &'a wgpu::Buffer,
}

fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(64),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn storage_entry(binding: u32, read_only: bool, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn strip() -> wgpu::PrimitiveState {
    wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() }
}

fn whole(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: buffer.as_entire_binding() }
}

impl HairPass {
    fn new(renderer: &Renderer) -> Self {
        let device = &renderer.device;
        let (compute, vertex) = (wgpu::ShaderStages::COMPUTE, wgpu::ShaderStages::VERTEX);
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let pose_layout = bind_group_layout(
            device,
            "spark hair pose",
            &[
                uniform_entry(0, false, size_of::<PlaceUniform>() as u64, compute),
                storage_entry(1, true, compute),
                storage_entry(2, true, compute),
                storage_entry(3, true, compute),
                storage_entry(4, true, compute),
                storage_entry(5, false, compute),
            ],
        );
        let view_layout = bind_group_layout(
            device,
            "spark hair view",
            &[
                uniform_entry(0, true, size_of::<ViewUniform>() as u64, both),
                storage_entry(1, true, vertex),
                storage_entry(2, true, vertex),
                storage_entry(3, true, both),
            ],
        );
        let layout = |label: &str, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let pose = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("spark hair pose"),
            layout: Some(&layout("spark hair pose", &[Some(&pose_layout)])),
            module: &wgsl(device, "spark hair pose", HAIR_POSE),
            entry_point: Some("hair_pose"),
            compilation_options: Default::default(),
            cache: None,
        });
        let shadow_shader = wgsl(device, "spark hair shadow", hair_shadow_source());
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spark hair shadow"),
            layout: Some(&layout("spark hair shadow", &[Some(&view_layout)])),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("hair_shadow_vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: strip(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 1.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let stride = (size_of::<ViewUniform>() as u64).next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));
        Self {
            objects: HashMap::new(),
            color_layout: layout("spark hair", &[Some(&renderer.frame_layout), Some(&view_layout)]),
            motion_layout: layout("spark hair motion", &[Some(&renderer.post_layout), Some(&renderer.shader_layout), Some(&view_layout)]),
            pose_layout,
            pose,
            view_layout,
            color_shader: wgsl(device, "spark hair", hair_source()),
            color: HashMap::new(),
            shadow,
            motion_shader: None,
            motion: None,
            views: uniform_buffer(device, "spark hair views", stride * 16),
            stride,
            shown: Vec::new(),
            drawn: Vec::new(),
            cascades: Vec::new(),
            tiles: Vec::new(),
            epoch: 0,
        }
    }

    pub(crate) fn strands(&self, id: ObjectId) -> Option<PlacedStrands<'_>> {
        let s = self.objects.get(&id).filter(|s| s.placed[0] > 0)?;
        Some(PlacedStrands {
            version: s.version,
            key: s.key,
            total: s.total,
            placed: s.placed[0],
            points: s.points,
            points_buffer: &s.poses[s.now],
            roots: &s.roots,
        })
    }

    fn view_group(&self, device: &wgpu::Device, points: &wgpu::Buffer, before: &wgpu::Buffer, roots: &wgpu::Buffer) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark hair view"),
            layout: &self.view_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.views,
                        offset: 0,
                        size: NonZeroU64::new(size_of::<ViewUniform>() as u64),
                    }),
                },
                whole(1, points),
                whole(2, before),
                whole(3, roots),
            ],
        })
    }

    fn groups(&self, device: &wgpu::Device, poses: &[wgpu::Buffer; 2], roots: &wgpu::Buffer) -> [[wgpu::BindGroup; 2]; 2] {
        [0, 1].map(|now| [now, 1 - now].map(|before| self.view_group(device, &poses[now], &poses[before], roots)))
    }

    fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, hair: &Hair) -> Strands {
        let groom = &hair.groom;
        // The order of the strands makes any first part of them a whole coat.
        let limits = device.limits();
        let largest = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let room = |bytes: u64| (largest / bytes) as u32;
        let each = u64::from(groom.points) * 16;
        let total = (groom.roots.len() as u32).min(room(each)).min(room(size_of::<StrandRoot>() as u64));
        if (total as usize) < groom.roots.len() {
            log::warn!("hair: this graphics card holds {total} of {} strands of one object", groom.roots.len());
        }
        let count = total as usize;
        let roots = storage(device, "spark hair roots", size_of::<StrandRoot>() as u64 * u64::from(total));
        queue.write_buffer(&roots, 0, bytemuck::cast_slice(&groom.roots[..count]));
        let shape = storage(device, "spark hair shape", each * u64::from(total));
        queue.write_buffer(&shape, 0, bytemuck::cast_slice(&groom.shape[..count * groom.points as usize]));
        let poses = [0, 1].map(|_| storage(device, "spark hair points", each * u64::from(total)));
        Strands {
            version: groom.version,
            total,
            points: groom.points,
            guides: storage(device, "spark hair guides", u64::from(groom.guides) * each * 2),
            place: uniform_buffer(device, "spark hair place", size_of::<PlaceUniform>() as u64),
            views: self.groups(device, &poses, &roots),
            roots,
            shape,
            poses,
            now: 0,
            placed: [0; 2],
            key: 0,
            moved: u64::MAX,
            seen: 0,
        }
    }

    /// Room for the numbers of `count` draws.
    fn reserve(&mut self, device: &wgpu::Device, count: usize) {
        let size = self.stride * count as u64;
        if self.views.size() >= size {
            return;
        }
        self.views = uniform_buffer(device, "spark hair views", size.next_power_of_two());
        let mut objects = std::mem::take(&mut self.objects);
        for s in objects.values_mut() {
            s.views = self.groups(device, &s.poses, &s.roots);
        }
        self.objects = objects;
    }
}

fn place_of(world: &World, hair: &Hair, model: &Mat4, count: u32, points: u32) -> PlaceUniform {
    let mut axes = Mat3::from_mat4(*model);
    for i in 0..3 {
        *axes.col_mut(i) = axes.col(i).normalize_or_zero();
    }
    let wind = world.render.wind * hair.spec.wind;
    let mut colliders = [[[0.0; 4]; 2]; MAX_COLLIDERS];
    for (to, c) in colliders.iter_mut().zip(&hair.colliders) {
        *to = [c[0].to_array(), c[1].to_array()];
    }
    PlaceUniform {
        model: model.to_cols_array_2d(),
        normals: normal_matrix(model).to_cols_array_2d(),
        turn: Mat4::from_mat3(axes).to_cols_array_2d(),
        info: [hair.scale, hair.time, hair.spec.stiffness.clamp(0.0, 1.0), hair.spec.thickness],
        push: hair.push.extend(0.0).to_array(),
        wind: [wind.x, 0.0, wind.y, 0.0],
        origin: world.origin.at().extend(0.0).to_array(),
        counts: [count, points, hair.groom.guides, hair.colliders.len().min(MAX_COLLIDERS) as u32],
        colliders,
    }
}

/// How much of a coat a camera sees: all of it up close, less the smaller it is in the picture.
fn share(hair: &Hair, camera: &Camera, center: Vec3) -> f32 {
    // As far as it would look through the usual lens.
    let (distance, near) = match camera.ortho {
        Some(height) => (height, hair.spec.lod_distance.max(0.01)),
        None => {
            let zoom = (camera.fov.to_radians() * 0.5).tan() / 0.577;
            (center.distance(camera.position) * zoom, hair.spec.lod_distance.max(0.01))
        }
    };
    if camera.ortho.is_none() && center.distance(camera.position) > hair.spec.distance {
        return 0.0;
    }
    (near / distance.max(1e-3)).clamp(0.0, 1.0).powf(0.9)
}

impl Renderer {
    /// Puts the strands in place that this camera or its shadow maps show. Returns what they add to the shadows of lamps.
    pub(crate) fn hair_prepare(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        world: &World,
        mats: &[Mat4],
        vis: &[bool],
        view: &HairCamera<'_>,
    ) -> Vec<LampCaster> {
        if world.hairs.is_empty() {
            self.hair = None;
            return Vec::new();
        }
        let mut pass = self.hair.take().unwrap_or_else(|| Box::new(HairPass::new(self)));
        pass.epoch += 1;
        pass.shown.clear();
        pass.drawn.clear();
        pass.cascades.clear();
        pass.tiles.clear();
        let mut casters = Vec::new();
        for (id, hair) in world.hairs.iter().filter(|(_, h)| !h.is_empty()) {
            let index = hair.target.index() as usize;
            let Some(object) = world.scene.get(hair.target).filter(|_| vis.get(index) == Some(&true)) else { continue };
            let layers = object.material.layers;
            let model = mats[index];
            let bounds = bounds_of(world, hair);
            let center = model.transform_point3(bounds.center());
            let scale = model.x_axis.truncate().length().max(model.y_axis.truncate().length()).max(model.z_axis.truncate().length());
            let radius = bounds.size().length() * 0.5 * scale;
            let share = share(hair, view.camera, center);
            let hidden = || self.occlusion.proof().is_some_and(|d| !view.geometry && hidden_by(d, &bounds, &model, center, radius));
            let in_view =
                share > 0.0 && layers & view.camera.layers != 0 && !outside_frustum(&(view.view_proj * model), &bounds) && !hidden();
            let casts = share > 0.0 && hair.spec.cast_shadow;
            // Rays also meet what is behind the camera.
            let traced = share > 0.0 && !view.extra && self.rays().any();
            if !in_view && !casts && !traced {
                continue;
            }
            if !pass.objects.get(&id).is_some_and(|s| s.version == hair.groom.version) {
                let strands = pass.upload(&self.device, &self.queue, hair);
                pass.objects.insert(id, strands);
            }
            self.hair_pose(&mut pass, encoder, world, (id, hair, &model), (share, view.extra));
            if casts && let Some(s) = pass.objects.get(&id) {
                let mut h = std::hash::DefaultHasher::new();
                (s.version, s.key, hair.revision, id).hash(&mut h);
                let hash = h.finish();
                casters.push(LampCaster { id: hair.target, center, radius, layers, hash });
            }
            pass.shown.push(Shown { id, model, bounds, share, in_view, casts, layers });
        }
        pass.objects.retain(|id, _| world.hairs.get(*id).is_some());
        if !pass.shown.is_empty() {
            self.hair_pipelines(&mut pass, view);
        }
        self.hair = Some(pass);
        casters
    }

    /// Runs the compute pass for one object if its strands stand differently now, or more of them are needed.
    fn hair_pose(
        &self,
        pass: &mut HairPass,
        encoder: &mut wgpu::CommandEncoder,
        world: &World,
        (id, hair, model): (ObjectId, &Hair, &Mat4),
        (share, extra): (f32, bool),
    ) {
        let HairPass { objects, pose, pose_layout, .. } = pass;
        let Some(s) = objects.get_mut(&id) else { return };
        let frame = world.time.frame;
        let skinned = self.skinning.as_ref().and_then(|k| k.draw(hair.target)).map(|d| &d.vertices);
        let mesh = world.scene.get(hair.target).and_then(|o| o.mesh);
        let vertices = skinned.or_else(|| self.meshes.get(mesh?.0 as usize)?.as_ref().map(|m| &m.vertices));
        let mut h = std::hash::DefaultHasher::new();
        (hair.revision, skinned.map(|_| frame), mesh.map(|m| (m, world.assets.mesh_version(m)))).hash(&mut h);
        bytemuck::bytes_of(&model.to_cols_array()).hash(&mut h);
        let key = h.finish();
        let wanted = ((s.total as f32 * share).ceil() as u32).max(FEWEST).min(s.total);
        // Another camera drawn before the main one shows the pose of the last frame, like the bodies in its picture.
        let changed = s.key != key && (!extra || s.placed[0] == 0);
        if !changed && wanted <= s.placed[0] {
            s.seen = frame;
            return;
        }
        if changed && s.moved != frame {
            // A coat nobody drew in the last frame has no motion to tell of.
            let known = s.placed[0] > 0 && s.seen + 1 >= frame;
            s.now = 1 - s.now;
            s.placed = [0, if known { s.placed[0] } else { 0 }];
            s.moved = frame;
        }
        if changed {
            s.key = key;
        }
        s.seen = frame;
        // The skirt of a crowd at the edge of a step would dispatch again and again: a few more at once.
        let count = (wanted + wanted / 8).max(s.placed[0]).min(s.total);
        let place = place_of(world, hair, model, count, s.points);
        self.queue.write_buffer(&s.place, 0, bytemuck::bytes_of(&place));
        let bytes: &[u8] = bytemuck::cast_slice::<Vec4, u8>(&hair.pose);
        if bytes.len() as u64 <= s.guides.size() {
            self.queue.write_buffer(&s.guides, 0, bytes);
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark hair pose"),
            layout: pose_layout,
            entries: &[
                whole(0, &s.place),
                whole(1, &s.roots),
                whole(2, &s.shape),
                // Strands without a mesh never read it.
                whole(3, vertices.unwrap_or(&s.shape)),
                whole(4, &s.guides),
                whole(5, &s.poses[s.now]),
            ],
        });
        let mut compute =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark hair pose"), timestamp_writes: None });
        compute.set_pipeline(pose);
        compute.set_bind_group(0, &group, &[]);
        compute.dispatch_workgroups(count.div_ceil(GROUP), 1, 1);
        s.placed[0] = count;
    }

    fn hair_pipelines(&self, pass: &mut HairPass, view: &HairCamera<'_>) {
        let device = &self.device;
        let key = (self.scene_format, view.samples, view.geometry);
        if !pass.color.contains_key(&key) {
            let make = |entry: &str, compare, write, mask| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("spark hair"),
                    layout: Some(&pass.color_layout),
                    vertex: wgpu::VertexState {
                        module: &pass.color_shader,
                        entry_point: Some("hair_vs"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: strip(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(write),
                        depth_compare: Some(compare),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState { count: view.samples, ..Default::default() },
                    fragment: Some(wgpu::FragmentState {
                        module: &pass.color_shader,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: self.scene_format,
                            blend: view.geometry.then_some(wgpu::BlendState {
                                color: wgpu::BlendComponent {
                                    src_factor: wgpu::BlendFactor::One,
                                    dst_factor: wgpu::BlendFactor::One,
                                    operation: wgpu::BlendOperation::Add,
                                },
                                alpha: wgpu::BlendComponent::OVER,
                            }),
                            write_mask: mask,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            let (light, compare) = match view.geometry {
                true => ("hair_flat_fs", wgpu::CompareFunction::Always),
                false => ("hair_fs", wgpu::CompareFunction::Equal),
            };
            let depth = make("hair_depth_fs", wgpu::CompareFunction::Greater, true, wgpu::ColorWrites::empty());
            pass.color.insert(key, [depth, make(light, compare, false, wgpu::ColorWrites::ALL)]);
        }
        let format = self.velocity_format();
        if view.taa && pass.motion.as_ref().is_none_or(|m| m.0 != format) {
            let module = pass
                .motion_shader
                .get_or_insert_with(|| wgsl(device, "spark hair motion", hair_motion_source(&compose(TAA_POST, ShaderKind::Post))));
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("spark hair motion"),
                layout: Some(&pass.motion_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("hair_motion_vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: strip(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some("hair_motion_fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            pass.motion = Some((format, pipeline));
        }
    }

    /// Decides what every pass of this picture draws and writes the numbers it draws with. Returns draws and triangles.
    pub(crate) fn hair_views(
        &mut self,
        world: &World,
        view: &HairCamera<'_>,
        cascades: &[(Mat4, f32, f32)],
        plan: &[LampRender],
    ) -> (u32, u64) {
        let Some(mut pass) = self.hair.take() else { return (0, 0) };
        let mut uniforms: Vec<ViewUniform> = Vec::new();
        let (shown, mut drawn) = (std::mem::take(&mut pass.shown), Vec::new());
        let strands = |s: &Shown| pass.objects.get(&s.id).map(|p| (p.placed[0], p.total, p.points));
        let mut add = |s: &Shown, share: f32, uniform: ViewUniform, step: u32| -> Option<Draw> {
            let (placed, total, points) = strands(s)?;
            let count = ((total as f32 * share).ceil() as u32).max(FEWEST).min(placed);
            uniforms.push(uniform);
            let pieces = (points - 1).div_ceil(step);
            Some(Draw { id: s.id, slot: uniforms.len() as u32 - 1, strands: count, vertices: (pieces + 1) * 2 })
        };
        let camera = view.camera;
        let ortho = camera.ortho.is_some();
        let pixel = 2.0 / (view.proj.y_axis.y.abs() * view.height).max(1e-6);
        let back = camera.view().inverse().transform_vector3(Vec3::Z).normalize_or(Vec3::Z);
        for s in shown.iter().filter(|s| s.in_view) {
            let Some(hair) = world.hairs.get(s.id) else { continue };
            // Fewer strands are wider, so the coat stays as dense as it was.
            let wide = s.share.max(1e-3).powf(-0.85);
            let step = if s.share > 0.5 { 1 } else { 2 + 2 * u32::from(s.share < 0.2) };
            let noise = if view.taa { 1 + (world.time.frame % 1024) as u32 } else { 0 };
            let uniform = ViewUniform {
                clip: view.view_proj.to_cols_array_2d(),
                eye: if ortho { back.extend(0.0) } else { camera.position.extend(1.0) }.to_array(),
                lens: [pixel, hair.spec.width * wide, 1.0, hair.time],
                ..look(hair, s, view.samples, [step, noise])
            };
            drawn.extend(add(s, s.share, uniform, step));
        }
        let shadow = |s: &Shown, hair: &Hair, clip: Mat4, eye: Vec4, texel: f32, near: f32| -> (f32, ViewUniform) {
            // As much hair as before in strands a texel wide.
            let share = (hair.spec.width / (texel * near * SHADOW_TEXELS).max(1e-9)).clamp(0.02, 1.0);
            let share = share.min(s.share.max(0.02));
            let uniform = ViewUniform {
                clip: clip.to_cols_array_2d(),
                eye: eye.to_array(),
                lens: [texel, hair.spec.width / share, SHADOW_TEXELS, hair.time],
                ..look(hair, s, 1, [SHADOW_STEP, 0])
            };
            (share, uniform)
        };
        for &(clip, _, texel) in cascades.iter().filter(|c| c.2 > 0.0) {
            let sun = -world.scene.sun.direction.normalize_or(Vec3::NEG_Y);
            let mut draws = Vec::new();
            for s in shown.iter().filter(|s| s.casts && s.layers & world.scene.sun.layers != 0) {
                let Some(hair) = world.hairs.get(s.id) else { continue };
                if outside_frustum(&(clip * s.model), &s.bounds) {
                    continue;
                }
                let (share, uniform) = shadow(s, hair, clip, sun.extend(0.0), texel, 1.0);
                draws.extend(add(s, share, uniform, SHADOW_STEP));
            }
            pass.cascades.push(draws);
        }
        // In the order of the tiles (`lamp_tiles`): their number picks the list.
        for r in plan {
            for face in (0..6).filter(|f| r.faces & (1 << f) != 0) {
                let (_, area, clip) = self.lamp_shadows.target(r.lamp, face);
                let lamp = &self.lamp_shadows.lamps[r.lamp];
                let eye = lamp.shape.position;
                let mut draws = Vec::new();
                for s in shown.iter().filter(|s| s.casts && s.layers & lamp.shape.layers != 0) {
                    let Some(hair) = world.hairs.get(s.id) else { continue };
                    if hair.target == lamp.id || outside_frustum(&(clip * s.model), &s.bounds) {
                        continue;
                    }
                    // A tile is as high as twice the tangent of its opening, a metre away.
                    let texel = 2.0 / (clip.transpose().y_axis.truncate().length() * area[2] as f32).max(1e-6);
                    let near = s.model.transform_point3(s.bounds.center()).distance(eye).max(0.05);
                    let (share, uniform) = shadow(s, hair, clip, eye.extend(1.0), texel, near);
                    draws.extend(add(s, share, uniform, SHADOW_STEP));
                }
                pass.tiles.push(draws);
            }
        }
        pass.reserve(&self.device, uniforms.len());
        let stride = pass.stride as usize;
        let mut bytes = vec![0u8; stride * uniforms.len()];
        for (to, from) in bytes.chunks_exact_mut(stride).zip(&uniforms) {
            to[..size_of::<ViewUniform>()].copy_from_slice(bytemuck::bytes_of(from));
        }
        if !bytes.is_empty() {
            self.queue.write_buffer(&pass.views, 0, &bytes);
        }
        let triangles = drawn.iter().map(|d| u64::from(d.strands) * u64::from(d.vertices - 2)).sum();
        let draws = drawn.len() as u32;
        pass.shown = shown;
        pass.drawn = drawn;
        self.hair = Some(pass);
        (draws, triangles)
    }

    fn hair_draw(&self, pass: &mut wgpu::RenderPass<'_>, hair: &HairPass, draws: &[Draw], group: u32) {
        for d in draws {
            let Some(s) = hair.objects.get(&d.id) else { continue };
            pass.set_bind_group(group, &s.views[s.now][0], &[(u64::from(d.slot) * hair.stride) as u32]);
            pass.draw(0..d.vertices, 0..d.strands);
        }
    }

    /// The strands in the color pass, after everything solid. Bind group 0 is the frame.
    pub(crate) fn draw_hair(&self, pass: &mut wgpu::RenderPass<'_>, samples: u32, geometry: bool) -> bool {
        let Some(hair) = self.hair.as_deref().filter(|h| !h.drawn.is_empty()) else { return false };
        let Some([depth, light]) = hair.color.get(&(self.scene_format, samples, geometry)) else { return false };
        if !geometry {
            pass.set_pipeline(depth);
            self.hair_draw(pass, hair, &hair.drawn, 1);
        }
        pass.set_pipeline(light);
        self.hair_draw(pass, hair, &hair.drawn, 1);
        true
    }

    /// The strands in one cascade of the sun map.
    pub(crate) fn draw_hair_sun(&self, pass: &mut wgpu::RenderPass<'_>, cascade: usize) {
        let Some(hair) = &self.hair else { return };
        if let Some(draws) = hair.cascades.get(cascade).filter(|d| !d.is_empty()) {
            pass.set_pipeline(&hair.shadow);
            self.hair_draw(pass, hair, draws, 0);
        }
    }

    /// The strands in a tile of the lamp atlas.
    pub(crate) fn draw_hair_lamp(&self, pass: &mut wgpu::RenderPass<'_>, tile: usize) {
        let Some(hair) = &self.hair else { return };
        if let Some(draws) = hair.tiles.get(tile).filter(|d| !d.is_empty()) {
            pass.set_pipeline(&hair.shadow);
            self.hair_draw(pass, hair, draws, 0);
        }
    }

    /// Where the strands were in the last frame, for temporal antialiasing. Bind groups 0 and 1 are those of the effect.
    pub(crate) fn draw_hair_motion(&self, pass: &mut wgpu::RenderPass<'_>, frame: u64) {
        let Some(hair) = &self.hair else { return };
        let Some((_, pipeline)) = &hair.motion else { return };
        pass.set_pipeline(pipeline);
        for d in &hair.drawn {
            let Some(s) = hair.objects.get(&d.id) else { continue };
            // What stood still moved with the camera alone, and that is in the picture already.
            let strands = d.strands.min(s.placed[1]);
            if s.moved == frame && strands > 0 {
                pass.set_bind_group(2, &s.views[s.now][1], &[(u64::from(d.slot) * hair.stride) as u32]);
                pass.draw(0..d.vertices, 0..strands);
            }
        }
    }
}

/// The numbers every pass shares.
fn look(hair: &Hair, s: &Shown, samples: u32, [step, noise]: [u32; 2]) -> ViewUniform {
    let spec = &hair.spec;
    let rgb = |c: spark_core::Color, w: f32| {
        let [r, g, b, _] = c.to_linear();
        [r, g, b, w]
    };
    let scatter = spec.scatter.max(0.0);
    let [r, g, b, _] = spec.scatter_color.to_linear();
    ViewUniform {
        clip: Mat4::IDENTITY.to_cols_array_2d(),
        eye: [0.0; 4],
        lens: [0.0; 4],
        color: rgb(spec.color, spec.color_variation.clamp(0.0, 1.0)),
        tip: rgb(spec.tip_color, spec.tip_width.clamp(0.0, 1.0)),
        scatter: [r * scatter, g * scatter, b * scatter, spec.specular.max(0.0)],
        shade: [spec.roughness.clamp(0.05, 1.0), spec.shift.to_radians(), spec.self_shadow.max(0.0), samples as f32],
        counts: [hair.groom.points, step, s.layers, noise],
    }
}

/// Box around the strands in the space of their object, generously: the drawn ones reach past their guides.
fn bounds_of(world: &World, hair: &Hair) -> Aabb {
    let own = world.scene.get(hair.target).map_or(Aabb::EMPTY, |o| match o.mesh {
        Some(m) if o.local_bounds().is_empty() => world.assets.mesh_bounds(m),
        _ => o.local_bounds(),
    });
    let size = world.scene.world_matrix(hair.target).x_axis.truncate().length().max(1e-9);
    let loose = hair.groom.guides == 0;
    let pad = if loose { hair.groom.length } else { hair.groom.spread } * hair.scale / size;
    let mut all = own.union(&hair.bounds);
    if all.is_empty() {
        // Strands without a mesh and without guides: a ball around the object.
        all = Aabb { min: Vec3::ZERO, max: Vec3::ZERO };
    }
    let reach = if loose && own.is_empty() { hair.groom.spread / size } else { 0.0 };
    Aabb { min: all.min - pad - reach, max: all.max + pad + reach }
}

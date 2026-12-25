//! Virtual geometry: meshes as hierarchies of clusters (`spark_core::virtual_mesh`). The GPU chooses for every view and
//! every cluster by its error on the screen, so the number of triangles follows the pixels, not the scene
//! (docs/dev/adr/0019-virtual-geometry.md).
//!
//! - `pool` - what is on the GPU: tables of all meshes, pages within `graphics.virtual_memory`;
//! - `plan` - which copies the views of a frame look at, and the draws they end up in;
//! - `gpu`  - the compute passes and their buffers.
//!
//! A frame goes: compute (all views, the camera against the depth of its last frame), shadow maps, the picture, compute
//! again (what the old depth had hidden, against the new one), the rest of the picture. All of it stays off until the
//! first mesh with clusters is there. Where a device cannot do it, the coarse stand-in of the mesh is drawn like any
//! other mesh; blended materials, baked light and captures of reflection probes use it as well.

mod gpu;
mod plan;
mod pool;

use std::collections::HashMap;

use spark_core::shader::PostFxKind;
use spark_core::{Mat4, ObjectId, Vec3, World};

pub(crate) use gpu::{Pyramid, supported};
pub(crate) use plan::Plan;

use crate::consts::*;
use crate::gpu_util::{bind_group_layout, flag, wgsl};
use crate::instancing::{DIRECT, SetDraw, kept};
use crate::lamp_shadows::LampRender;
use crate::lighting::LampTile;
use crate::renderer::Renderer;
use crate::resources::{Batch3, Candidate, SHADOW_MASK, ShaderRef};
use crate::scene::Look;
use crate::stats::VirtualStats;
use gpu::{Answer, Counters, Gpu, Params, Room, Tables, args_at};
use plan::{Batch, CAMERA, CONES, Extra, Item, LOOSE, view_record};
use pool::Pool;

/// Times a still picture may go back for finer pages: deeper than any hierarchy.
const STILL_ROUNDS: usize = 40;
/// Nothing a lamp lights is nearer than this (m).
const LAMP_NEAR: f32 = 0.05;

const FETCH: &str = include_str!("shaders/virtual_fetch.wgsl");
/// What every surface shader gets on a device that can do it.
pub(crate) const SURFACE: &str = concat!(include_str!("shaders/virtual_fetch.wgsl"), include_str!("shaders/virtual_surface.wgsl"));

/// Layouts the pipelines of surfaces need before there is anything to draw.
pub(crate) struct Layouts {
    /// Objects, their copies and the clusters.
    group: wgpu::BindGroupLayout,
    mesh: wgpu::PipelineLayout,
    /// The same with a frame group that has what the rays found.
    traced: Option<wgpu::PipelineLayout>,
    shadow_view: wgpu::BindGroupLayout,
}

impl Layouts {
    /// `groups` = frame, material, shader and shadow view layouts of the renderer, `traced` = the frame group with rays.
    pub(crate) fn new(device: &wgpu::Device, groups: [&wgpu::BindGroupLayout; 4], traced: Option<&wgpu::BindGroupLayout>) -> Self {
        let vertex = wgpu::ShaderStages::VERTEX;
        // The pixels read the object too.
        let entries: Vec<_> = (0..6)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: if binding == 0 { wgpu::ShaderStages::VERTEX_FRAGMENT } else { vertex },
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            })
            .collect();
        let group = bind_group_layout(device, "spark virtual draws", &entries);
        let [frame, material, shader, shadow_view] = groups;
        let surface = |frame: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spark virtual mesh"),
                bind_group_layouts: &[Some(frame), Some(&group), Some(material), Some(shader)],
                immediate_size: 0,
            })
        };
        let (mesh, traced) = (surface(frame), traced.map(surface));
        Self { group, mesh, traced, shadow_view: shadow_view.clone() }
    }

    pub(crate) fn surface(&self, traced: bool) -> &wgpu::PipelineLayout {
        self.traced.as_ref().filter(|_| traced).unwrap_or(&self.mesh)
    }
}

/// Where the objects were one frame ago, for the main camera.
#[derive(Default)]
struct Places {
    frame: u64,
    before: HashMap<ObjectId, [[f32; 4]; 4]>,
    now: HashMap<ObjectId, [[f32; 4]; 4]>,
}

impl Places {
    fn begin(&mut self, frame: u64) {
        if self.frame != frame {
            std::mem::swap(&mut self.before, &mut self.now);
            if self.frame + 1 != frame {
                self.before.clear();
            }
            self.frame = frame;
        }
        self.now.clear();
    }

    /// The way back from where an object is to where it was; `None` = it did not move.
    fn back(&mut self, id: ObjectId, model: [[f32; 4]; 4]) -> Option<Mat4> {
        self.now.insert(id, model);
        let Some(before) = self.before.get(&id) else { return Some(Mat4::ZERO) };
        if *before == model {
            return None;
        }
        // Far from zero the two matrices differ by little compared to their size.
        let [before, now] = [before, &model].map(|m| Mat4::from_cols_array_2d(m).as_dmat4());
        Some((before * now.inverse()).as_mat4()).filter(|m| m.is_finite()).or(Some(Mat4::ZERO))
    }
}

pub(crate) struct VirtualGeometry {
    gpu: Gpu,
    pool: Pool,
    shadows: [wgpu::RenderPipeline; 2],
    motion: Option<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    places: Places,
    /// Frame the pages were looked after.
    frame: Option<u64>,
    /// What the main camera and all views together needed, as last read.
    counters: Counters,
    /// Larger than 1 while not even the largest lists hold the frame: everything is drawn that much coarser.
    strain: f32,
    warned: bool,
}

/// What the renderer has decided about the frame.
pub(crate) struct Views<'a> {
    /// With the shift of temporal antialiasing, and without.
    pub(crate) view_proj: Mat4,
    pub(crate) plain: Mat4,
    pub(crate) eye: Vec3,
    pub(crate) near: f32,
    /// Height of the picture the error counts in.
    pub(crate) height: f32,
    /// World to clip space of the sun's cascades, and their size in texels.
    pub(crate) cascades: Vec<Mat4>,
    pub(crate) shadow_size: f32,
    pub(crate) lamps: &'a [LampRender],
    pub(crate) tiles: &'a [LampTile],
    pub(crate) sets: &'a [SetDraw<'a>],
    pub(crate) wait: bool,
}

/// The mask of outlined virtual objects: outline.wgsl with the fetch of clusters. Its group 1 is taken.
pub(crate) fn outline_source() -> String {
    let own = format!("{}{FETCH}", spark_core::shader::OBJECT).replace("@group(1)", "@group(2)");
    format!("{}{own}{}", include_str!("shaders/outline.wgsl"), include_str!("shaders/virtual_outline.wgsl"))
}

impl VirtualGeometry {
    fn new(r: &Renderer, layouts: &Layouts) -> Self {
        let source = format!(
            "{}{}{FETCH}{}",
            spark_core::shader::OBJECT,
            include_str!("shaders/shadow.wgsl"),
            include_str!("shaders/virtual_shadow.wgsl")
        );
        let module = wgsl(&r.device, "spark virtual shadow", source);
        let label = Some("spark virtual shadow");
        let shadow = |masked: bool| {
            let groups = [Some(&layouts.shadow_view), Some(&layouts.group), Some(&r.texture_layout)];
            let layout = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label,
                bind_group_layouts: &groups[..if masked { 3 } else { 2 }],
                immediate_size: 0,
            });
            r.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(if masked { "virtual_mask_vs" } else { "virtual_vs" }),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                // Like every other caster (init.rs).
                primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: SHADOW_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.5, clamp: 0.0 },
                }),
                multisample: Default::default(),
                fragment: masked.then_some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_mask"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            gpu: Gpu::new(&r.device),
            pool: Pool::new(&r.device),
            shadows: [shadow(false), shadow(true)],
            motion: None,
            places: Places::default(),
            frame: None,
            counters: Counters::default(),
            strain: 1.0,
            warned: false,
        }
    }

    /// Whether a mesh can be drawn from its clusters now.
    pub(crate) fn ready(&self, mesh: usize) -> bool {
        self.pool.meshes.get(&mesh).is_some_and(pool::Mesh::ready)
    }

    /// Changes when the shadow of a mesh can have become finer.
    pub(crate) fn detail(&self, mesh: usize) -> u64 {
        self.pool.meshes.get(&mesh).map_or(0, |m| m.arrived)
    }

    /// Whether vertex colors cut holes.
    pub(crate) fn has_alpha(&self, mesh: usize) -> bool {
        self.pool.meshes.get(&mesh).is_some_and(|m| m.source.table.alpha)
    }

    fn tables(&self) -> Tables<'_> {
        Tables { tables: &self.pool.tables, pages: &self.pool.pages, wanted: &self.pool.wanted }
    }

    /// Takes in what the GPU counted: which pages it missed and how much room it needed.
    fn learn(&mut self, device: &wgpu::Device, frame: u64, wait: bool) {
        for Answer { counters: c, wanted, epoch, main } in self.gpu.answers(device, wait) {
            self.pool.wants(&wanted, epoch, frame);
            if main {
                self.counters = c;
            }
            let need = Room { nodes: c.nodes, clusters: c.clusters, visible: c.visible, triangles: c.triangles };
            let ahead = |v: u32| v.saturating_add(v / 4);
            // Before it is full: a frame without room would have holes.
            let fits = self.gpu.grow(
                device,
                Room {
                    nodes: ahead(need.nodes),
                    clusters: ahead(need.clusters),
                    visible: ahead(need.visible),
                    triangles: ahead(need.triangles),
                },
            );
            if !fits {
                self.strain = (self.strain * 1.25).min(256.0);
                if !std::mem::replace(&mut self.warned, true) {
                    log::warn!(
                        "virtual geometry: more clusters than one frame can hold; everything is drawn coarser than graphics.virtual_error ({need:?})"
                    );
                }
            } else if self.strain > 1.0 && self.gpu.relaxed(&need) {
                self.strain = (self.strain / 1.05).max(1.0);
            }
        }
    }
}

impl Renderer {
    /// Looks after the pages once a frame, before anything asks which meshes are ready.
    pub(crate) fn begin_virtual(&mut self, world: &World, wait: bool) {
        let rs = &world.render;
        let used = || (0..world.assets.mesh_count()).any(|i| world.assets.mesh_clusters(spark_core::MeshId(i as u32)).is_some());
        let Some(layouts) = self.virtual_layouts.as_ref().filter(|_| rs.virtual_geometry && used()) else {
            self.virtual_geometry = None;
            self.depth_pyramid = None;
            return;
        };
        let mut tool = self.virtual_geometry.take().unwrap_or_else(|| Box::new(VirtualGeometry::new(self, layouts)));
        let frame = world.time.frame;
        if tool.frame != Some(frame) || wait {
            tool.frame = Some(frame);
            tool.learn(&self.device, frame, false);
            tool.pool.sync(&self.device, &self.queue, &world.assets, u64::from(rs.virtual_memory) << 20);
            tool.pool.stream(&self.device, &self.queue, frame, wait);
        }
        self.virtual_geometry = Some(tool);
    }

    /// Decides what every view looks at and makes everything ready for [`Self::select_virtual`].
    pub(crate) fn plan_virtual(&mut self, world: &World, views: &Views) {
        let mut plan = std::mem::take(&mut self.virtual_plan);
        let Some(mut tool) = self.virtual_geometry.take() else {
            plan.begin(0);
            self.virtual_plan = plan;
            return;
        };
        plan.begin(tool.gpu.most_copies());
        self.collect_virtual(&mut plan, &mut tool, world, views);
        if !plan.is_empty() {
            self.prepare_virtual(&mut plan, &mut tool, world, views);
        }
        self.virtual_plan = plan;
        self.virtual_geometry = Some(tool);
    }

    fn collect_virtual(&self, plan: &mut Plan, tool: &mut VirtualGeometry, world: &World, views: &Views) {
        let rs = &world.render;
        let diagnostic = geometry_variant(rs.debug_view);
        plan.wire = diagnostic == VARIANT_WIREFRAME;
        // The diagnostics show what is behind, too.
        plan.twice = diagnostic == 0 && (self.shot.extra || self.occlusion_enabled());
        let error = rs.virtual_error * tool.strain;
        plan.views.push(view_record(&views.view_proj, &views.plain, views.eye, views.near, views.height, error));
        // The filter of the shadows is wider than two texels, so nobody sees an error of that size.
        let shade = 2.0 * rs.virtual_error.min(1.0) * tool.strain;
        for vp in &views.cascades {
            plan.views.push(view_record(vp, vp, Vec3::ZERO, 1.0, views.shadow_size, shade));
        }
        plan.lamps = plan.views.len() as u32;
        // In the order of their matrices, which is how the tiles name them.
        let mut lamps: Vec<_> = views.tiles.iter().collect();
        lamps.sort_by_key(|t| t.view);
        for tile in &lamps {
            let r = &views.lamps[tile.owner];
            let (_, area, vp) = self.lamp_shadows.target(r.lamp, tile.face);
            let eye = self.lamp_shadows.lamps[r.lamp].shape.position;
            plan.views.push(view_record(&vp, &vp, eye, LAMP_NEAR, area[2] as f32, shade));
        }
        let motion = !self.shot.extra && self.taa_output_size.is_some();
        if motion {
            tool.places.begin(world.time.frame);
        }
        let pixel = self.height as f32 / 1080.0;
        let VirtualGeometry { pool, places, .. } = tool;
        let mut extra = |c: &Candidate| -> Option<Extra> {
            let back = if motion { places.back(c.id, c.uniform.model) } else { None };
            let line = crate::outline::mask_color(c, pixel);
            if back.is_none() && line[3] == 0.0 {
                return None;
            }
            let [a, b, c_, d] = back.unwrap_or(Mat4::IDENTITY).to_cols_array_2d().map(|v| v.map(f32::to_bits));
            Some([a, b, c_, d, line.map(f32::to_bits), [flag(c.outline_through).to_bits(), u32::from(back.is_some()), 0, 0]])
        };
        for (index, c) in self.candidates.iter().enumerate().filter(|(_, c)| c.virt && !c.set) {
            let Some(mesh) = pool.meshes.get(&c.mesh) else { continue };
            let (loose, pad) = self.sway(c, c.radius * 2.0);
            let item = |flags, extra| Item { word: self.object_slots.slot(index as u32), count: 1, flags, pad, extra };
            if c.in_view {
                plan.add(0, c.key(), mesh, item(CAMERA | loose | self.cones(c, world, diagnostic), extra(c)));
            }
            for (i, _) in views.cascades.iter().enumerate().filter(|(i, _)| c.caster & (1 << i) != 0) {
                plan.add(1 + i as u32, c.shadow_key(), mesh, item(loose, None));
            }
            for tile in lamps.iter().filter(|_| c.light_caster) {
                let lamp = &self.lamp_shadows.lamps[views.lamps[tile.owner].lamp];
                if lamp.casts(c.id, c.center, c.radius, c.layers) && lamp.face_mask(c.center, c.radius) & (1 << tile.face) != 0 {
                    plan.add(plan.lamps + tile.view as u32, c.shadow_key(), mesh, item(loose, None));
                }
            }
        }
        for set in views.sets {
            let Some(c) = set.levels.first().map(|l| &self.candidates[l.candidate as usize]).filter(|c| c.virt) else { continue };
            let Some(mesh) = pool.meshes.get(&c.mesh) else { continue };
            let bounds = mesh.source.table.bounds;
            let reach = bounds.min.abs().max(bounds.max.abs()).length();
            let model = Mat4::from_cols_array_2d(&c.uniform.model);
            let scale = [model.x_axis, model.y_axis, model.z_axis].map(|a| a.truncate().length()).into_iter().fold(0.0, f32::max);
            let cones = self.cones(c, world, diagnostic);
            let look = extra(c);
            for cell in &set.cells {
                let Some(first) = self.instance_store.first(cell.cell.uid) else { continue };
                let (loose, pad) = self.sway(c, reach * scale * cell.cell.max_scale);
                let count = kept(cell.cell.items.len(), set.fade, cell.near);
                let item = |flags, extra| Item { word: DIRECT | first, count, flags, pad, extra };
                if cell.visible {
                    plan.add(0, c.key(), mesh, item(CAMERA | loose | cones, look));
                }
                for (i, _) in views.cascades.iter().enumerate().filter(|(i, _)| cell.cascades & (1 << i) != 0) {
                    plan.add(1 + i as u32, c.shadow_key(), mesh, item(loose, None));
                }
                for tile in lamps.iter().filter(|_| cell.lamps) {
                    let lamp = &self.lamp_shadows.lamps[views.lamps[tile.owner].lamp];
                    if lamp.casts(set.id, cell.center, cell.radius, set.layers)
                        && lamp.face_mask(cell.center, cell.radius) & (1 << tile.face) != 0
                    {
                        plan.add(plan.lamps + tile.view as u32, c.shadow_key(), mesh, item(loose, None));
                    }
                }
            }
        }
        plan.finish();
    }

    /// Whether nobody knows where the vertices of an object go, and how far the wind takes them at most.
    fn sway(&self, c: &Candidate, height: f32) -> (u32, f32) {
        if self.shader(c.shader).moves {
            return (LOOSE, 0.0);
        }
        // `spark_sway` in object.wgsl.
        let force = c.uniform.extra[0].hypot(c.uniform.extra[1]);
        (0, (force * 1.15).min(0.8) * 1.1 * height)
    }

    /// Whether clusters that turn away from the camera can be left out.
    fn cones(&self, c: &Candidate, world: &World, diagnostic: u16) -> u32 {
        let camera = self.shot.camera.unwrap_or(world.scene.camera);
        let m = Mat4::from_cols_array_2d(&c.uniform.model);
        let [x, y, z] = [m.x_axis, m.y_axis, m.z_axis].map(|a| a.truncate());
        let size = x.length();
        // The axis of a cone only turns with the object when it is not stretched.
        let even = (y.length() - size).abs().max((z.length() - size).abs()) < size * 1e-3
            && x.dot(y).abs().max(x.dot(z).abs()).max(y.dot(z).abs()) < size * size * 1e-3;
        let plain = c.variant & (VARIANT_DOUBLE_SIDED | VARIANT_MIRRORED) == 0 && c.uniform.extra[..2] == [0.0; 2];
        if diagnostic == 0 && camera.ortho.is_none() && even && plain && !self.shader(c.shader).moves { CONES } else { 0 }
    }

    fn prepare_virtual(&mut self, plan: &mut Plan, tool: &mut VirtualGeometry, world: &World, views: &Views) {
        let (device, queue) = (&self.device, &self.queue);
        let shape = plan.shape();
        tool.gpu.upload(device, queue, &plan.items, &plan.views);
        tool.gpu.grow(device, plan.guess());
        let size = self.scene_target.as_ref().map_or((1, 1), |t| t.size);
        if self.depth_pyramid.as_ref().is_none_or(|p| p.size != size) {
            self.depth_pyramid = plan.twice.then(|| Pyramid::new(device, size));
        }
        let pyramid = self.depth_pyramid.as_ref().filter(|_| plan.twice);
        let before = pyramid.and_then(|p| p.matrix);
        let mut params = Params {
            now: views.view_proj.to_cols_array_2d(),
            before: before.unwrap_or_default().to_cols_array_2d(),
            eye: views.eye.extend(1.0).to_array(),
            pyramid: [size.0 as f32 * 0.5, size.1 as f32 * 0.5, pyramid.map_or(0.0, |p| p.levels.len() as f32), 0.0],
            ..Default::default()
        };
        let objects = Some([&self.object_buffer, &self.object_visible_buffer, &self.instance_store.buffer]);
        if views.wait {
            // A still picture is all there is: it waits until everything it wants is there.
            for _ in 0..STILL_ROUNDS {
                let room = tool.gpu.room;
                tool.gpu.prepare(device, queue, &shape, params);
                let mut own =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark virtual geometry still") });
                tool.gpu.select(device, &mut own, &shape, &tool.tables(), None, objects);
                let (pages, epoch) = (tool.pool.count(), tool.pool.epoch);
                tool.gpu.ask(device, &mut own, (&tool.pool.wanted, pages), epoch, !self.shot.extra);
                queue.submit([own.finish()]);
                tool.learn(device, world.time.frame, true);
                tool.pool.stream(device, queue, world.time.frame, true);
                if tool.pool.stats.uploaded == 0 && tool.gpu.room == room {
                    break;
                }
            }
        }
        params.pyramid[3] = flag(before.is_some());
        tool.gpu.prepare(device, queue, &shape, params);
        if plan.batches.iter().any(|b| b.moving) {
            self.ensure_virtual_motion(tool);
        }
        let Some(layouts) = &self.virtual_layouts else { return };
        let b = &tool.gpu.buffers;
        let entries: Vec<_> =
            [&self.object_buffer, &self.object_visible_buffer, &self.instance_store.buffer, &b.visible, &tool.pool.pages, &b.items]
                .iter()
                .enumerate()
                .map(|(i, buffer)| wgpu::BindGroupEntry { binding: i as u32, resource: buffer.as_entire_binding() })
                .collect();
        plan.group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark virtual draws"),
            layout: &layouts.group,
            entries: &entries,
        }));
    }

    /// The GPU chooses the clusters of every view for the first time around.
    pub(crate) fn select_virtual(&self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(tool), plan) = (&self.virtual_geometry, &self.virtual_plan) else { return };
        let pyramid = self.depth_pyramid.as_ref().filter(|_| plan.twice).map(|p| &p.whole);
        let objects = [&self.object_buffer, &self.object_visible_buffer, &self.instance_store.buffer];
        tool.gpu.select(&self.device, encoder, &plan.shape(), &tool.tables(), pyramid, Some(objects));
    }

    /// The pipeline that draws moving clusters into the velocities of temporal antialiasing (`motion.rs`).
    fn ensure_virtual_motion(&self, tool: &mut VirtualGeometry) {
        let format = self.velocity_format();
        let Some(layouts) = self.virtual_layouts.as_ref().filter(|_| tool.motion.as_ref().is_none_or(|m| m.0 != format)) else { return };
        let own = format!("{}{FETCH}", spark_core::shader::OBJECT).replace("@group(1)", "@group(2)");
        let taa = &self.built_in_post_data[PostFxKind::Taa as usize].source;
        let module = wgsl(&self.device, "spark virtual motion", format!("{taa}{own}{}", include_str!("shaders/virtual_motion.wgsl")));
        let label = Some("spark virtual motion");
        let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[Some(&self.post_layout), Some(&self.shader_layout), Some(&layouts.group)],
            immediate_size: 0,
        });
        let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("virtual_motion_vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("motion_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        tool.motion = Some((format, pipeline));
    }

    /// After the first half of the picture: chooses again what the depth of the last frame had hidden.
    pub(crate) fn select_virtual_late(&mut self, encoder: &mut wgpu::CommandEncoder, view_proj: Mat4) {
        let (Some(tool), Some(target), Some(pyramid)) = (&self.virtual_geometry, &self.scene_target, &mut self.depth_pyramid) else {
            return;
        };
        let depth = target.msaa.as_ref().map_or(&target.depth_view, |m| &m.3);
        tool.gpu.build_pyramid(&self.device, encoder, depth, target.samples > 1, pyramid);
        pyramid.matrix = Some(view_proj);
        tool.gpu.select(&self.device, encoder, &self.virtual_plan.shape(), &tool.tables(), Some(&pyramid.whole), None);
    }

    /// Asks the GPU what it did, and tells what it did a moment ago.
    pub(crate) fn finish_virtual(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World) -> VirtualStats {
        let extra = self.shot.extra;
        let Some(tool) = &mut self.virtual_geometry else { return VirtualStats::default() };
        let plan = &self.virtual_plan;
        if !plan.is_empty() {
            let (pages, epoch) = (tool.pool.count(), tool.pool.epoch);
            tool.gpu.ask(&self.device, encoder, (&tool.pool.wanted, pages), epoch, !extra);
        } else if !extra {
            tool.counters = Counters::default();
        }
        let (c, p) = (tool.counters, tool.pool.stats);
        VirtualStats {
            meshes: p.meshes,
            objects: plan.seen.0,
            clusters: c.camera[0],
            triangles: c.camera[1],
            full_triangles: plan.seen.1,
            late_clusters: c.late,
            shadow_clusters: c.shadows[0],
            shadow_triangles: c.shadows[1],
            pages: p.pages,
            resident_pages: p.resident,
            wanted_pages: p.wanted,
            missing_pages: p.missing,
            page_bytes: p.used_bytes,
            budget_bytes: u64::from(world.render.virtual_memory) << 20,
            buffer_bytes: tool.pool.bytes() + tool.gpu.bytes(),
            upload_bytes: p.uploaded,
            pixel_error: world.render.virtual_error * tool.strain,
        }
    }

    // ─── Draws ───

    /// The draws of the picture, for whoever prepares materials.
    pub(crate) fn virtual_color_batches(plan: &Plan) -> impl Iterator<Item = &Batch3> {
        plan.batches.iter().filter(|b| b.view == 0).map(|b| &b.draw)
    }

    /// Batches of a view with the place of their arguments.
    fn virtual_draws(&self, view: u32) -> impl Iterator<Item = (u32, &Batch)> {
        self.virtual_plan.batches.iter().enumerate().filter(move |(_, b)| b.view == view).map(|(i, b)| (i as u32, b))
    }

    fn draw_virtual_batch(&self, pass: &mut wgpu::RenderPass<'_>, tool: &VirtualGeometry, late: bool, batch: u32) {
        let count = self.virtual_plan.batches.len() as u32;
        pass.draw_indexed_indirect(&tool.gpu.buffers.args, args_at(late, count, batch));
    }

    /// The clusters of the picture that were chosen the first or the second time. Group 0 is set.
    pub(crate) fn draw_virtual(&self, pass: &mut wgpu::RenderPass<'_>, late: bool, look: Look<'_>) {
        let mut traced = false;
        self.draw_virtual_surfaces(pass, late, look.nearest, |pass, b| {
            let key = (self.scene_format, b.variant | VARIANT_VIRTUAL | look.diagnostic, look.samples);
            self.lit_pipeline(pass, b.shader, key, look, &mut traced)
        });
        if traced {
            pass.set_bind_group(0, look.frame, &[]);
        }
    }

    /// What the rays start from, as far as the depth of the last frame did not hide it.
    pub(crate) fn draw_virtual_for_rays(&self, pass: &mut wgpu::RenderPass<'_>, nearest: bool, format: wgpu::TextureFormat) {
        self.draw_virtual_surfaces(pass, false, nearest, |_, b| {
            let key = (format, b.variant | VARIANT_VIRTUAL | VARIANT_TRACE_SURFACE, 1);
            self.try_pipeline(b.shader, key).or_else(|| self.try_pipeline(ShaderRef::Default, key))
        });
    }

    fn draw_virtual_surfaces<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'_>,
        late: bool,
        nearest: bool,
        mut pipeline: impl FnMut(&mut wgpu::RenderPass<'_>, &Batch3) -> Option<&'a wgpu::RenderPipeline>,
    ) {
        let (Some(tool), Some(group)) = (&self.virtual_geometry, &self.virtual_plan.group) else { return };
        pass.set_index_buffer(tool.gpu.buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (i, Batch { draw: b, .. }) in self.virtual_draws(0) {
            let Some(pipe) = pipeline(pass, b) else {
                log::error!("scene: missing pipeline for virtual geometry, shader {:?} variant {}", b.shader, b.variant);
                continue;
            };
            pass.set_pipeline(pipe);
            pass.set_bind_group(1, group, &[]);
            pass.set_bind_group(2, self.material_group(b, nearest), &[]);
            pass.set_bind_group(3, self.surface_resources(b), &[]);
            self.draw_virtual_batch(pass, tool, late, i);
        }
    }

    /// The clusters that cast into a cascade of the sun.
    pub(crate) fn draw_virtual_cascade(&self, pass: &mut wgpu::RenderPass<'_>, cascade: usize, nearest: bool) {
        self.draw_virtual_shadow(pass, 1 + cascade as u32, nearest);
    }

    /// The clusters that cast into a tile of a lamp.
    pub(crate) fn draw_virtual_lamp(&self, pass: &mut wgpu::RenderPass<'_>, tile: &LampTile, nearest: bool) {
        self.draw_virtual_shadow(pass, self.virtual_plan.lamps + tile.view as u32, nearest);
    }

    fn draw_virtual_shadow(&self, pass: &mut wgpu::RenderPass<'_>, view: u32, nearest: bool) {
        let (Some(tool), Some(group)) = (&self.virtual_geometry, &self.virtual_plan.group) else { return };
        for (i, Batch { draw: b, .. }) in self.virtual_draws(view) {
            let masked = b.variant == SHADOW_MASK;
            pass.set_pipeline(&tool.shadows[usize::from(masked)]);
            pass.set_bind_group(1, group, &[]);
            if masked {
                pass.set_bind_group(2, self.material_group(b, nearest), &[]);
            }
            pass.set_index_buffer(tool.gpu.buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
            self.draw_virtual_batch(pass, tool, false, i);
        }
    }

    /// Velocities of the objects that moved. Groups 0 and 1 are those of the pass.
    pub(crate) fn draw_virtual_motion(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some((_, pipeline)) = self.virtual_geometry.as_ref().and_then(|t| t.motion.as_ref()) else { return };
        self.draw_virtual_again(pass, pipeline, |b| b.moving);
    }

    /// Whether the mask of the outlines needs clusters.
    pub(crate) fn has_virtual_outlines(&self) -> bool {
        self.virtual_plan.group.is_some() && self.virtual_plan.batches.iter().any(|b| b.view == 0 && b.outlined)
    }

    pub(crate) fn draw_virtual_outlines(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline) {
        self.draw_virtual_again(pass, pipeline, |b| b.outlined);
    }

    /// The clusters of some draws of the picture once more, both times around, with the group as number 2.
    fn draw_virtual_again(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline, which: impl Fn(&Batch) -> bool) {
        let (Some(tool), Some(group)) = (&self.virtual_geometry, &self.virtual_plan.group) else { return };
        // Edges are no triangles.
        if self.virtual_plan.wire || !self.virtual_draws(0).any(|(_, b)| which(b)) {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(2, group, &[]);
        pass.set_index_buffer(tool.gpu.buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (i, _) in self.virtual_draws(0).filter(|(_, b)| which(b)) {
            self.draw_virtual_batch(pass, tool, false, i);
            if self.virtual_plan.late() {
                self.draw_virtual_batch(pass, tool, true, i);
            }
        }
    }

    /// Layout of the clusters for passes with pipelines of their own.
    pub(crate) fn virtual_group_layout(&self) -> Option<&wgpu::BindGroupLayout> {
        self.virtual_layouts.as_ref().map(|l| &l.group)
    }

    /// The world moved to keep the camera near zero.
    pub(crate) fn shift_virtual(&mut self, by: Vec3) {
        let Some(tool) = &mut self.virtual_geometry else { return };
        for model in tool.places.before.values_mut().chain(tool.places.now.values_mut()) {
            for (at, by) in model[3].iter_mut().zip(by.to_array()) {
                *at += by;
            }
        }
    }

    /// The last picture shows something else.
    pub(crate) fn forget_virtual_places(&mut self) {
        if let Some(tool) = &mut self.virtual_geometry {
            tool.places = Places::default();
        }
    }
}

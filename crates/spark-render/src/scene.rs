//! The 3D scene pass: culling, batching, shadow passes and the main color pass.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use spark_core::material::{BlendMode, MapUvs};
use spark_core::{Mat4, ObjectId, ShaderKind, TextureFilter, Vec3, World};

use crate::assets::NormalMaps;
use crate::clusters::build_clusters;
use crate::consts::*;
use crate::culling::*;
use crate::gi_probes::voxel_objects;
use crate::gpu_util::*;
use crate::instancing::{Level, MAX_LEVELS, SetDraw, SetView, shadow_draw, visible_cells};
use crate::lamp_shadows::LampCaster;
use crate::lighting::*;
use crate::occlusion::hidden as hidden_by;
use crate::pass_graph::{FrameGraph, ScenePassKind, ScenePasses};
use crate::renderer::*;
use crate::residency::{InstanceWrites, Mixed};
use crate::resources::*;
use crate::stats::*;
use crate::texture_stream::Wants;
use crate::uniforms::*;

/// A camera that moves farther than this in one frame (metres) or turns more than about 45 degrees has cut to another shot.
const CAMERA_CUT_DISTANCE: f32 = 10.0;
const CAMERA_CUT_COS: f32 = 0.7;

/// A mesh to draw for an object: one normally, two while levels of detail swap, one per level for an instance set.
#[derive(Clone, Copy)]
struct Pick {
    mesh: usize,
    /// Cross-fade in the top byte (`spark_load_object`).
    fade: u32,
    /// Distance where the level of a set begins.
    near: f32,
}

/// Glass and temporal antialiasing of blended surfaces share the split before transparency.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScenePhase {
    Opaque,
    Transparent,
}

/// Moves the image by a part of a pixel (clip space).
fn taa_shift(frame: u64, size: (u32, u32), output: (u32, u32)) -> Mat4 {
    let halton = |mut i: u64, base: u64| {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r - 0.5
    };
    // Eight samples for each pixel of the finished image, however few of them one frame has.
    let per_sample = (output.0 as f32 * output.1 as f32) / (size.0 as f32 * size.1 as f32).max(1.0);
    let i = frame % (8.0 * per_sample.clamp(1.0, 4.0)).ceil() as u64 + 1;
    let offset = Vec3::new(halton(i, 2) * 2.0 / size.0 as f32, halton(i, 3) * 2.0 / size.1 as f32, 0.0);
    Mat4::from_translation(offset)
}

/// How the color pass draws solid surfaces.
#[derive(Clone, Copy)]
pub(crate) struct Look<'a> {
    pub(crate) diagnostic: u16,
    pub(crate) samples: u32,
    pub(crate) nearest: bool,
    /// Bind group 0, before and after.
    pub(crate) frame: &'a wgpu::BindGroup,
    /// The same with what the rays found.
    pub(crate) traced: Option<&'a wgpu::BindGroup>,
}

impl Renderer {
    /// Validate the color pass and any single-sample probe captures before issuing either one.
    fn prepare_surfaces(
        &mut self,
        world: &World,
        candidates: &mut [Candidate],
        gpu: bool,
        capturing: bool,
        samples: u32,
        diagnostic: u16,
    ) -> Result<(), String> {
        use std::collections::hash_map::Entry;
        let mut selected = HashMap::new();
        for c in candidates.iter_mut().filter(|c| c.in_view || c.set || gpu || capturing) {
            // The skinning pass writes slot 0 in bind-pose order. Slot 1 is
            // immutable fabric data on the same per-instance mesh.
            let alternate = c.sheen_maps != [None; 2]
                && c.uniform.terrain[0] == 0.0
                && self.meshes.get(c.mesh).and_then(Option::as_ref).is_some_and(|mesh| mesh.sheen_uvs.is_some());
            (c.shader, c.variant) = match selected.entry((c.shader, c.variant, alternate)) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let mut variant = c.variant;
                    if alternate && c.shader == ShaderRef::Default {
                        variant |= VARIANT_SHEEN_UVS;
                    }
                    let shader = self.surface_pipeline(c.shader, (self.scene_format, variant | diagnostic, samples))?;
                    // A rejected custom shader falls back to the full built-in material.
                    if alternate && shader == ShaderRef::Default && c.shader != shader {
                        variant |= VARIANT_SHEEN_UVS;
                        self.surface_pipeline(shader, (self.scene_format, variant | diagnostic, samples))?;
                    }
                    // The capture skips transparent batches and always draws at one sample per pixel.
                    // A valid MSAA shader may still need the default for this pass only.
                    if capturing && (samples != 1 || diagnostic != 0) && c.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) == 0 {
                        self.surface_pipeline(shader, (self.scene_format, variant, 1))?;
                    }
                    *entry.insert((shader, variant))
                }
            };
            // The plain pipeline stays: until the clusters are there, and wherever they cannot be drawn.
            c.virt = c.virt && {
                let key = (self.scene_format, c.variant | VARIANT_VIRTUAL | diagnostic, samples);
                self.ensure_shader_pipeline(c.shader, key)
            };
            // Only the built-in surface has two free shader slots. Decide *after* pipeline
            // fallback so a failed game shader still renders the original imported material.
            if c.shader == ShaderRef::Default {
                c.uniform.pbr[3] += 16.0 * flag(c.sheen_maps[0].is_some()) + 32.0 * flag(c.sheen_maps[1].is_some());
                if c.sheen_maps != [None; 2] {
                    c.uniform.set_sheen_uv(world.scene[c.id].material.sheen_uv(), alternate);
                }
            } else {
                c.sheen_maps = [None; 2];
            }
        }
        Ok(())
    }

    /// A new level or a restart: what is shared by all cameras shows the old one. Called before anything is drawn.
    pub(crate) fn begin_level(&mut self, world: &World) {
        let level = crate::probes::level_key(world);
        if level == self.seen_level {
            self.follow_origin(world.origin.at());
            return;
        }
        if self.seen_level.0 != 0 && self.seen_level.0 != level.0 {
            self.forget_world_assets();
        }
        self.seen_level = level;
        self.origin = world.origin.at();
        self.level_fresh = true;
        self.mirrors.known = None;
        self.views.clear();
        self.view_mirrors.clear();
        self.object_slots = Default::default();
        self.object_mirror.clear();
        self.instance_store.clear();
        self.lamp_shadows.clear();
        self.probes.level_changed();
        self.gi_probes.level_changed();
    }

    /// The world moved to keep the camera near zero ([`spark_core::origin`]): the pictures of the last frame stay true
    /// once the places they were taken from have moved along.
    fn follow_origin(&mut self, origin: Vec3) {
        let by = self.origin - origin;
        if by == Vec3::ZERO {
            return;
        }
        self.origin = origin;
        shift_history(&mut self.camera_history, &mut self.last_camera, by);
        self.shift_virtual(by);
        for view in self.views.values_mut() {
            view.shift(by);
        }
        if let Some(taa) = &mut self.taa {
            taa.motion.shift(by);
        }
        // The depth it was made from cannot be moved; one frame draws without its help.
        self.forget_occlusion();
        self.shift_rays(by);
        self.probes.shift(by);
        self.gi_probes.shift(by);
    }

    /// Draws the scene. `Err` when the frame cannot be drawn safely (see `check_instance_budget`), instead of
    /// recording an invalid draw.
    pub(crate) fn draw_scene(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        world: &World,
        wait_for_probes: bool,
    ) -> Result<FrameStats, String> {
        self.begin_level(world);
        let extra = self.shot.extra;
        let level_changed = !extra && std::mem::take(&mut self.level_fresh);
        if !extra {
            self.probes.begin_frame();
        }
        self.streaming = world.render.texture_budget > 0;
        self.sync_assets(&world.assets, world.time.frame);
        self.whole_textures(world);
        self.sync_shaders(&world.assets);
        let still = wait_for_probes || self.still;
        self.begin_virtual(world, still);
        let rs = &world.render;
        let diagnostic = geometry_variant(rs.debug_view);
        let geometry = diagnostic != 0;
        // Automatic exposure: poll last frame's meter and adapt before this frame's numbers are written. The result
        // reaches the shaders through the frame block (`fog_height.z`) and the `auto_exposure` post pass.
        if level_changed {
            self.exposure.forget();
        }
        let camera = self.shot.camera.unwrap_or(world.scene.camera);
        self.postfx = spark_core::zones::effects_at(&rs.postfx, &world.post_zones, camera.position);
        if let Some(table) = self.postfx.lut.and_then(|l| l.texture) {
            self.whole_texture(&world.assets, table);
        }
        if extra {
            // The history of moving objects is kept for the main camera only.
            self.postfx.fxaa |= std::mem::take(&mut self.postfx.taa);
            if self.shot.no_effects {
                self.postfx = Default::default();
            }
        }
        self.exposure_begin(self.postfx.auto_exposure.clone().as_ref(), world.time.dt);
        let samples = self.supported_samples(rs.msaa.max(1));
        self.ensure_scene_target(
            self.shot.internal.unwrap_or_else(|| rs.internal_size_at(self.width, self.height, self.scale(rs))),
            samples,
        );
        let Some(internal) = self.scene_target.as_ref().map(|t| t.size) else { return Err("scene target not initialized".into()) };
        self.taa_output_size = self.preflight_taa(world, internal);
        let taa = self.taa_output_size.is_some();
        if !taa {
            self.taa = None;
        }
        self.ssr.sync(
            &self.device,
            !geometry && self.shot.mirror.is_none() && (rs.ssr > 0.0 || rs.ssgi > 0.0 || rs.contact_shadows > 0.0),
            internal,
            self.scene_format,
        );
        self.begin_rays(world, !geometry, extra || self.shot.mirror.is_some(), internal);
        if self.rays().light && rs.rt_ao > 0.0 {
            self.postfx.ssao = None; // the same shadow twice
        }
        // Culling phase 2: the previous frame's depth, reduced and read back, becomes the pyramid `occluded` tests
        // against below. A failed readback only costs this frame's occlusion, never the frame.
        if let Err(err) = self.occlusion_begin() {
            log::warn!("occlusion readback failed, drawing without phase 2 this frame: {err}");
        }
        // The GPU cull pass reads its two counters a frame later: poll them without waiting, then build this frame.
        if !extra {
            self.gpu_cull.begin_frame(&self.device);
        }
        if geometry {
            // Count hidden layers too. Neither the old depth pyramid nor a compacted indirect draw
            // may reject them. The diagnostic has no valid depth to leave for a subsequent lit frame.
            self.forget_occlusion();
            self.gpu_cull.clear_frame();
        }

        let scene = &world.scene;
        let cam = &camera;
        let aspect = self.width as f32 / self.height as f32;
        let (view, mut plain_proj) = (cam.view(), cam.render_projection(aspect));
        let mirror = self.shot.mirror;
        if let Some(plane) = mirror.and_then(|m| self.mirrors.planes.get(m as usize)) {
            plain_proj = crate::mirrors::clipped(plain_proj, view, plane);
        }
        if !extra {
            self.mirrors.known.get_or_insert_default().clear();
        }
        // A new level or a restart: shadow cubes and the temporal history show the old one. A camera cut: the history.
        let forward = view.inverse().transform_vector3(Vec3::NEG_Z).normalize_or_zero();
        let cut = self.last_camera.is_some_and(|(p, f)| p.distance(cam.position) > CAMERA_CUT_DISTANCE || f.dot(forward) < CAMERA_CUT_COS);
        if level_changed {
            self.forget_history();
            // The depth in hand was rendered for another level's camera: nothing is culled until one is recorded.
            self.forget_occlusion();
            self.ssr.forget();
            self.ssgi.forget();
            self.cloud_view.forget();
            self.forget_rays();
        } else if cut {
            self.forget_history();
            self.forget_occlusion();
            self.ssr.forget();
            self.ssgi.forget();
            self.cloud_view.forget();
            self.forget_rays();
        }
        self.last_camera = Some((cam.position, forward));
        // World matrices + visibility of every object in one O(n) pass (interpolated bodies).
        let mut mats = std::mem::take(&mut self.world_matrices);
        let mut vis = std::mem::take(&mut self.world_visible);
        scene.compute_world_transforms(world.time.alpha(), &mut mats, &mut vis);
        let mut due_probes = Vec::new();
        if !extra {
            self.probes.prepare(world, &mats, &vis);
            self.probes.advance(&self.device, &self.queue, world, wait_for_probes);
            due_probes.extend(self.probes.due(world));
        }
        let capturing = !due_probes.is_empty();
        if !extra {
            self.skin_models(encoder, world, capturing);
        }
        // Temporal antialiasing: a sub-pixel shift that changes every frame (Halton points).
        let output = self.taa_output_size.unwrap_or(internal);
        let shift = if taa { taa_shift(world.time.frame, internal, output) } else { Mat4::IDENTITY };
        let proj = shift * plain_proj;
        let view_proj = proj * view;
        let planes = frustum_planes(&view_proj);
        let sun = scene.sun.color.to_linear();
        let si = scene.sun.intensity;
        let (fog_color, fog) = match scene.fog {
            Some(f) => (f.color.to_linear(), [f.near, f.far, 1.0, world.render.volumetric_light.max(0.0)]),
            None => ([0.0; 4], [0.0; 4]),
        };

        // Compare the opaque scene with the final composite for TAA. Reuse the glass copy, but never
        // allocate or build a refraction mip chain for ordinary alpha/additive effects.
        let mut glass = false;
        let mut water = false;
        let mut blended = false;
        for (id, obj) in scene.iter() {
            if obj.mesh.is_some() && vis[id.index() as usize] && obj.material.is_transparent() {
                blended = true;
                if obj.material.transmission > 0.0 {
                    glass = true;
                    water |= obj.material.shader.is_some();
                }
            }
        }
        // Layers are stored before the depth test of the pipeline: they need the depth of the solid scene as an image.
        let layered = !geometry
            && blended
            && rs.transparent_layers > 0
            && self.layers.as_mut().is_some_and(|layers| {
                if layers.reserve(&self.device, internal, rs.transparent_layers) {
                    self.frame_group_epoch += 1;
                }
                true
            });
        if rs.transparent_layers == 0
            && let Some(layers) = &mut self.layers
        {
            layers.release();
        }
        let transmission_on = !geometry && (glass || layered || (taa && blended));
        self.transmission.sync(&self.device, transmission_on, glass, water || layered, internal, self.scene_format);
        let SelectedLights { mut lights, dropped: lights_dropped, shadows: shadow_requests, pictures } =
            collect_lights(scene, cam.position, &mats, &vis, &planes);
        let light_count = lights.len();
        // Diffuse probes: the bounce light of the whole scene, including geometry past the screen edge. Only opaque
        // meshes are solid to a probe ray; a transparent one lets light through and is left out.
        let diffuse_gi = if extra {
            // The probes follow the main camera; the others read what it left.
            Default::default()
        } else if rs.gi_probes.is_some() || !rs.gi_volumes.as_slice().is_empty() {
            let started = spark_core::clock::Instant::now();
            let objects = voxel_objects(scene, &mats, &vis);
            let mut work = self.gi_probes.sync(
                &self.queue,
                rs,
                world.time.frame,
                cam.position,
                &objects,
                scene.sun.direction.normalize_or(Vec3::NEG_Y),
                [sun[0] * si, sun[1] * si, sun[2] * si],
            );
            work.cpu = started.elapsed();
            work
        } else {
            self.gi_probes.off();
            Default::default()
        };
        let stale_images = self.images.begin(&world.assets);
        for (light, cookie, profile) in pictures {
            let mut layer = |t: Option<spark_core::TextureId>| {
                t.and_then(|t| self.images.layer(&self.device, &self.queue, &world.assets, t)).map_or(0, |l| l + 1)
            };
            let layers = [layer(cookie), layer(profile)];
            lights[light].extra[1..3].copy_from_slice(&layers);
        }
        if self.decals.sync(&self.device, &self.queue, &mut self.images, stale_images, world) && !self.decals.records.is_empty() {
            self.queue.write_buffer(&self.records_buffer, LAMP_FACE_BYTES, bytemuck::cast_slice(&self.decals.records));
        }
        let fog_zones = crate::decals::fog_records(world, cam.position);
        if !fog_zones.is_empty() {
            self.queue.write_buffer(&self.records_buffer, LAMP_FACE_BYTES + crate::decals::DECAL_BYTES, bytemuck::cast_slice(&fog_zones));
        }
        // Shadow maps of lamps (light.shadows = true), the closest `light_shadows` of them.
        let light_max = (rs.light_shadows as usize).min(MAX_SHADOWED);
        let max_texture = self.device.limits().max_texture_dimension_2d;
        let light_size = rs.light_shadow_size.clamp(64, max_texture.min(2048));
        self.assign_ray_lamps(&shadow_requests);
        self.lamp_shadows.assign(shadow_requests, light_max, light_size, max_texture, &mut lights);
        self.lamp_shadows.prepare(&self.device, encoder);
        if !self.lamp_shadows.faces.is_empty() {
            self.queue.write_buffer(&self.records_buffer, 0, bytemuck::cast_slice(&self.lamp_shadows.faces));
        }

        // Sun shadow map.
        let max_dim = self.device.limits().max_texture_dimension_2d;
        let shadow_size = rs.shadow_size.clamp(256, max_dim.min(8192));
        let shadows = rs.shadows && si > 0.0 && rs.shadow_distance > 0.0;
        let cascade_count = if shadows { rs.shadow_cascades.clamp(1, MAX_CASCADES as u32) } else { 1 };
        if shadows && self.shadow.as_ref().is_none_or(|m| m.size != shadow_size || m.layers.len() as u32 != cascade_count) {
            self.shadow = Some(shadow_map(&self.device, shadow_size, cascade_count));
            self.frame_group_epoch += 1;
        } else if !shadows {
            self.shadow = None;
        }
        let sky = scene.sky.filter(|_| self.shot.background.is_none());
        let sky_cube = sky.and_then(|s| s.cubemap).map(|c| c.0 as usize).filter(|&c| c < self.cubemaps.len());
        let sky_cube_id = sky.and_then(|s| s.cubemap).filter(|c| (c.0 as usize) < self.cubemaps.len());
        // The prefiltered sky (irradiance / specular cubes) is regenerated when the sky changes;
        // its generation is part of the bind group key. Do this before the key is compared.
        self.sync_ibl(&world.assets, sky, sky_cube_id, world.time.frame);
        let water = spark_core::water::nearest(world, cam.position).filter(|_| mirror.is_none());
        let seen = crate::clouds::Sky {
            camera: cam.position,
            to_sun: -scene.sun.direction.normalize_or(Vec3::NEG_Y),
            sun: [sun[0] * si, sun[1] * si, sun[2] * si],
            visible: plain_proj.w_axis.w < 0.5 && !water.is_some_and(|w| w.under),
        };
        let cloud_shadow = self.prepare_clouds(world, &seen, geometry);
        self.prepare_lightmap(world);
        let key = (
            self.shadow.as_ref().map(|m| m.size * 8 + m.layers.len() as u32),
            sky_cube,
            (self.lamp_shadows.generation << 32) | self.images.generation,
            self.ibl.generation,
            (self.ssr.generation << 32) | (self.ssgi.generation & 0xffff_ffff),
            self.transmission.generation,
            self.frame_group_epoch,
            (layered, self.tracer.as_ref().map_or(0, |t| t.generation)),
        );
        if key != self.frame_group_key {
            let shadow_view = self.shadow.as_ref().map_or(&self.shadow_dummy.view, |m| &m.view);
            let sky_view = sky_cube.map_or(&self.sky_dummy.view, |c| &self.cubemaps[c].view);
            let light_shadow_view = self.lamp_shadows.view().unwrap_or(&self.light_shadow_dummy.view);
            let group =
                |layout: &wgpu::BindGroupLayout, layers: Option<&wgpu::Buffer>, rays: Option<(&wgpu::Buffer, &wgpu::TextureView)>| {
                    frame_bind_group(
                        &self.device,
                        layout,
                        &self.frame_buffer,
                        &self.lights_buffer,
                        &self.clusters_buffer,
                        shadow_view,
                        &self.shadow_sampler,
                        sky_view,
                        &self.sky_sampler,
                        light_shadow_view,
                        &self.ibl.diffuse.view,
                        &self.ibl.specular.view,
                        &self.ibl.lut,
                        self.ssr.views(),
                        &self.records_buffer,
                        &self.images.view,
                        (&self.probes.buffer, &self.probes.view),
                        self.ssgi.view(),
                        (self.transmission.view(), self.transmission.depth_view()),
                        self.gi_probes.bindings(),
                        self.mirrors.view(),
                        self.clouds.as_ref().map_or(&self.cloud_shadow_off, |c| &c.shadow_view),
                        &self.lightmaps.view,
                        layers,
                        rays,
                    )
                };
            let layered_group = self.layers.as_ref().filter(|_| layered).map(|l| group(&l.frame_layout, l.buffer(), None));
            let traced_group =
                self.tracer.as_ref().and_then(|t| t.image().map(|image| group(&t.frame_layout, None, Some((&t.info, image)))));
            self.frame_bind_group = group(&self.frame_layout, None, None);
            self.layered_bind_group = layered_group;
            if let Some(tracer) = &mut self.tracer {
                tracer.frame_group = traced_group;
            }
            // A capture has its own camera and light list, including lamps behind the main camera.
            self.probe_frame_bind_group = frame_bind_group(
                &self.device,
                &self.frame_layout,
                &self.probe_frame_buffer,
                &self.probes.lights,
                &self.probes.clusters,
                shadow_view,
                &self.shadow_sampler,
                sky_view,
                &self.sky_sampler,
                light_shadow_view,
                &self.ibl.diffuse.view,
                &self.ibl.specular.view,
                &self.ibl.lut,
                self.ssr.views(),
                &self.records_buffer,
                &self.images.view,
                (&self.probes.buffer, &self.probes.view),
                self.ssgi.view(),
                (self.transmission.view(), self.transmission.depth_view()),
                self.gi_probes.bindings(),
                self.mirrors.view(),
                self.clouds.as_ref().map_or(&self.cloud_shadow_off, |c| &c.shadow_view),
                &self.lightmaps.view,
                None,
                None,
            );
            self.frame_group_key = key;
        }
        let cascades = if shadows {
            sun_cascades(cam, aspect, scene.sun.direction, rs.shadow_distance, shadow_size, cascade_count as usize)
        } else {
            vec![(Mat4::IDENTITY, f32::MAX, 0.0)]
        };
        // (view-projection, end, texel) of cascade `i`; the last one stands for those that do not exist.
        let cascade = |i: usize| cascades[i.min(cascades.len() - 1)];
        let texel_world = cascades[0].2;

        let t = &world.time;
        let (probes, probes_info) = self.gi_probes.frame_params();
        // Only a new frame moves the read side of history. An editor redraw of the same frame stores its latest
        // camera for the next one, just as the temporal color, depth and object transforms do.
        let plain = plain_proj * view;
        self.plain_view_proj = plain;
        self.plain_ortho = plain_proj.w_axis.w > 0.5;
        if self.camera_history.is_none_or(|(f, _, _)| f != t.frame) {
            self.prev_view_proj = self.camera_history.map_or(plain, |(_, vp, _)| vp);
            // The image and depth copied for SSR / SSGI / contact shadows were drawn with the frame's own jitter.
            self.history_view_proj = self.camera_history.map_or(view_proj, |(_, _, vp)| vp);
        }
        self.camera_history = Some((t.frame, plain, view_proj));
        // The history image and depth were drawn with last frame's jitter, `prev_view_proj` carries this frame's: the
        // two matrices differ by a clip-space translation only, so that translation is all the shaders need to
        // reproject into the history exactly. (Two full history matrices would not fit the frame block's budget.)
        let prev_uniform = shift * self.prev_view_proj;
        let history_shift = (self.history_view_proj * prev_uniform.inverse()).w_axis.truncate();
        // A temporal upscale needs the textures of the full size: that is what the samples add up to.
        let footprint = internal.0 as f32 / output.0.max(internal.0).max(1) as f32;
        let mut frame = FrameUniform {
            view_proj: view_proj.to_cols_array_2d(),
            view: view.to_cols_array_2d(),
            proj: proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            camera_pos: cam.position.extend(1.0).to_array(),
            camera: [cam.near.max(0.0001), cam.far, cam.fov.clamp(1.0, 179.0).to_radians(), aspect],
            screen: [internal.0 as f32, internal.1 as f32, self.width as f32, self.height as f32],
            time: [t.elapsed as f32, t.dt, t.unscaled_elapsed as f32, t.frame as f32],
            sun_dir: scene.sun.direction.normalize_or(Vec3::NEG_Y).extend(scene.sun.layers as f32).to_array(),
            sun_color: [sun[0] * si, sun[1] * si, sun[2] * si, 1.0],
            ambient: scene.ambient.to_linear(),
            fog_color,
            fog,
            light_count: [light_count as u32, self.decals.records.len() as u32, 0, self.gi_probes.box_count],
            shadow_view_proj: cascades[0].0.to_cols_array_2d(),
            shadow: [flag(shadows), 1.0 / shadow_size as f32, texel_world * 1.5, rs.shadow_distance],
            // With the shift of this frame: the difference to `view_proj` is the motion alone.
            prev_view_proj: prev_uniform.to_cols_array_2d(),
            // Back to the matrix the history was actually rendered with: its jitter, not this frame's.
            history_shift: [history_shift.x, history_shift.y, shift.w_axis.x, shift.w_axis.y],
            sky_top: sky.map_or([0.0; 4], |s| s.top.to_linear()),
            sky_bottom: sky.map_or([0.0; 4], |s| s.bottom.to_linear()),
            sky: match sky {
                Some(s) => [
                    1.0,
                    if sky_cube.is_some() && s.blend > 0.0 { s.blend.min(1.0) } else { 0.0 }, // NaN -> 0
                    s.lighting.max(0.0),
                    sky_cube.map_or(1, |c| self.cubemaps[c].mips) as f32,
                ],
                None => [0.0; 4],
            },
            light_shadow: [flag(self.lamp_shadows.active()), footprint, flag(rs.light_shadow_soft), 0.0],
            shadow_cascades: std::array::from_fn(|i| cascade(i).0.to_cols_array_2d()),
            shadow_splits: std::array::from_fn(|i| cascade(i).1),
            shadow_offsets: std::array::from_fn(|i| cascade(i).2 * 1.5),
            shadow_count: [cascades.len() as u32, 0, 0, 0],
            // One mip per roughness level: the shader turns roughness into a level with this.
            // y = screen-space reflection strength (0 until a frame is in the history), z = its march distance in metres.
            ibl: [
                if self.ibl.enabled { self.ibl.specular.mips as f32 } else { 0.0 },
                if self.ssr.ready() { rs.ssr.clamp(0.0, 1.0) } else { 0.0 },
                rs.ssr_distance.max(0.1),
                rs.debug_view.index() as f32,
            ],
            gi: [
                if self.ssgi.ready() { rs.ssgi.clamp(0.0, 1.0) } else { 0.0 },
                rs.ssgi_distance.max(0.1),
                if self.ssr.ready() { rs.contact_shadows.clamp(0.0, 1.0) } else { 0.0 },
                rs.contact_shadow_length.max(0.01),
            ],
            fog_height: [rs.fog_falloff.max(0.0), rs.fog_height, self.exposure.multiplier(), fog_zones.len() as f32],
            probes,
            probes_info,
            water_min: water.map_or([0.0; 4], |w| w.min.extend(flag(w.under)).to_array()),
            water_max: water.map_or([0.0; 4], |w| w.max.extend(w.time).to_array()),
            water_color: water.map_or([0.0; 4], |w| {
                let c = w.look.color.to_linear();
                [c[0], c[1], c[2], w.look.caustics.max(0.0)]
            }),
            water_absorb: water.map_or([0.0; 4], |w| w.look.absorption().extend(1.0).to_array()),
            clouds: cloud_shadow.map,
            clouds_layer: cloud_shadow.layer,
        };
        // The light list is its own storage buffer (group 0, binding 6): upload it once, after the shadow faces
        // were written into `params.y`.
        if !lights.is_empty() {
            self.queue.write_buffer(&self.lights_buffer, 0, bytemuck::cast_slice(&lights));
        }
        // The cluster grid of this frame: which lights each cell of the view can see (see `clusters.rs`). Its header
        // carries the grid size, so it is uploaded every frame, empty scene included.
        let grid = build_clusters(&lights, &self.decals.spheres, cam, &view, aspect);
        self.queue.write_buffer(&self.clusters_buffer, 0, bytemuck::cast_slice(&grid.words));
        if shadows {
            let stride = self.light_shadow_stride as usize;
            let mut views = vec![0u8; stride * MAX_CASCADES];
            for (i, c) in cascades.iter().enumerate() {
                views[i * stride..i * stride + 64].copy_from_slice(bytemuck::bytes_of(&c.0.to_cols_array_2d()));
            }
            self.queue.write_buffer(&self.shadow_buffer, 0, &views);
        }

        // Candidates: everything visible in the camera or casting into the shadow map.
        let mut cands = std::mem::take(&mut self.candidates);
        cands.clear();
        let pixels_per_metre = plain_proj.y_axis.y * internal.1.max(self.taa_output_size.map_or(0, |s| s.1)) as f32 * 0.5;
        let lod_band = if rs.lod_fade.is_finite() { rs.lod_fade.clamp(0.0, 1.0) } else { 0.0 };
        let t_wind = world.time.elapsed;
        // The lights a cluster could not list join the ones the budget left out: a light is only "dropped" when it
        // reached no cluster at all; the pairs cut from a full cluster are the separate overflow counter.
        let (gpu_culled, gpu_visible) = self.gpu_cull.stats();
        let mut stats = FrameStats {
            diffuse_gi,
            internal_size: internal,
            lights_dropped: (lights_dropped as u32).saturating_add(grid.unlisted),
            cluster_overflow: grid.overflow,
            clusters: grid.occupied,
            cluster_lights: grid.index_entries,
            cluster_max: grid.max_lights,
            gpu_culled,
            gpu_visible,
            ..Default::default()
        };
        // GPU culling keeps every drawable object in the color order and lets the compute pass reject it, so the
        // stats above stay the CPU's decision while `gpu_*` report what the GPU actually did.
        let gpu = !extra && self.gpu_cull.is_effective() && !geometry && self.gpu_cull.dispatchable(scene.len());
        let fallback = self.asset_shader(rs.shader, ShaderKind::Surface).unwrap_or(ShaderRef::Default);
        let depth = self.occlusion.proof();
        let normal_maps =
            NormalMaps { views: &self.data_textures, bc: self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC) };
        let (assets, animator, instances) = (&world.assets, &world.animator, &world.instances);
        let (terrains, lightmap, frame_index) = (&world.terrains, &world.lightmap, world.time.frame);
        let clusters = self.virtual_geometry.as_deref();
        // Reads only, so every core takes a part of the scene. The parts are joined in the order of the scene.
        let gather = |indices: &std::ops::Range<usize>| {
            let mut part = Gathered::default();
            let Gathered { cands, lamp_casters, sets, mirrors, wants, culled, occluded } = &mut part;
            for (id, obj) in scene.iter_range(indices.clone()) {
                if obj.mesh.is_none() {
                    continue;
                }
                let i = id.index() as usize;
                if !vis[i] {
                    continue;
                }
                let m = &obj.material;
                let model = face_camera(mats[i], m.billboard, cam);
                let bounds = obj.local_bounds();
                let center = model.transform_point3(if bounds.is_empty() { Vec3::ZERO } else { (bounds.min + bounds.max) * 0.5 });
                // Level of detail by camera distance; a missing / empty LOD mesh falls back to the base mesh.
                let uploaded =
                    |m: Option<spark_core::MeshId>| m.map(|m| m.0 as usize).filter(|&m| matches!(self.meshes.get(m), Some(Some(_))));
                // Old generated detail meshes do not identify their source UV vertices.
                // Keep the full-detail primitive, without dropping any saved LOD handles.
                let fixed_uvs = !obj.lod.is_empty()
                    && uploaded(obj.mesh).is_some_and(|id| self.meshes[id].as_ref().is_some_and(|m| m.sheen_uvs.is_some()));
                let set = instances.get(id);
                // Its clusters have every level of detail between them. What it needs to be drawn from its vertices for
                // is left to the stand-in: blending, bones, baked light.
                let transparent = m.is_transparent();
                let whole = obj.mesh.filter(|mesh| {
                    !transparent
                        && obj.cloth.is_none()
                        && obj.terrain().is_none()
                        && set.is_none_or(|s| s.skin().is_none())
                        && clusters.is_some_and(|c| c.ready(mesh.0 as usize))
                });
                let mut picks: [Option<Pick>; MAX_LEVELS] = [None; MAX_LEVELS];
                if whole.is_some() {
                    picks[0] = uploaded(whole).map(|mesh| Pick { mesh, fade: 0, near: 0.0 });
                } else if set.is_some() {
                    picks[0] = uploaded(obj.mesh).map(|mesh| Pick { mesh, fade: 0, near: 0.0 });
                    let mut lods: Vec<(f32, usize)> = obj
                        .lod
                        .iter()
                        .filter(|_| !fixed_uvs)
                        .filter_map(|&(d, m)| Some((d, uploaded(Some(m))?)))
                        .filter(|l| l.0 > 0.0)
                        .collect();
                    lods.sort_by(|a, b| a.0.total_cmp(&b.0));
                    for (pick, (near, mesh)) in picks[1..].iter_mut().zip(lods) {
                        *pick = Some(Pick { mesh, fade: 0, near });
                    }
                } else {
                    let distance = center.distance(cam.position);
                    let selected = if fixed_uvs { obj.mesh } else { obj.mesh_at(distance) };
                    picks[0] = uploaded(selected).or_else(|| uploaded(obj.mesh)).map(|mesh| Pick { mesh, fade: 0, near: 0.0 });
                    // Just past the distance of a level the one before is still there and gives way pixel by pixel.
                    if lod_band > 0.0
                        && !fixed_uvs
                        && let Some(near) = obj.lod_start(distance).filter(|n| distance < n * (1.0 + lod_band))
                    {
                        let before =
                            obj.lod.iter().filter(|l| l.0 < near).max_by(|a, b| a.0.total_cmp(&b.0)).map_or(obj.mesh, |l| Some(l.1));
                        if let (Some(before), Some(now)) = (uploaded(before), picks[0].filter(|p| Some(p.mesh) != uploaded(before))) {
                            let done = (distance - near) / (near * lod_band);
                            picks[0] = Some(Pick { mesh: before, fade: (128 + (127.0 * done) as u32) << 24, near: 0.0 });
                            picks[1] = Some(Pick { fade: (1 + (126.0 * done) as u32) << 24, ..now });
                        }
                    }
                }
                if picks[0].is_none() {
                    continue;
                }
                let in_view = m.layers & cam.layers != 0 && !outside_frustum(&(view_proj * model), &bounds);
                // A mirror is not in its own picture. In those of other mirrors it shows probes and the sky.
                let mut shows = 0.0;
                if m.mirror {
                    let slot = self.mirrors.slot(id);
                    if mirror.is_some() && slot.map(|s| s.0) == mirror {
                        continue;
                    }
                    if !extra {
                        mirrors.push(id);
                    }
                    if mirror.is_none() {
                        shows = slot.map_or(0.0, |(picture, axis)| (picture + 1 + axis * 8) as f32);
                    }
                }
                let mut caster = 0u8;
                if shadows && m.cast_shadow && !transparent && scene.sun.layers & m.layers != 0 {
                    for (i, c) in cascades.iter().enumerate() {
                        if !outside_frustum(&(c.0 * model), &bounds) {
                            caster |= 1 << i;
                        }
                    }
                }
                let scale = model.x_axis.truncate().length().max(model.y_axis.truncate().length()).max(model.z_axis.truncate().length());
                let radius = if bounds.is_empty() { 0.0 } else { (bounds.max - bounds.min).length() * 0.5 * scale };
                let light_caster = m.cast_shadow && !transparent && self.lamp_shadows.reaches(center, radius, m.layers);
                // Before anything is culled: turning around must not show blurred textures.
                if self.streaming
                    && let Some(mesh) = picks[0].and_then(|p| self.meshes[p.mesh].as_ref())
                {
                    let near = (center.distance(cam.position) - radius).max(0.0);
                    let flat = m.shader.is_none() && rs.shader.is_none() && obj.terrain().is_none() && set.is_none();
                    let seen = crate::texture_stream::OnScreen {
                        pixels: pixels_per_metre / if cam.ortho.is_some() { 1.0 } else { near },
                        density: if flat { mesh.uv_density / scale.max(1e-6) } else { 0.0 },
                    };
                    let tiling = m.tiling.abs();
                    let fine = tiling * m.detail_tiling;
                    let table = m.map_uvs.table();
                    let mapped = |map: spark_core::material::MapUv| {
                        let own = mesh.uv2.as_ref().filter(|_| map.second).map_or(1.0, |(_, density)| density / mesh.uv_density.max(1e-6));
                        tiling * map.density() * own
                    };
                    let orm = mapped(table.metallic_roughness).max(mapped(table.occlusion));
                    for (texture, role, tiling) in [
                        (m.texture, None, tiling),
                        (m.emissive_map, None, mapped(table.emissive)),
                        (m.detail_map, None, fine),
                        (m.normal_map, Some(MapRole::Normal), mapped(table.normal)),
                        (m.detail_normal_map, Some(MapRole::Normal), fine),
                        (m.orm_map, Some(MapRole::Data), orm),
                        (m.height_map, Some(MapRole::Data), tiling),
                    ] {
                        if let Some(t) = texture.map(|t| t.0 as usize).filter(|&t| t < self.textures.len()) {
                            wants.add(t, role, seen.level(assets, t, tiling));
                        }
                    }
                }
                // On none of the camera's render layers: not drawn, but still casting shadows.
                let shown = m.layers & cam.layers != 0;
                // Culling phase 2: the previous frame's depth can prove an in-view opaque object fully hidden. It leaves
                // the color pass exactly like a frustum-culled object would, so it still casts into the sun cascades and
                // the light cubes; only a drawable one is dropped here.
                let hidden = !geometry
                    // Clusters are tested against the depth of this very frame.
                    && whole.is_none()
                    && set.is_none()
                    && in_view
                    && !transparent
                    && !(m.outline_through && m.outline_width > 0.0)
                    && depth.is_some_and(|depth| hidden_by(depth, &bounds, &model, center, radius));
                if !in_view {
                    *culled += 1;
                }
                if hidden {
                    *occluded += 1;
                }
                // The CPU drops a rejected object only on the fallback path. With GPU culling every drawable object
                // keeps a record, so the pass can reject it from the same bounds and pyramid the CPU just used.
                let visible = in_view && !hidden;
                if set.is_none() && !(gpu && shown) && !visible && caster == 0 && !light_caster && (!capturing || transparent || !shown) {
                    continue;
                }
                let in_view = visible;
                let mut cells = Vec::new();
                if let Some(set) = set {
                    let casts = m.cast_shadow && !transparent;
                    let sun_views: Vec<Mat4> = if shadows && casts && scene.sun.layers & m.layers != 0 {
                        cascades.iter().map(|c| c.0).collect()
                    } else {
                        Vec::new()
                    };
                    let mesh = obj.mesh.map_or(spark_core::Aabb::EMPTY, |mesh| assets.mesh_bounds(mesh));
                    let set_view = SetView { eye: cam.position, view_proj, shown, cascades: &sun_views, mesh };
                    cells = visible_cells(
                        set,
                        &model,
                        &set_view,
                        |bounds, center, radius| {
                            !geometry
                                && !transparent
                                && whole.is_none()
                                && depth.is_some_and(|depth| hidden_by(depth, bounds, &model, center, radius))
                        },
                        |center, radius| casts && self.lamp_shadows.reaches(center, radius, m.layers),
                    );
                    if cells.is_empty() {
                        continue;
                    }
                }
                let (in_view, caster, light_caster) = if set.is_some() { (false, 0, false) } else { (in_view, caster, light_caster) };
                let first_candidate = cands.len() as u32;
                for (sub, pick) in picks.iter().flatten().enumerate() {
                    let skinned = animator.gpu_job(id).is_some();
                    let baked =
                        if set.is_some() || skinned { None } else { self.lightmaps.of(&self.meshes, lightmap, id, pick.mesh, &model) };
                    let mesh = baked.map_or(pick.mesh, |b| b.mesh);
                    let Some(Some(gpu_mesh)) = self.meshes.get(mesh) else { continue };
                    let virt = whole.is_some_and(|whole| whole.0 as usize == mesh) && !skinned;
                    let own_clusters = clusters.filter(|_| virt);
                    // A far picture brings its own textures, one per side it was taken from.
                    let impostor = assets.impostor(spark_core::MeshId(mesh as u32));
                    // While two levels swap, the shadow belongs to the one that leaves.
                    let entering = pick.fade != 0 && pick.fade >> 31 == 0;
                    let (caster, light_caster) = if entering { (0, false) } else { (caster, light_caster) };
                    let variant = match m.effective_blend() {
                        BlendMode::Alpha => VARIANT_ALPHA,
                        BlendMode::Additive => VARIANT_ADDITIVE,
                        _ => 0,
                        // Cloth is seen from both sides whatever its material says: a flag has no inside.
                    } | if m.double_sided || obj.cloth.is_some() { VARIANT_DOUBLE_SIDED } else { 0 }
                        | if model.determinant() < 0.0 { VARIANT_MIRRORED } else { 0 };
                    let map_uvs = if impostor.is_some() || obj.terrain().is_some() { MapUvs::NONE } else { m.map_uvs };
                    let shader = crate::shaders::asset_shader(&self.shaders, m.shader, ShaderKind::Surface).unwrap_or(fallback);
                    // A game's shader may read the second set whatever the material says.
                    let wants_uv2 = shader != ShaderRef::Default || (!map_uvs.is_none() && map_uvs.table().uses_second());
                    let variant = variant
                        | if layered && transparent { VARIANT_LAYERED } else { 0 }
                        | if map_uvs.is_none() { 0 } else { VARIANT_UV_MAPS }
                        | if baked.is_some() {
                            VARIANT_LIGHTMAP
                        } else if wants_uv2 && gpu_mesh.uv2.is_some() {
                            VARIANT_UV2
                        } else {
                            0
                        };
                    let normal_map =
                        impostor.map_or(m.normal_map, |i| Some(i.normal)).map(|t| t.0 as usize).filter(|&t| t < self.textures.len());
                    let normal_two_channel = normal_maps.two_channel(assets, normal_map);
                    let map = |t: Option<spark_core::TextureId>| t.map(|t| t.0 as usize).filter(|&t| t < self.textures.len());
                    let on_terrain = obj.terrain().is_some();
                    let fine_maps = if on_terrain || impostor.is_some() {
                        [None; 3]
                    } else {
                        [m.height_map, m.detail_map, m.detail_normal_map].map(map)
                    };
                    let orm_map = m.orm_map.filter(|_| impostor.is_none()).map(|t| t.0 as usize).filter(|&t| t < self.textures.len());
                    let emissive_map =
                        m.emissive_map.filter(|_| impostor.is_none()).map(|t| t.0 as usize).filter(|&t| t < self.textures.len());
                    let emissive = m.emissive.to_linear();
                    // The spare components keep the instance stride, object.data and group layouts stable.
                    let sheen = m.sheen_color.map_or([0.0; 4], |c| c.to_linear());
                    let sheen_maps = if m.pbr && !m.unlit && m.sheen > 0.0 {
                        [m.sheen_color_map, m.sheen_roughness_map].map(|id| id.filter(|t| (t.0 as usize) < self.textures.len()))
                    } else {
                        [None; 2]
                    };
                    // A terrain chunk reads its shared layer atlas (base), splat (ORM slot) and normal atlas from the
                    // material; the uniforms carry the layer count, height range and per-layer tiling.
                    let terrain = obj.terrain().and_then(|id| terrains.get(id));
                    let (data, info, terrain_info) = match terrain {
                        Some(t) => {
                            let size = t.size();
                            (
                                t.layer_tilings(),
                                [1.0 / size.x, 1.0 / size.y, flag(m.unlit), flag(m.pbr)],
                                [
                                    t.layers().len() as f32,
                                    t.max_height(),
                                    flag(t.splat_texture().is_some()),
                                    flag(t.normal_atlas().is_some()),
                                ],
                            )
                        }
                        None => (m.data, [m.tiling.x, m.tiling.y, flag(m.unlit), flag(m.pbr)], [0.0; 4]),
                    };
                    // Blended pixels are only skipped when invisible; opaque ones are cut out below the material's cutoff.
                    let cutoff = if transparent { 0.004 } else { m.alpha_cutoff };
                    // A skinned instance is drawn from its own deformed vertices, which only exist for the mesh
                    // its own skin deforms (an LOD swap would need another pose and is left to the base mesh).
                    let skin = (animator.gpu_job(id).is_some_and(|job| job.mesh.0 as usize == mesh)
                        && self.skinning.as_ref().is_some_and(|skinning| skinning.draw(id).is_some()))
                    .then_some(id);
                    let texture = impostor.map_or(m.texture, |i| Some(i.color)).map(|t| t.0 as usize).filter(|&t| t < self.textures.len());
                    let masked_shadow = (caster != 0 || light_caster || (set.is_some() && m.cast_shadow))
                        && terrain.is_none()
                        && cutoff > 0.0
                        && (gpu_mesh.has_alpha
                            || own_clusters.is_some_and(|c| c.has_alpha(mesh))
                            || m.color.a < cutoff
                            || texture.is_some_and(|t| self.textures[t].has_alpha));
                    if light_caster {
                        lamp_casters.push(LampCaster {
                            id,
                            center,
                            radius,
                            layers: m.layers,
                            hash: {
                                let mut h = std::hash::DefaultHasher::new();
                                (id, mesh, gpu_mesh.version, skin.map(|_| frame_index), masked_shadow).hash(&mut h);
                                own_clusters.map(|c| c.detail(mesh)).hash(&mut h);
                                bytemuck::bytes_of(&model.to_cols_array()).hash(&mut h);
                                if masked_shadow {
                                    (texture.map(|t| self.texture_uids[t]), cutoff.to_bits(), m.color.a.to_bits()).hash(&mut h);
                                    (m.tiling.x.to_bits(), m.tiling.y.to_bits(), pack_offset(m.offset).to_bits()).hash(&mut h);
                                }
                                h.finish()
                            },
                        });
                    }
                    cands.push(Candidate {
                        masked_shadow,
                        outline: {
                            let c = m.outline_color.to_linear();
                            [c[0], c[1], c[2], m.outline_width]
                        },
                        outline_through: m.outline_through,
                        layers: m.layers,
                        shown,
                        id,
                        sub: sub as u8,
                        fade: pick.fade,
                        set: set.is_some(),
                        virt,
                        batch: 0,
                        uniform: ObjectUniform {
                            model: model.to_cols_array_2d(),
                            normal_matrix: {
                                let mut n = normal_matrix(&model).to_cols_array_2d();
                                // The shader finds its layers by the place on the terrain, wherever the terrain is.
                                if let Some(root) = terrain.and_then(|t| t.object()) {
                                    let at = mats[root.index() as usize].w_axis;
                                    (n[0][3], n[1][3], n[2][3]) = (at.x, at.y, at.z);
                                }
                                n
                            },
                            color: m.color.to_linear(),
                            data,
                            info,
                            pbr: [
                                m.metallic,
                                m.roughness,
                                flag(normal_map.is_some() || fine_maps[2].is_some()),
                                flag(orm_map.is_some())
                                    + 2.0 * flag(emissive_map.is_some())
                                    + 4.0 * flag(normal_two_channel)
                                    + 8.0 * flag(m.sheen_color.is_some())
                                    + 128.0 * flag(m.wind > 0.0),
                            ],
                            emissive: [emissive[0], emissive[1], emissive[2], cutoff],
                            coat: [m.clearcoat, m.clearcoat_roughness, m.sheen, m.sheen_roughness],
                            glass: [m.transmission.clamp(0.0, 1.0), m.ior.clamp(1.0, 3.0), m.thickness.max(0.0), sheen[0]],
                            glass_tint: {
                                let a = m.transmission_absorption();
                                [a[0], a[1], a[2], sheen[1]]
                            },
                            subsurface: [m.subsurface, m.subsurface_radius, m.subsurface_thickness, sheen[2]],
                            subsurface_tint: {
                                let c = m.subsurface_color.to_linear();
                                [c[0], c[1], c[2], pack_offset(m.offset)]
                            },
                            terrain: terrain_info,
                            relief: [
                                if fine_maps[0].is_some() { m.height_scale } else { 0.0 },
                                m.anisotropy,
                                m.anisotropy_rotation,
                                m.layers as f32,
                            ],
                            detail: [
                                m.detail_tiling,
                                if fine_maps[1].is_some() { m.detail_strength } else { 0.0 },
                                if fine_maps[2].is_some() { m.detail_strength } else { 0.0 },
                                flag(normal_maps.two_channel(assets, fine_maps[2])),
                            ],
                            extra: [
                                rs.wind.x * m.wind,
                                rs.wind.y * m.wind,
                                if m.wind == 0.0 { 0.0 } else { (t_wind % 6000.0) as f32 },
                                impostor.map_or(0.0, |i| i.views as f32),
                            ],
                            film: [m.iridescence, m.iridescence_thickness, m.iridescence_ior, shows],
                            light: baked.map_or([0.0; 4], |b| b.record),
                        },
                        shader,
                        variant,
                        mesh,
                        skin,
                        texture,
                        normal_map,
                        orm_map,
                        emissive_map,
                        fine_maps,
                        sheen_maps,
                        map_uvs,
                        baked: baked.map(|b| b.shape),
                        depth: -view.transform_point3(center).z,
                        in_view,
                        caster,
                        light_caster,
                        center,
                        radius,
                        bounds,
                        triangles: (gpu_mesh.index_count / 3) as u64,
                    });
                }
                let Some(options) = set.map(|s| s.options()) else { continue };
                let made = &cands[first_candidate as usize..];
                let starts: Vec<f32> = picks.iter().flatten().map(|p| p.near).collect();
                let draw = SetDraw {
                    id,
                    levels: (0..made.len())
                        .map(|i| Level {
                            candidate: first_candidate + i as u32,
                            near: starts[i],
                            far: starts.get(i + 1).copied().unwrap_or(f32::MAX * 0.25),
                        })
                        .collect(),
                    band: lod_band,
                    fade: (options.distance * options.thin_from.clamp(0.0, 0.92), options.distance),
                    layers: m.layers,
                    cells,
                    skin: set.and_then(|s| s.skin()),
                };
                for cell in draw.cells.iter().filter(|c| c.lamps) {
                    let detail = clusters.filter(|_| made[0].virt).map(|c| c.detail(made[0].mesh));
                    let look = (made[0].masked_shadow, made[0].texture.map(|t| self.texture_uids[t]), m.alpha_cutoff.to_bits(), detail);
                    let mut h = std::hash::DefaultHasher::new();
                    look.hash(&mut h);
                    let hash = cell.shadow_hash(&draw, &model, h.finish());
                    lamp_casters.push(LampCaster { id, center: cell.center, radius: cell.radius, layers: m.layers, hash });
                }
                sets.push(draw);
            }
            part
        };
        let parts = in_parts(mats.len(), &gather);
        let (mut lamp_casters, mut sets) = (Vec::new(), Vec::new());
        cands.reserve(parts.iter().map(|part| part.cands.len()).sum());
        for mut part in parts {
            for level in part.sets.iter_mut().flat_map(|set| &mut set.levels) {
                level.candidate += cands.len() as u32;
            }
            cands.append(&mut part.cands);
            lamp_casters.append(&mut part.lamp_casters);
            sets.append(&mut part.sets);
            if !extra {
                self.mirrors.known.get_or_insert_default().append(&mut part.mirrors);
            }
            self.stream.join(part.wants);
            stats.culled += part.culled;
            stats.occluded += part.occluded;
        }
        let hair_view = crate::hair::HairCamera { camera: cam, view_proj, proj, height: internal.1 as f32, samples, taa, extra, geometry };
        lamp_casters.append(&mut self.hair_prepare(encoder, world, &mats, &vis, &hair_view));
        self.world_matrices = mats;
        self.world_visible = vis;
        // Which lamp tiles change this frame. An object that is only here for a lamp whose picture stays needs no draw.
        let light_plan = self.lamp_shadows.plan(&lamp_casters, rs.light_shadow_updates as usize);
        if !gpu && !capturing {
            // Set levels are addressed by their place in the list, so they stay and so does everything before them.
            let fixed = cands.iter().rposition(|c| c.set).map_or(0, |i| i + 1);
            let mut at = 0;
            cands.retain(|c| {
                at += 1;
                at <= fixed
                    || c.in_view
                    || c.caster != 0
                    || light_plan.iter().any(|r| {
                        let lamp = &self.lamp_shadows.lamps[r.lamp];
                        lamp.casts(c.id, c.center, c.radius, c.layers) && lamp.face_mask(c.center, c.radius) & r.faces != 0
                    })
            });
        }
        let light_tiles = self.lamp_tiles(&light_plan);
        let hair_drawn = self.hair_views(world, &hair_view, if shadows { &cascades } else { &[] }, &light_plan);

        if let Err(err) = self
            .prepare_edges(world, &cands, diagnostic == VARIANT_WIREFRAME)
            .and_then(|()| self.prepare_surfaces(world, &mut cands, gpu, capturing, samples, diagnostic))
        {
            // The caller discards the encoder. Its skinning and motion history cannot be reused.
            self.skinning = None;
            self.lamp_shadows.clear();
            self.forget_history();
            self.candidates = cands;
            return Err(err);
        }

        // Order: opaque grouped by batch (instanced), then transparent back to front.
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        // A capture of a probe looks in all directions before the cull pass runs. Otherwise a draw of what the camera cannot
        // see costs time and brings nothing: only its record stays, ready for the moment the camera turns.
        let everything = gpu && capturing;
        order.extend((0..cands.len() as u32).filter(|&i| {
            let c = &cands[i as usize];
            !c.virt && (c.in_view || (everything && c.shown && !c.set))
        }));
        // One id per distinct draw identity: the opaque order sorts on it instead of on every material binding.
        let mut ids: HashMap<BatchKey, u32, Mixed> = HashMap::default();
        let mut number = |c: &mut Candidate| {
            let next = ids.len() as u32;
            c.batch = *ids.entry(c.key()).or_insert(next);
        };
        for &i in &order {
            number(&mut cands[i as usize]);
        }
        let transparent = |c: &Candidate| c.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) != 0;
        order.sort_by(|&a, &b| {
            let (a, b) = (&cands[a as usize], &cands[b as usize]);
            match (transparent(a), transparent(b)) {
                (false, false) => a.batch.cmp(&b.batch),
                (true, true) => b.depth.total_cmp(&a.depth),
                (ta, tb) => ta.cmp(&tb),
            }
        });
        // A probe sees all six directions. The GPU path already has every object in its draw list before the
        // cull dispatch. On the CPU path append only the missing opaque records, kept out of the main camera draws.
        let color_count = order.len();
        // Meshes with clusters are captured as their stand-ins, on both paths.
        if capturing {
            order.extend((0..cands.len() as u32).filter(|&i| {
                let c = &cands[i as usize];
                (c.virt || (!gpu && !c.in_view)) && c.shown && !c.set && !transparent(c)
            }));
            for &i in &order[color_count..] {
                number(&mut cands[i as usize]);
            }
            order[color_count..].sort_by_key(|&i| cands[i as usize].batch);
        }
        let scene_count = order.len();
        // What the color pass drew: visible objects minus the ones phase 2 proved hidden. In GPU mode the color order
        // also holds the rejected records, so the count comes from the candidates, not from the order's length.
        stats.instances = cands.iter().filter(|c| c.in_view).count() as u32;
        // One run of casters per cascade.
        let mut cascade_ends = Vec::with_capacity(cascades.len());
        for i in 0..cascades.len() {
            let start = order.len();
            order.extend((0..cands.len() as u32).filter(|&c| !cands[c as usize].virt && cands[c as usize].caster & (1 << i) != 0));
            order[start..].sort_by_key(|&c| cands[c as usize].shadow_order());
            cascade_ends.push(order.len());
        }
        let sun_end = order.len();
        // One run of casters per lamp with tiles to draw.
        let mut light_ends = Vec::with_capacity(light_plan.len());
        let mut light_runs: Vec<Vec<u32>> = spark_core::tasks::map(&light_plan, 1, |r| {
            let lamp = &self.lamp_shadows.lamps[r.lamp];
            let mut run: Vec<u32> = (0..cands.len() as u32)
                .filter(|&i| {
                    let c = &cands[i as usize];
                    c.light_caster
                        && !c.virt
                        && lamp.casts(c.id, c.center, c.radius, c.layers)
                        && lamp.face_mask(c.center, c.radius) & r.faces != 0
                })
                .collect();
            run.sort_by_key(|&i| cands[i as usize].shadow_order());
            run
        });
        for run in &mut light_runs {
            order.append(run);
            light_ends.push(order.len());
        }

        // A drawable has a single resident record. Each pass addressing it needs just one u32, not
        // another copy of the object. Reject an oversized frame before changing either GPU buffer.
        let frame_records = order.len();
        let binding = self.instance_binding_limit;
        if let Err(err) = check_scene_budget(cands.len(), frame_records, binding, gpu) {
            // The caller discards the encoder, including any skinning writes. Never reuse an unsubmitted
            // pose or the rejected frame's camera and motion buffers on a retry.
            self.skinning = None;
            self.lamp_shadows.clear();
            self.forget_history();
            self.candidates = cands;
            self.order = order;
            return Err(err);
        }

        self.object_slots.sync(cands.iter().map(|c| (c.id, c.sub)));
        let slots = &self.object_slots;
        let (copy_bytes, copies_moved) = self.instance_store.sync(&self.device, &self.queue, &sets, |c| slots.slot(c));
        let needed = self.object_slots.high_water() * size_of::<ObjectUniform>();
        let index_bytes = frame_records * size_of::<u32>();
        let current = self.object_buffer.size() as usize;
        let visible = self.object_visible_buffer.size() as usize;
        let mut objects = grown_capacity(current, needed, instance_buffer_limit(binding));
        let mut indices = grown_capacity(visible, index_bytes, binding as usize);
        // A menu after a large level should not pin that level's object storage. Only consider
        // reclaiming multi-MiB allocations after resetting the slot map, never on a camera cut,
        // temporary invisibility or streaming churn. Shadow/probe references have their own size.
        let floor = initial_object_capacity(binding);
        if level_changed
            && current >= 4 << 20
            && let Some(bytes) = reclaimed_capacity(current, needed, floor)
        {
            objects = Some(bytes);
            self.object_mirror = Vec::new();
            if let Some(bytes) = reclaimed_capacity(visible, index_bytes, visible_list_bytes(floor)) {
                indices = Some(bytes);
                self.index_mirror = Vec::new();
            }
            self.gpu_cull.trim_records(&self.device, scene_count);
        }
        if let Some(bytes) = objects {
            self.object_buffer = object_storage(&self.device, "spark objects", bytes);
            self.object_mirror.clear();
        }
        if let Some(bytes) = indices {
            self.object_visible_buffer = object_storage(&self.device, "spark visible instances", bytes);
            self.index_mirror.clear();
        }
        if objects.is_some() || indices.is_some() || copies_moved {
            self.object_bind_group = object_bind_group(
                &self.device,
                &self.object_layout,
                &self.object_buffer,
                &self.object_visible_buffer,
                &self.instance_store.buffer,
            );
        }
        let mut writes = InstanceWrites::new(&mut self.object_mirror, needed);
        for (i, c) in cands.iter().enumerate() {
            writes.stage(self.object_slots.slot(i as u32) as usize, bytemuck::bytes_of(&c.uniform));
        }
        stats.residency.objects = cands.len() as u32;
        stats.residency.draw_indices = frame_records as u32;
        stats.residency.object_buffer_bytes = self.object_buffer.size();
        stats.residency.index_buffer_bytes = self.object_visible_buffer.size();
        stats.residency.object_upload_bytes = writes.upload(|at, bytes| self.queue.write_buffer(&self.object_buffer, at as u64, bytes));

        let mut batches = std::mem::take(&mut self.batches);
        let mut shadow_batches = std::mem::take(&mut self.shadow_batches);
        let mut light_batches = std::mem::take(&mut self.light_batches);
        let mut light_owner = std::mem::take(&mut self.light_batch_owner);
        let mut light_faces = std::mem::take(&mut self.light_batch_faces);
        batches.clear();
        shadow_batches.clear();
        light_batches.clear();
        light_owner.clear();
        light_faces.clear();
        let capacity = instance_capacity(binding);
        let mut owner = 0;
        let mut cascade_batches = std::mem::take(&mut self.cascade_batches);
        cascade_batches.clear();
        cascade_batches.resize(cascades.len(), (0, 0));
        let mut sun_owner = 0;
        // first_instance addresses the draw list. A slot in that list is not an object address.
        for (slot, &ci) in order.iter().enumerate() {
            let c = &cands[ci as usize];
            let shadow_part = slot >= scene_count;
            let light_part = slot >= sun_end;
            while light_part && slot >= light_ends[owner] {
                owner += 1;
            }
            let sun_part = shadow_part && !light_part;
            while sun_part && slot >= cascade_ends[sun_owner] {
                sun_owner += 1;
            }
            if !shadow_part && c.in_view && !c.virt {
                stats.triangles += c.triangles;
            }
            let list = if light_part {
                &mut light_batches
            } else if shadow_part {
                &mut shadow_batches
            } else {
                &mut batches
            };
            // The first caster of a cascade or of a light starts a batch of its own; only cutouts need a base map.
            let break_run = slot == color_count
                || (sun_part && cascade_batches[sun_owner].1 == 0)
                || (light_part && light_owner.last() != Some(&owner));
            let key = if shadow_part { c.shadow_key() } else { c.key() };
            let faces = if light_part { self.lamp_shadows.lamps[light_plan[owner].lamp].face_mask(c.center, c.radius) } else { 0 };
            if push_instance(list, key, slot as u32, capacity, break_run) {
                if light_part {
                    light_owner.push(owner);
                    light_faces.push(faces);
                }
                if sun_part {
                    let n = list.len();
                    let r = &mut cascade_batches[sun_owner];
                    *r = if r.0 == r.1 { (n - 1, n) } else { (r.0, n) };
                }
            } else if light_part && let Some(last) = light_faces.last_mut() {
                *last |= faces;
            }
        }
        let color_batches =
            if color_count == scene_count { batches.len() } else { batches.partition_point(|b| (b.first as usize) < color_count) };
        // Copies of instance sets: their own draws, after the ordinary ones of the same kind.
        let mut set_batches = std::mem::take(&mut self.set_batches);
        set_batches.build(&self.instance_store, &sets, &cands, if shadows { cascades.len() } else { 0 });
        for (owner, r) in light_plan.iter().enumerate() {
            let lamp = &self.lamp_shadows.lamps[r.lamp];
            for set in &sets {
                for cell in set.cells.iter().filter(|c| c.lamps && lamp.casts(set.id, c.center, c.radius, set.layers)) {
                    let faces = lamp.face_mask(cell.center, cell.radius);
                    if faces & r.faces != 0 && shadow_draw(&mut light_batches, &self.instance_store, set, cell, &cands, true) {
                        light_owner.push(owner);
                        light_faces.push(faces);
                    }
                }
            }
        }
        stats.instances += set_batches.copies;
        stats.triangles += set_batches.triangles;
        stats.residency.copies_upload_bytes = copy_bytes;
        stats.residency.copies_buffer_bytes = self.instance_store.bytes();
        stats.draw_calls = (color_batches + set_batches.color.len()) as u32 + hair_drawn.0;
        stats.triangles += hair_drawn.1;
        self.set_batches = set_batches;
        self.candidates = cands;
        self.order = order;

        // The batches the pass executors read: they live in `self` (the color pass takes its own back out, see
        // `encode_scene_color`).
        self.batches = batches;
        self.shadow_batches = shadow_batches;
        self.cascade_batches = cascade_batches;
        self.light_batches = light_batches;
        self.light_batch_owner = light_owner;
        self.light_batch_faces = light_faces;

        self.plan_meshlets(world, gpu && scene_count != 0, wait_for_probes, &mut stats.meshlets);
        if gpu && scene_count != 0 {
            let color_len = self.batches.len();
            let batch_count = color_len + self.shadow_batches.len() + self.light_batches.len();
            let mut args = Vec::with_capacity(batch_count * INDIRECT_ARGS_WORDS);
            // The compute pass fills the color counts. Shadow and light batches are already culled.
            for (arg, b) in self.batches.iter_mut().chain(&mut self.shadow_batches).chain(&mut self.light_batches).enumerate() {
                b.arg = arg as u32;
                let index_count = self.meshes[b.mesh].as_ref().map_or(0, |m| m.index_count);
                let count = if arg < color_len { 0 } else { b.count };
                let mut draw = indirect_args(index_count, count, b.first);
                if let Some(tile) = b.meshlet {
                    draw[0] = 0; // the tile pass appends its visible indices after object culling
                    draw[2] = tile.first_index;
                }
                args.extend_from_slice(&draw);
            }
            let (order, candidates, slots) = (&self.order, &self.candidates, &self.object_slots);
            let records = self.batches.iter().enumerate().flat_map(|(batch, b)| {
                let opaque = b.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) == 0;
                let mut next = b.first;
                (b.first..b.first + b.count).map(move |index| {
                    let ci = order[index as usize];
                    let c = &candidates[ci as usize];
                    // Blended instances already have an exact CPU frustum decision (never Hi-Z).
                    // Give survivors fixed addresses in depth order. An atomic append can reverse
                    // two workgroups, even when both were sorted correctly before dispatch.
                    let address = if opaque {
                        b.first
                    } else if c.in_view {
                        let at = next;
                        next += 1;
                        at
                    } else {
                        u32::MAX
                    };
                    GpuCullRecord {
                        min: c.bounds.min.extend(0.0).to_array(),
                        max: c.bounds.max.extend(0.0).to_array(),
                        info: [batch as u32, u32::from(opaque), slots.slot(ci) | c.fade, address],
                    }
                })
            });
            (stats.residency.cull_upload_bytes, stats.residency.indirect_upload_bytes) = self.gpu_cull.prepare(
                &self.device,
                &self.queue,
                encoder,
                &self.object_buffer,
                &self.object_visible_buffer,
                view_proj,
                self.occlusion.pyramid(),
                scene_count,
                records,
                &args,
            );
            self.dispatch_meshlets(encoder, view_proj, cam.position, batch_count as u32, &mut stats.meshlets);
            self.gpu_cull.finish(encoder, batch_count as u32);
        } else {
            self.gpu_cull.clear_frame();
        }
        (stats.residency.cull_buffer_bytes, stats.residency.indirect_buffer_bytes) = self.gpu_cull.capacities();

        // Each indirect draw reads exactly the prefix written by the compute pass, so a normal GPU
        // frame need not seed it. Probe captures submit direct draws *before* that dispatch and need
        // every original address. The previous dispatch may also have overwritten today's shadow tail.
        let compact = self.gpu_cull.active();
        let skip = if compact && !capturing { scene_count } else { 0 };
        let mut indices = InstanceWrites::new(&mut self.index_mirror, index_bytes);
        indices.invalidate_prefix(self.compacted_bytes);
        for (i, &ci) in self.order.iter().enumerate().skip(skip) {
            indices.stage(i, bytemuck::bytes_of(&(self.object_slots.slot(ci) | self.candidates[ci as usize].fade)));
        }
        stats.residency.index_upload_bytes =
            indices.upload(|at, bytes| self.queue.write_buffer(&self.object_visible_buffer, at as u64, bytes));
        self.compacted_bytes = if compact { scene_count * size_of::<u32>() } else { 0 };
        self.plan_virtual(
            world,
            &crate::virtual_geometry::Views {
                view_proj,
                plain,
                eye: cam.position,
                near: cam.near,
                height: internal.1.max(self.taa_output_size.map_or(0, |s| s.1)) as f32,
                cascades: if shadows { cascades.iter().map(|c| c.0).collect() } else { Vec::new() },
                shadow_size: shadow_size as f32,
                lamps: &light_plan,
                tiles: &light_tiles,
                sets: &sets,
                wait: still,
            },
        );

        // The frame's material bind groups and its probe captures are part of preparing the frame, not of drawing it:
        // both read the batches above, and the capture passes need the same bind groups the color pass will bind.
        let nearest = rs.filter == TextureFilter::Nearest;
        let clusters = Self::virtual_color_batches(&self.virtual_plan);
        for b in self.batches.iter().chain(&self.set_batches.color).chain(&self.set_batches.sun).chain(clusters) {
            b.texture_roles(|texture, role| self.stream.want_unknown(texture, role));
        }
        self.stream_textures(world, wait_for_probes);
        self.ensure_batch_materials(world, nearest);
        self.ensure_ray_pipelines(samples);
        self.capture_due_probes(world, &frame, due_probes.into_iter(), wait_for_probes);
        stats.probe_refresh = self.probes.refresh();
        self.batches.truncate(color_batches);
        self.probes.sync(&self.queue, world);
        frame.light_count[2] = self.probes.count;
        // Only now is the frame uniform final: a capture runs with its own copy of it.
        self.queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));

        // After all fallible scene checks: a rejected encoder must never consume a simulation tick.
        // Particle draws are transparent, so the opaque-only probe captures above do not need them.
        if !extra {
            self.compute_particles(encoder, world);
        }

        // The frame's passes as data, in the order they run (the post stages are appended to this same list by
        // `draw_post`). These facts mirror exactly the passes decided above.
        self.begin_frame_graph();
        self.graph = FrameGraph::scene(ScenePasses {
            shadows,
            light_shadows: self.lamp_shadows.active(),
            msaa: samples > 1,
            depth_wanted: !world.render.post.is_empty()
                || self.postfx.is_active()
                || self.occlusion_enabled()
                || world.render.ssr > 0.0
                || world.render.ssgi > 0.0
                || world.render.contact_shadows > 0.0
                || self.has_outlines(),
            taa,
            occlusion: !geometry && self.occlusion_enabled(),
            transmission: transmission_on,
            layers: layered,
            virtual_geometry: !self.virtual_plan.is_empty(),
            cloud_shadow: cloud_shadow.map[3] > 0.0,
            clouds: self.cloud_view.seen,
            rays: self.rays(),
        });
        self.view_rays(view_proj, frame.camera);

        // The 2D canvas vertices are uploaded once per frame here: the "scene" layer pass draws them inside the 3D
        // phase, and with temporal antialiasing that layer is drawn by the post chain instead (see `draw_scene_canvas`).
        // Its counters are reported apart from the 3D pass, so a 2D game never looks like it drew nothing.
        if !extra {
            let canvas = self.prepare_canvas(&world.canvas, encoder);
            stats.canvas_draw_calls = canvas.draw_calls;
            stats.canvas_quads = canvas.quads;
        }

        let split = transmission_on || self.cloud_view.seen;
        // Execute the declared 3D passes in order: typed as `ScenePassKind`, so post passes are excluded at compile time.
        for (index, name, kind) in self.graph.scene_passes() {
            self.graph_pass_begin(encoder, index);
            match kind {
                ScenePassKind::VirtualSelect => self.select_virtual(encoder),
                ScenePassKind::SunShadow => {
                    self.draw_sun_shadows(encoder, shadows, &self.shadow_batches, &self.cascade_batches, &self.set_batches, nearest)
                }
                ScenePassKind::LightShadow => self.draw_light_shadows(
                    encoder,
                    &light_tiles,
                    &self.light_batches,
                    &self.light_batch_owner,
                    &self.light_batch_faces,
                    nearest,
                ),
                ScenePassKind::CloudShadow => self.draw_cloud_shadow(encoder),
                ScenePassKind::Clouds => self.draw_clouds(encoder, samples),
                ScenePassKind::Rays(step) => self.trace_step(encoder, world, step, wait_for_probes),
                ScenePassKind::SceneColor => self.encode_scene_color(encoder, world, ScenePhase::Opaque, split, view_proj),
                ScenePassKind::Transmission => self.encode_transmission(encoder, samples),
                ScenePassKind::SceneTransparent => {
                    if layered && let Some(layers) = &self.layers {
                        layers.clear(encoder, internal);
                    }
                    self.encode_scene_color(encoder, world, ScenePhase::Transparent, true, view_proj);
                }
                ScenePassKind::Layers => {
                    if let (Some(layers), Some(target)) = (&self.layers, &self.scene_target) {
                        layers.compose(encoder, &target.color_view);
                    }
                }
                ScenePassKind::DepthResolve => self.resolve_depth(encoder, world, samples),
                ScenePassKind::OcclusionRecord => {
                    // Record this frame's depth for the next frame's phase 2. It goes after the resolve: with MSAA the
                    // single sample depth is what the pyramid is built from.
                    if let Err(err) = self.occlusion_record(encoder, internal, samples, view_proj, cam.position, cam.near, cam.far) {
                        log::warn!("occlusion record failed, next frame draws without phase 2: {err}");
                    }
                }
                // The 2D "scene" layer is drawn into the 3D image, so it goes through the post passes.
                ScenePassKind::SceneLayer => self.draw_scene_canvas(encoder, world),
            }
            self.graph_pass_end(encoder, index, name);
        }
        // Meter this frame's resolved scene for the next frame's exposure. The readback never blocks (see
        // `exposure.rs`); the pass reads the single-sample color, which the scene pass resolved above.
        if !geometry {
            self.exposure_record(encoder, self.postfx.auto_exposure.clone().as_ref());
        }
        // The resolved image and depth of this frame become the next frame's reflection history.
        if let Some(target) = self.scene_target.as_ref() {
            self.ssr.record(encoder, &target._color, &target._depth, target.size);
        }
        // ... and its bounce light, gathered from that history at half resolution.
        let rs = &world.render;
        match self.ssr.history().filter(|_| rs.ssgi > 0.0 && !self.rays().light) {
            Some(history) => self.ssgi.record(
                &self.device,
                &self.queue,
                encoder,
                history,
                view_proj,
                cam.position,
                plain_proj.w_axis.w > 0.5,
                (cam.near.max(0.0001), cam.far),
                rs.ssgi_distance,
                world.time.frame,
            ),
            None => self.ssgi.off(),
        }
        stats.virtual_geometry = self.finish_virtual(encoder, world);
        stats.triangles += u64::from(stats.virtual_geometry.triangles);
        stats.draw_calls += Self::virtual_color_batches(&self.virtual_plan).count() as u32;
        Ok(stats)
    }

    /// One phase of the 3D color pass into the scene target (and its MSAA target): sky + opaque batches, or the blended
    /// counterparts once `split` moved them into a pass after the transmission copy. It reads what it needs from `self`
    /// / `world`, so the pass executor above can run it without threading the frame's locals through.
    ///
    /// Virtual geometry cuts the opaque phase in two: what the first half drew decides which of the clusters the last
    /// frame had hidden are seen after all.
    fn encode_scene_color(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World, phase: ScenePhase, split: bool, view_proj: Mat4) {
        // ensure_scene_target() runs at the start of every frame; if it ever did not, skip the pass with a log
        // instead of taking a running game down over an internal invariant.
        let Some(samples) = self.scene_target.as_ref().map(|t| t.samples) else {
            log::error!("scene color: the frame has no scene target; skipping the 3D pass");
            return;
        };
        let diagnostic = geometry_variant(world.render.debug_view);
        let sky = world.scene.sky.filter(|_| diagnostic == 0 && self.shot.background.is_none());
        let nearest = world.render.filter == TextureFilter::Nearest;
        let bg = if diagnostic == 0 { self.shot.background.unwrap_or(world.scene.background).to_linear() } else { [0.0; 4] };
        let bg_alpha = self.shot.background.map_or(1.0, |c| f64::from(c.a));
        let clear = wgpu::Color { r: bg[0] as f64, g: bg[1] as f64, b: bg[2] as f64, a: bg_alpha };

        let opaque = phase == ScenePhase::Opaque;
        if sky.is_some() && opaque {
            self.ensure_sky_pipeline(samples);
        }
        let blended = |b: &&Batch3| b.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) != 0;
        let late = opaque && self.virtual_plan.late();
        // Copies of a set join the ordinary objects of their kind: solid ones before anything blended.
        let blends = |r: &Self, pass: &mut wgpu::RenderPass<'_>, frame: &wgpu::BindGroup| {
            let list = r.batches.iter().filter(blended).chain(r.set_batches.color.iter().filter(blended));
            r.draw_surfaces(pass, list, Look { diagnostic, samples, nearest, frame, traced: None });
        };
        let traced = |r: &'_ Self| r.tracer.as_ref().filter(|t| t.wanted.any()).and_then(|t| t.frame_group.clone());
        let traced = if opaque { traced(self) } else { None };
        {
            // With a second half to come the picture is neither resolved nor dropped yet.
            let Some(mut pass) = self.color_pass(encoder, opaque.then_some(clear), late || (opaque && split), !late) else { return };
            let layered = self.layered_bind_group.as_ref().filter(|_| !opaque);
            let plain = layered.unwrap_or(&self.frame_bind_group);
            pass.set_bind_group(0, plain, &[]);
            if sky.is_some() && opaque {
                pass.set_pipeline(&self.sky_pipelines[&samples]); // ensure_sky_pipeline() above
                pass.draw(0..3, 0..1);
            }
            if opaque {
                let solid = |b: &&Batch3| !blended(b);
                let list = self.batches.iter().filter(solid).chain(self.set_batches.color.iter().filter(solid));
                let look = Look { diagnostic, samples, nearest, frame: plain, traced: traced.as_ref() };
                self.draw_surfaces(&mut pass, list, look);
                self.draw_virtual(&mut pass, false, look);
                self.draw_hair(&mut pass, samples, diagnostic != 0);
            }
            // Without a split this one pass draws both halves; with one, each phase draws only its own.
            if !opaque || (!split && !late) {
                blends(self, &mut pass, plain);
            }
        }
        if late {
            self.select_virtual_late(encoder, view_proj);
            let Some(mut pass) = self.color_pass(encoder, None, split, true) else { return };
            pass.set_bind_group(0, &self.frame_bind_group, &[]);
            let look = Look { diagnostic, samples, nearest, frame: &self.frame_bind_group, traced: traced.as_ref() };
            self.draw_virtual(&mut pass, true, look);
            if !split {
                blends(self, &mut pass, &self.frame_bind_group);
            }
        }
    }

    /// Begins a pass into the scene target: a new picture with `clear`, else on top of what is there. The multisampled
    /// image only survives with `keep`; `resolve` writes the plain one.
    fn color_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        clear: Option<wgpu::Color>,
        keep: bool,
        resolve: bool,
    ) -> Option<wgpu::RenderPass<'e>> {
        let target = self.scene_target.as_ref()?;
        let (view, resolve_target, depth) = match &target.msaa {
            Some((_, cv, _, dv)) => (cv, resolve.then_some(&target.color_view), dv),
            None => (&target.color_view, None, &target.depth_view),
        };
        let store = if target.msaa.is_some() && !keep { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store };
        let depth_load = if clear.is_some() { wgpu::LoadOp::Clear(0.0) } else { wgpu::LoadOp::Load };
        Some(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(if clear.is_some() { "spark scene" } else { "spark scene on top" }),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations { load: clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear), store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations { load: depth_load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        }))
    }

    /// Draws batches of surfaces in their order. The material bind groups were ensured with the frame's batches (see
    /// `ensure_batch_materials`), so the pass only looks them up.
    fn draw_surfaces<'a>(&self, pass: &mut wgpu::RenderPass<'_>, batches: impl Iterator<Item = &'a Batch3>, look: Look<'_>) {
        let Look { diagnostic, samples, nearest, .. } = look;
        let mut last_traced = false;
        let (mut last_pipe, mut last_shader, mut last_mesh, mut last_texture) = (None, None, usize::MAX, None::<MaterialMapsKey>);
        let mut last_skin: Option<ObjectId> = None;
        for b in batches {
            let pipe_key = (self.scene_format, b.variant | diagnostic, samples);
            if last_pipe != Some((b.shader, b.variant)) {
                let Some(pipe) = self.lit_pipeline(pass, b.shader, pipe_key, look, &mut last_traced) else {
                    log::error!("scene: missing pipeline for shader {:?} variant {}; skipping batch", b.shader, b.variant);
                    continue;
                };
                pass.set_pipeline(pipe);
                last_pipe = Some((b.shader, b.variant));
            }
            if last_shader != Some((b.shader, b.sheen_maps)) {
                pass.set_bind_group(3, self.surface_resources(b), &[]);
                last_shader = Some((b.shader, b.sheen_maps));
            }
            pass.set_bind_group(1, &self.object_bind_group, &[]);
            let Some(mesh) = self.meshes.get(b.mesh).and_then(|m| m.as_ref()) else {
                continue;
            };
            let textures = (b.texture, b.normal_map, b.orm_map, b.emissive_map, b.fine_maps, b.map_uvs, nearest);
            if last_texture != Some(textures) {
                pass.set_bind_group(2, self.material_group(b, nearest), &[]);
                last_texture = Some(textures);
            }
            if self.gpu_cull.active()
                && let Some(tile) = b.meshlet
            {
                let Some((vertices, indices)) = self.meshlet_buffers(tile) else { continue };
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed_indirect(self.gpu_cull.args(), u64::from(b.arg) * INDIRECT_ARGS_BYTES);
                last_mesh = usize::MAX;
                continue;
            }
            let (indices, count) = if diagnostic == VARIANT_WIREFRAME {
                let Some(edges) = self.wire_edges.get(&b.mesh) else { continue };
                (&edges.buffer, edges.count)
            } else {
                (&mesh.indices, mesh.index_count)
            };
            if b.variant & VARIANT_SHEEN_UVS != 0
                && let Some(uvs) = &mesh.sheen_uvs
            {
                pass.set_vertex_buffer(1, uvs.slice(..));
            }
            if let Some(uvs) = self.lightmaps.stream(b.mesh, b.baked) {
                pass.set_vertex_buffer(2, uvs.slice(..));
            }
            if b.variant & VARIANT_UV2 != 0
                && let Some((uvs, _)) = &mesh.uv2
            {
                pass.set_vertex_buffer(2, uvs.slice(..));
            }
            if last_mesh != b.mesh || last_skin != b.skin {
                pass.set_vertex_buffer(0, self.batch_vertices(b));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                last_mesh = b.mesh;
                last_skin = b.skin;
            }
            if self.gpu_cull.active() && !b.direct {
                // Instance count and first instance come from the cull pass's compacted list.
                pass.draw_indexed_indirect(self.gpu_cull.args(), u64::from(b.arg) * INDIRECT_ARGS_BYTES);
            } else {
                pass.draw_indexed(0..count, 0, b.first..b.first + b.count);
            }
        }
        if last_traced {
            pass.set_bind_group(0, look.frame, &[]);
        }
    }

    /// The pipeline of a surface: the one that reads what the rays found where there is one, with the frame group it wants.
    pub(crate) fn lit_pipeline(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        shader: ShaderRef,
        key: (wgpu::TextureFormat, u16, u32),
        look: Look<'_>,
        last_traced: &mut bool,
    ) -> Option<&wgpu::RenderPipeline> {
        let traced = look.traced.and_then(|group| Some((self.try_pipeline(shader, (key.0, key.1 | VARIANT_TRACED, key.2))?, group)));
        if *last_traced != traced.is_some() {
            pass.set_bind_group(0, traced.map_or(look.frame, |t| t.1), &[]);
            *last_traced = traced.is_some();
        }
        let plain = || self.try_pipeline(shader, key).or_else(|| self.try_pipeline(ShaderRef::Default, key));
        traced.map(|t| t.0).or_else(plain)
    }

    /// Creates the texture bind group of every normal / ORM / emissive-mapped batch once per frame. The color pass and
    /// the probe captures both bind them; ensuring them before either runs keeps a capture from mutating the renderer
    /// while it draws with it.
    fn ensure_batch_materials(&mut self, world: &World, nearest: bool) {
        let batches = std::mem::take(&mut self.batches);
        let set_batches = std::mem::take(&mut self.set_batches);
        let plan = std::mem::take(&mut self.virtual_plan);
        for b in batches.iter().chain(&set_batches.color).chain(Self::virtual_color_batches(&plan)) {
            if b.sheen_maps != [None; 2] && !self.sheen_groups.contains_key(&b.sheen_maps) {
                let [color, roughness] = b.sheen_maps.map(|id| id.map(|id| id.0 as usize));
                // Ordinary color mips weight RGB by opacity. A packed sheen texture has
                // independent roughness in A; never let that mask or bleed into its tint.
                if let Some(t) = color
                    && self.textures[t].has_alpha
                    && self.textures[t].texture.mip_level_count() > 1
                {
                    self.ensure_data_texture(&world.assets, color, MapRole::SheenColor);
                }
                let view = |t: Option<usize>| t.map_or(&self.white.view, |i| &self.textures[i].view);
                let tint =
                    color.and_then(|t| self.data_textures.get(&(self.texture_uids[t], MapRole::SheenColor))).unwrap_or_else(|| view(color));
                let group = crate::shaders::shader_resource_views(
                    &self.device,
                    &self.shader_layout,
                    &self.texture_samplers,
                    &self.default_surface.params,
                    [tint, view(roughness)],
                    self.compute.drawn([None; spark_core::compute::SLOTS]),
                );
                self.sheen_groups.insert(b.sheen_maps, group);
            }
            let Some(key) = b.maps(nearest) else { continue };
            if self.normal_mapped_groups.contains_key(&key) {
                continue;
            }
            if !b.map_uvs.is_none() && !self.uv_map_buffers.contains_key(&b.map_uvs) {
                self.uv_map_buffers.insert(b.map_uvs, crate::assets::uv_maps_buffer(&self.device, b.map_uvs));
            }
            self.ensure_data_texture(&world.assets, b.normal_map, MapRole::Normal);
            self.ensure_data_texture(&world.assets, b.orm_map, MapRole::Data);
            self.ensure_data_texture(&world.assets, b.fine_maps[0], MapRole::Data);
            self.ensure_data_texture(&world.assets, b.fine_maps[2], MapRole::Normal);
            let data = |t: Option<usize>, role: MapRole| t.and_then(|t| self.data_textures.get(&(self.texture_uids[t], role)));
            let base = b.texture.map_or(&self.white.view, |t| &self.textures[t].view);
            let view = wgpu::BindingResource::TextureView;
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark mapped material"),
                layout: &self.texture_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: view(base) },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.texture_samplers[if nearest { 0 } else { 1 }]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: view(data(b.normal_map, MapRole::Normal).unwrap_or(&self.flat_normal.normal)),
                    },
                    wgpu::BindGroupEntry { binding: 3, resource: view(data(b.orm_map, MapRole::Data).unwrap_or(&self.flat_normal.orm)) },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: view(b.emissive_map.map_or(&self.flat_normal.white, |t| &self.textures[t].view)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: view(data(b.fine_maps[0], MapRole::Data).unwrap_or(&self.flat_normal.white)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: view(b.fine_maps[1].map_or(&self.flat_normal.white, |t| &self.textures[t].view)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: view(data(b.fine_maps[2], MapRole::Normal).unwrap_or(&self.flat_normal.normal)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: self.uv_map_buffers.get(&b.map_uvs).unwrap_or(&self.flat_normal.uv_maps).as_entire_binding(),
                    },
                ],
            });
            self.normal_mapped_groups.insert(key, group);
        }
        self.batches = batches;
        self.set_batches = set_batches;
        self.virtual_plan = plan;
    }

    /// The textures of a batch, once `ensure_batch_materials` has seen it.
    pub(crate) fn material_group(&self, b: &Batch3, nearest: bool) -> &wgpu::BindGroup {
        b.maps(nearest).and_then(|key| self.normal_mapped_groups.get(&key)).unwrap_or_else(|| {
            let tex = b.texture.map_or(&self.white, |t| &self.textures[t]);
            if nearest { &tex.nearest } else { &tex.linear }
        })
    }

    pub(crate) fn surface_resources(&self, batch: &Batch3) -> &wgpu::BindGroup {
        if batch.sheen_maps == [None; 2] { &self.shader(batch.shader).resources } else { &self.sheen_groups[&batch.sheen_maps] }
    }

    fn capture_due_probes(
        &mut self,
        world: &World,
        base: &FrameUniform,
        due: impl Iterator<Item = (crate::probes::ProbeKey, spark_core::reflection_probe::ReflectionProbe)>,
        wait: bool,
    ) {
        for (key, probe) in due {
            let started = spark_core::clock::Instant::now();
            let Some(readback) = self.capture_probe(world, base, &probe) else { continue };
            self.probes.set_pending(key, readback, started);
            if !wait {
                break;
            }
            self.probes.advance(&self.device, &self.queue, world, true);
        }
    }

    /// Submit the six faces with a separate frame uniform per submission and begin mapping their staging buffer.
    fn capture_probe(
        &mut self,
        world: &World,
        base: &FrameUniform,
        probe: &spark_core::reflection_probe::ReflectionProbe,
    ) -> Option<crate::probes::ProbeReadback> {
        let size = probe.capture_size();
        let mip = (spark_core::reflection_probe::MAX_PROBE_RESOLUTION / size).trailing_zeros();
        let (colors, depth, texture): ([wgpu::TextureView; 6], wgpu::TextureView, wgpu::Texture) = {
            let capture = self.probes.capture();
            let Some(faces) = capture.color.get(mip as usize) else {
                log::warn!("reflection probe at {size}px has no capture mip; skipping the capture");
                return None;
            };
            let Some(depth) = capture.depth.get(mip as usize).cloned() else {
                log::warn!("reflection probe at {size}px has no capture depth; skipping the capture");
                return None;
            };
            (std::array::from_fn(|face| faces[face].clone()), depth, capture.texture.clone())
        };
        let texel = crate::ibl::bytes_per_texel(self.scene_format);
        let padded = (size * texel).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark reflection probe readback"),
            size: u64::from(padded) * u64::from(size) * 6,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        if world.scene.sky.is_some() {
            self.ensure_sky_pipeline(1);
        }
        let nearest = world.render.filter == TextureFilter::Nearest;
        let bg = world.scene.background.to_linear();
        let light_count = self.probes.upload_lights(&self.queue, &world.scene, &self.world_matrices, &self.world_visible, probe.position);
        for (face, color) in colors.iter().enumerate() {
            let (view, proj) = crate::probes::capture_view_proj(probe.position, face);
            let view_proj = proj * view;
            // Opaque surfaces receive diffuse IBL, the sun and a bounded set of unshadowed local lights.
            // No camera shadow maps, decals, SSR, GI, other probes, contact shadows, fog or debug view.
            let mut pf = *base;
            pf.view_proj = view_proj.to_cols_array_2d();
            pf.view = view.to_cols_array_2d();
            pf.proj = proj.to_cols_array_2d();
            pf.inv_view_proj = view_proj.inverse().to_cols_array_2d();
            pf.camera_pos = probe.position.extend(1.0).to_array();
            pf.camera = [crate::probes::CAPTURE_NEAR, crate::probes::CAPTURE_FAR, std::f32::consts::FRAC_PI_2, 1.0];
            pf.screen = [size as f32, size as f32, size as f32, size as f32];
            pf.prev_view_proj = pf.view_proj;
            pf.light_count = [light_count, 0, 0, 0];
            pf.shadow = [0.0; 4];
            pf.shadow_count = [0; 4];
            pf.light_shadow = [0.0; 4];
            pf.ibl = [pf.ibl[0], 0.0, 0.0, 0.0];
            pf.gi = [0.0; 4];
            pf.probes = [0.0; 4];
            pf.probes_info = [0.0; 4];
            pf.fog = [0.0; 4];
            pf.fog_height = [0.0; 4];
            pf.water_min[3] = 0.0;
            self.queue.write_buffer(&self.probe_frame_buffer, 0, bytemuck::bytes_of(&pf));

            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark probe capture") });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("spark probe face"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r: bg[0] as f64, g: bg[1] as f64, b: bg[2] as f64, a: 1.0 }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.probe_frame_bind_group, &[]);
                if world.scene.sky.is_some()
                    && let Some(sky) = self.sky_pipelines.get(&1)
                {
                    pass.set_pipeline(sky);
                    pass.draw(0..3, 0..1);
                }
                self.draw_capture_batches(&mut pass, nearest);
            }
            if face == colors.len() - 1 {
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: mip,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &staging,
                        layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(size) },
                    },
                    wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
                );
            }
            self.queue.submit([encoder.finish()]);
        }

        Some(crate::probes::ProbeReadback::new(staging, size, padded, self.scene_format))
    }

    /// Draws the opaque batches into a probe capture pass. Same bindings as the color pass, but no split: a probe
    /// captures the opaque scene only.
    fn draw_capture_batches(&self, pass: &mut wgpu::RenderPass<'_>, nearest: bool) {
        self.draw_solid_batches(pass, nearest, (self.scene_format, 0), false);
    }

    /// The opaque batches at one sample per pixel, with pipelines of `format` and `extra` variant bits. `seen` = what the
    /// main camera sees, after culling on the GPU and with the copies of sets.
    pub(crate) fn draw_solid_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        nearest: bool,
        (format, extra): (wgpu::TextureFormat, u16),
        seen: bool,
    ) {
        let compact = seen && self.gpu_cull.active();
        let sets = self.set_batches.color.iter().filter(|_| seen);
        let (mut last_pipe, mut last_shader, mut last_mesh, mut last_texture) = (None, None, usize::MAX, None::<MaterialMapsKey>);
        let mut last_skin: Option<ObjectId> = None;
        for b in self.batches.iter().chain(sets).filter(|b| b.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) == 0) {
            if last_pipe != Some((b.shader, b.variant)) {
                let key = (format, b.variant | extra, 1);
                let Some(pipe) = self.try_pipeline(b.shader, key).or_else(|| self.try_pipeline(ShaderRef::Default, key)) else {
                    continue;
                };
                pass.set_pipeline(pipe);
                last_pipe = Some((b.shader, b.variant));
            }
            if last_shader != Some((b.shader, b.sheen_maps)) {
                pass.set_bind_group(3, self.surface_resources(b), &[]);
                last_shader = Some((b.shader, b.sheen_maps));
            }
            pass.set_bind_group(1, &self.object_bind_group, &[]);
            let Some(mesh) = self.meshes.get(b.mesh).and_then(|m| m.as_ref()) else {
                continue;
            };
            let textures = (b.texture, b.normal_map, b.orm_map, b.emissive_map, b.fine_maps, b.map_uvs, nearest);
            if last_texture != Some(textures) {
                let group = match b.maps(nearest) {
                    Some(key) => &self.normal_mapped_groups[&key], // created above
                    None => {
                        let tex = b.texture.map(|t| &self.textures[t]).unwrap_or(&self.white);
                        if nearest { &tex.nearest } else { &tex.linear }
                    }
                };
                pass.set_bind_group(2, group, &[]);
                last_texture = Some(textures);
            }
            if compact && let Some(tile) = b.meshlet {
                let Some((vertices, indices)) = self.meshlet_buffers(tile) else { continue };
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed_indirect(self.gpu_cull.args(), u64::from(b.arg) * INDIRECT_ARGS_BYTES);
                last_mesh = usize::MAX;
                continue;
            }
            if b.variant & VARIANT_SHEEN_UVS != 0
                && let Some(uvs) = &mesh.sheen_uvs
            {
                pass.set_vertex_buffer(1, uvs.slice(..));
            }
            if let Some(uvs) = self.lightmaps.stream(b.mesh, b.baked) {
                pass.set_vertex_buffer(2, uvs.slice(..));
            }
            if b.variant & VARIANT_UV2 != 0
                && let Some((uvs, _)) = &mesh.uv2
            {
                pass.set_vertex_buffer(2, uvs.slice(..));
            }
            if last_mesh != b.mesh || last_skin != b.skin {
                pass.set_vertex_buffer(0, self.batch_vertices(b));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                last_mesh = b.mesh;
                last_skin = b.skin;
            }
            if compact && !b.direct {
                pass.draw_indexed_indirect(self.gpu_cull.args(), u64::from(b.arg) * INDIRECT_ARGS_BYTES);
            } else {
                pass.draw_indexed(0..mesh.index_count, 0, b.first..b.first + b.count);
            }
        }
    }

    /// Copy opaque colour before blending for refraction and the TAA mask. Only glass needs mips.
    fn encode_transmission(&mut self, encoder: &mut wgpu::CommandEncoder, samples: u32) {
        // Water also asks how deep the scene behind it is.
        if self.transmission.target().is_some_and(|t| t.depth.is_some()) {
            self.resolve_depth_now(encoder, samples);
        }
        let Some(target) = self.scene_target.as_ref() else {
            log::error!("transmission: the frame has no scene target; skipping the copy");
            return;
        };
        let Some(transmission) = self.transmission.target() else {
            log::error!("transmission: the pass ran without a copy target; skipping it");
            return;
        };
        let size = target.size;
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &target._color,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &transmission.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        );
        if let Some((depth, _)) = &transmission.depth {
            encoder.copy_texture_to_texture(target._depth.as_image_copy(), depth.as_image_copy(), extent(size));
        }
        // Roughness picks a level of this chain; a sharp pane still samples level 0 (see `transmission_shade`).
        if transmission.texture.mip_level_count() > 1 {
            self.mip_gen.generate_in(&self.device, encoder, &transmission.texture, crate::mips::MipMode::Data);
        }
    }
}

/// The matrix of an object that turns to the camera: its own place and scale, its axes taken from the camera.
pub(crate) fn face_camera(m: Mat4, billboard: spark_core::material::Billboard, cam: &spark_core::Camera) -> Mat4 {
    use spark_core::material::Billboard;
    let at = m.w_axis.truncate();
    let (x, y, z) = match billboard {
        Billboard::None => return m,
        Billboard::Full => (cam.right(), cam.up(), -cam.forward()),
        Billboard::Upright => {
            // An orthographic camera sees every object from the same side.
            let to = if cam.ortho.is_some() { -cam.forward() } else { cam.position - at };
            let z = Vec3::new(to.x, 0.0, to.z).normalize_or(Vec3::Z);
            (Vec3::Y.cross(z), Vec3::Y, z)
        }
    };
    let scale = |axis: spark_core::Vec4| axis.truncate().length();
    Mat4::from_cols((x * scale(m.x_axis)).extend(0.0), (y * scale(m.y_axis)).extend(0.0), (z * scale(m.z_axis)).extend(0.0), m.w_axis)
}

/// The matrices and the place of the last frame's camera, after every position grew by `by`.
pub(crate) fn shift_history(history: &mut Option<(u64, Mat4, Mat4)>, camera: &mut Option<(Vec3, Vec3)>, by: Vec3) {
    let back = Mat4::from_translation(-by);
    if let Some((_, plain, drawn)) = history {
        *plain *= back;
        *drawn *= back;
    }
    if let Some((position, _)) = camera {
        *position += by;
    }
}

/// What a part of the scene adds to the frame.
#[derive(Default)]
struct Gathered<'a> {
    cands: Vec<Candidate>,
    lamp_casters: Vec<LampCaster>,
    /// The candidates of their levels count from the start of the part.
    sets: Vec<SetDraw<'a>>,
    mirrors: Vec<spark_core::ObjectId>,
    wants: Wants,
    culled: u32,
    occluded: u32,
}

/// Runs `gather` on all indices below `count`, a part per call.
#[cfg(not(target_arch = "wasm32"))]
fn in_parts<'a>(count: usize, gather: &(impl Fn(&std::ops::Range<usize>) -> Gathered<'a> + Sync)) -> Vec<Gathered<'a>> {
    const PART: usize = 256;
    let parts: Vec<_> = (0..count).step_by(PART).map(|start| start..(start + PART).min(count)).collect();
    spark_core::tasks::map(&parts, 1, gather)
}

/// The browser has one thread, and its graphics handles stay on it.
#[cfg(target_arch = "wasm32")]
fn in_parts<'a>(count: usize, gather: &impl Fn(&std::ops::Range<usize>) -> Gathered<'a>) -> Vec<Gathered<'a>> {
    vec![gather(&(0..count))]
}

//! Cameras besides the main one (`spark_core::view`): pictures in textures and over parts of the screen.
//!
//! Every view keeps what belongs to its own camera (targets, history, exposure) in a [`ViewState`]; everything else of
//! the renderer is shared. To draw a view its state is swapped into the renderer, one frame is recorded with the ordinary
//! code and submitted, and the state is swapped out again. The buffers of a frame are written through the queue, so each
//! view is submitted before the next one is prepared.
//!
//! Views into textures are drawn before the main picture, which shows them; views over the screen after it. Work that
//! happens once per frame (skinning, particles on the GPU, reflection and light probes) stays with the main camera.

use spark_core::view::{CameraView, ViewTarget, pixels};
use spark_core::{Camera, World};

use crate::consts::*;
use crate::renderer::Renderer;
use crate::resources::*;

/// What is special about the picture being drawn.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shot {
    /// Not the main camera.
    pub(crate) extra: bool,
    /// `None` = the scene's camera.
    pub(crate) camera: Option<Camera>,
    /// The part of the output drawn to, in pixels (`None` = all of it).
    pub(crate) region: Option<[u32; 4]>,
    /// Keep what is already in the output outside the region.
    pub(crate) keep: bool,
    /// The 2D "ui" layer comes later, over all views.
    pub(crate) defer_ui: bool,
    pub(crate) no_effects: bool,
    pub(crate) background: Option<spark_core::Color>,
    /// Size of the 3D image (`None` = from the render settings).
    pub(crate) internal: Option<(u32, u32)>,
    /// The scene in this mirror of the frame.
    pub(crate) mirror: Option<u32>,
}

/// Mirrors keep their state under numbers of their own: this bit, the number of the camera that looks into them
/// (0 = the main one, else its view + 1) and which of its mirrors it is.
const MIRROR_VIEWS: u64 = 1 << 63;
const MIRROR_BITS: u32 = 3;

fn mirror_view(looker: Option<u64>, mirror: u32) -> u64 {
    MIRROR_VIEWS | looker.map_or(0, |id| id + 1) << MIRROR_BITS | u64::from(mirror)
}

/// Where the picture of a view goes.
enum Output<'a> {
    Picture(&'a wgpu::TextureView, wgpu::TextureFormat),
    /// Before the post effects, to this layer of the mirrors.
    Mirror(u32),
}

/// What belongs to one camera.
pub(crate) struct ViewState {
    scene_target: Option<SceneTarget>,
    taa: Option<TaaHistory>,
    taa_output_size: Option<(u32, u32)>,
    camera_history: Option<(u64, spark_core::Mat4, spark_core::Mat4)>,
    prev_view_proj: spark_core::Mat4,
    history_view_proj: spark_core::Mat4,
    last_camera: Option<(spark_core::Vec3, spark_core::Vec3)>,
    occlusion: crate::occlusion::Occlusion,
    depth_pyramid: Option<crate::virtual_geometry::Pyramid>,
    ssr: crate::ssr::Ssr,
    ssgi: crate::ssgi::Ssgi,
    cloud_view: crate::clouds::CloudView,
    transmission: crate::transmission::Transmission,
    exposure: crate::exposure::Exposure,
    post_targets: Vec<PostTarget>,
    frame_bind_group: wgpu::BindGroup,
    layered_bind_group: Option<wgpu::BindGroup>,
    probe_frame_bind_group: wgpu::BindGroup,
    frame_group_key: crate::renderer::FrameGroupKey,
    graph: crate::pass_graph::FrameGraph,
    executed: Vec<&'static str>,
    last_pass_names: Vec<&'static str>,
    last_pass_ms: Vec<f32>,
    postfx: spark_core::render::PostProcessing,
    /// Frame it was last drawn in.
    drawn: Option<u64>,
}

impl ViewState {
    fn new(r: &Renderer) -> Self {
        let mut occlusion = crate::occlusion::Occlusion::default();
        // A picture that is not drawn every frame would hide objects by an old depth.
        occlusion.set_enabled(false);
        Self {
            scene_target: None,
            taa: None,
            taa_output_size: None,
            camera_history: None,
            prev_view_proj: spark_core::Mat4::IDENTITY,
            history_view_proj: spark_core::Mat4::IDENTITY,
            last_camera: None,
            occlusion,
            depth_pyramid: None,
            ssr: crate::ssr::Ssr::new(&r.device, r.scene_format),
            ssgi: crate::ssgi::Ssgi::new(&r.device),
            cloud_view: Default::default(),
            transmission: crate::transmission::Transmission::new(&r.device, r.scene_format),
            exposure: r.exposure.fresh(),
            post_targets: Vec::new(),
            frame_bind_group: r.frame_bind_group.clone(),
            layered_bind_group: None,
            probe_frame_bind_group: r.probe_frame_bind_group.clone(),
            frame_group_key: Default::default(),
            graph: crate::pass_graph::FrameGraph::new(),
            executed: Vec::new(),
            last_pass_names: Vec::new(),
            last_pass_ms: Vec::new(),
            postfx: Default::default(),
            drawn: None,
        }
    }

    pub(crate) fn shift(&mut self, by: spark_core::Vec3) {
        crate::scene::shift_history(&mut self.camera_history, &mut self.last_camera, by);
        self.occlusion.forget();
        self.depth_pyramid = None;
    }

    fn swap(&mut self, r: &mut Renderer) {
        macro_rules! swap {
            ($($field:ident),* $(,)?) => { $(std::mem::swap(&mut self.$field, &mut r.$field);)* };
        }
        swap!(
            scene_target,
            taa,
            taa_output_size,
            camera_history,
            prev_view_proj,
            history_view_proj,
            last_camera,
            occlusion,
            depth_pyramid,
            ssr,
            ssgi,
            cloud_view,
            transmission,
            exposure,
            post_targets,
            frame_bind_group,
            layered_bind_group,
            probe_frame_bind_group,
            frame_group_key,
            graph,
            executed,
            last_pass_names,
            last_pass_ms,
            postfx,
        );
    }
}

/// Sizes of the output while the main camera draws to a part of it.
pub(crate) struct MainPart {
    full: (u32, u32),
}

impl Renderer {
    /// Views over the screen in drawing order.
    fn screen_views(world: &World) -> Vec<(u64, &CameraView)> {
        let mut list: Vec<_> = world.views.entries().filter(|(_, v)| v.enabled && matches!(v.target, ViewTarget::Screen(_))).collect();
        list.sort_by(|a, b| a.1.order.total_cmp(&b.1.order));
        list
    }

    /// Draws the views into textures. Call before the main picture of the frame is recorded.
    pub(crate) fn draw_texture_views(&mut self, world: &World) -> Result<(), String> {
        self.begin_level(world);
        self.sync_buffers(world);
        self.run_compute(world);
        self.draw_main_mirrors(world)?;
        self.view_mirrors.retain(|id, _| world.views.get(*id).is_some_and(|v| v.enabled));
        self.views.retain(|id, _| {
            if *id < MIRROR_VIEWS {
                return world.views.get(*id).is_some();
            }
            let number = *id & !MIRROR_VIEWS;
            let mirrors = match number >> MIRROR_BITS {
                0 => Some(&self.mirrors),
                looker => self.view_mirrors.get(&(looker - 1)),
            };
            mirrors.is_some_and(|m| number & ((1 << MIRROR_BITS) - 1) < m.planes.len() as u64)
        });
        if world.views.is_empty() {
            return Ok(());
        }
        let frame = world.time.frame;
        let due: Vec<(u64, &CameraView, spark_core::TextureId)> = world
            .views
            .entries()
            .filter(|(id, v)| {
                let drawn = self.views.get(id).and_then(|s| s.drawn);
                v.enabled && drawn.is_none_or(|d| frame.saturating_sub(d) >= u64::from(v.every.max(1)))
            })
            .filter_map(|(id, v)| match v.target {
                ViewTarget::Texture(t) if world.assets.is_render_target(t) => Some((id, v, t)),
                _ => None,
            })
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        // The motion of deformed meshes belongs to the main camera: they are uploaded and posed under its state.
        self.streaming = world.render.texture_budget > 0;
        self.sync_assets(&world.assets, frame);
        self.sync_shaders(&world.assets);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark skinning") });
        self.skin_models(&mut encoder, world, false);
        self.queue.submit([encoder.finish()]);
        for (id, view, texture) in due {
            let Some(target) = self.textures.get(texture.0 as usize).map(|t| t.texture.clone()) else { continue };
            let size = (target.width(), target.height());
            let surface = target.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
            let shot = Shot {
                extra: true,
                camera: view.world_camera(&world.scene, world.time.alpha()),
                no_effects: !view.effects,
                background: view.background,
                internal: Some(size),
                defer_ui: true,
                ..Default::default()
            };
            if shot.camera.is_some() {
                self.draw_camera(world, (id, view), shot, size, Output::Picture(&surface, target.format()))?;
                self.mip_gen.generate(&self.device, &self.queue, &target, crate::mips::MipMode::Color);
            }
        }
        Ok(())
    }

    fn draw_view(&mut self, world: &World, id: u64, shot: Shot, size: (u32, u32), output: Output) -> Result<(), String> {
        let mut state = self.views.remove(&id).unwrap_or_else(|| ViewState::new(self));
        let main = (std::mem::replace(&mut self.shot, shot), self.width, self.height);
        let clock = (std::mem::take(&mut self.pass_timing), std::mem::take(&mut self.pass_clock.profiling_view));
        (self.width, self.height) = size;
        state.swap(self);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark extra view") });
        let drawn = self.draw_scene(&mut encoder, world, false);
        if drawn.is_ok() {
            match output {
                Output::Picture(view, format) => {
                    self.draw_post(&mut encoder, view, format, world);
                }
                Output::Mirror(layer) => {
                    if let (Some(from), Some(to)) = (&self.scene_target, self.mirrors.texture()) {
                        let mut at = to.as_image_copy();
                        at.origin.z = layer;
                        encoder.copy_texture_to_texture(from._color.as_image_copy(), at, crate::gpu_util::extent(from.size));
                    }
                }
            }
            self.queue.submit([encoder.finish()]);
        }
        state.swap(self);
        state.drawn = Some(world.time.frame);
        (self.shot, self.width, self.height) = main;
        (self.pass_timing, self.pass_clock.profiling_view) = clock;
        self.views.insert(id, state);
        drawn.map(|_| ())
    }

    /// Draws one more camera, first what it sees in mirrors.
    fn draw_camera(
        &mut self,
        world: &World,
        (id, view): (u64, &CameraView),
        shot: Shot,
        size: (u32, u32),
        output: Output,
    ) -> Result<(), String> {
        let mut mirrors = self.view_mirrors.remove(&id).unwrap_or_else(|| crate::mirrors::Mirrors::new(&self.device, self.scene_format));
        // Which surfaces are mirrors is known already.
        mirrors.known = self.mirrors.known.take();
        std::mem::swap(&mut self.mirrors, &mut mirrors);
        let most = if view.mirrors { world.render.mirrors } else { 0 };
        let drawn = match (shot.camera, shot.internal) {
            (Some(camera), Some(internal)) => self.draw_mirrors(world, Some(id), (&camera, shot.background), most, size, internal),
            _ => Ok(()),
        };
        let drawn = drawn.and_then(|()| self.draw_view(world, id, shot, size, output));
        std::mem::swap(&mut self.mirrors, &mut mirrors);
        self.mirrors.known = mirrors.known.take();
        self.view_mirrors.insert(id, mirrors);
        drawn
    }

    /// Draws what the mirrors of the main picture show.
    fn draw_main_mirrors(&mut self, world: &World) -> Result<(), String> {
        let rs = &world.render;
        let full = (self.width, self.height);
        let part = rs.viewport.map_or([0, 0, full.0, full.1], |rect| pixels(rect, full.0, full.1));
        let whole = rs.internal_size_at(full.0, full.1, self.scale(rs));
        let side = |all: u32, part: u32, of: u32| (f64::from(all) * f64::from(part) / f64::from(of.max(1))).round().max(1.0) as u32;
        let internal = (side(whole.0, part[2], full.0), side(whole.1, part[3], full.1));
        self.draw_mirrors(world, None, (&world.scene.camera, None), rs.mirrors, (part[2], part[3]), internal)
    }

    /// Draws what `camera` sees in its mirrors, at most `most` of them. `size` = the picture of the camera, `internal` = its
    /// 3D image.
    fn draw_mirrors(
        &mut self,
        world: &World,
        looker: Option<u64>,
        (camera, background): (&Camera, Option<spark_core::Color>),
        most: u32,
        size: (u32, u32),
        internal: (u32, u32),
    ) -> Result<(), String> {
        let rs = &world.render;
        let seen = camera.render_projection(size.0 as f32 / size.1 as f32) * camera.view();
        let most = if rs.debug_view == spark_core::render::DebugView::Off { most } else { 0 };
        self.mirrors.plan(world, camera, seen, most);
        let share = rs.mirror_resolution.clamp(0.1, 1.0);
        let side = |all: u32| (all as f32 * share).round().max(1.0) as u32;
        let internal = (side(internal.0), side(internal.1));
        if self.mirrors.reserve(&self.device, self.scene_format, internal) {
            self.frame_group_epoch += 1;
        }
        if self.mirrors.planes.is_empty() {
            return Ok(());
        }
        self.streaming = rs.texture_budget > 0;
        self.sync_assets(&world.assets, world.time.frame);
        self.sync_shaders(&world.assets);
        if looker.is_none() {
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark skinning") });
            self.skin_models(&mut encoder, world, false);
            self.queue.submit([encoder.finish()]);
        }
        for i in 0..self.mirrors.planes.len() as u32 {
            let shot = Shot {
                extra: true,
                camera: Some(crate::mirrors::reflected(camera, &self.mirrors.planes[i as usize])),
                no_effects: true,
                background,
                internal: Some(internal),
                defer_ui: true,
                mirror: Some(i),
                ..Default::default()
            };
            self.draw_view(world, mirror_view(looker, i), shot, size, Output::Mirror(i))?;
        }
        if let Some(texture) = self.mirrors.texture() {
            // Rougher mirrors look at a smaller level.
            self.mip_gen.generate(&self.device, &self.queue, texture, crate::mips::MipMode::Data);
        }
        Ok(())
    }

    /// Before the main picture is recorded: limits it to its part of the screen.
    pub(crate) fn begin_main_part(&mut self, world: &World) -> MainPart {
        let full = (self.width, self.height);
        let region = world.render.viewport.map(|rect| pixels(rect, full.0, full.1));
        let views = !Self::screen_views(world).is_empty();
        self.shot = Shot { region, defer_ui: views || region.is_some(), ..Default::default() };
        if let Some([_, _, w, h]) = region {
            (self.width, self.height) = (w, h);
            let whole = world.render.internal_size_at(full.0, full.1, self.scale(&world.render));
            let part = |all: u32, part: u32, of: u32| (f64::from(all) * f64::from(part) / f64::from(of.max(1))).round().max(1.0) as u32;
            self.shot.internal = Some((part(whole.0, w, full.0), part(whole.1, h, full.1)));
        }
        MainPart { full }
    }

    pub(crate) fn end_main_part(&mut self, part: MainPart) {
        (self.width, self.height) = part.full;
    }

    /// Draws the views over the screen and then the 2D "ui" layer. Call after the main picture was submitted.
    pub(crate) fn draw_screen_views(
        &mut self,
        world: &World,
        output: &wgpu::TextureView,
        format: wgpu::TextureFormat,
    ) -> Result<(), String> {
        if !std::mem::take(&mut self.shot).defer_ui {
            return Ok(());
        }
        let full = (self.width, self.height);
        for (id, view) in Self::screen_views(world) {
            let ViewTarget::Screen(rect) = view.target else { continue };
            let region = pixels(rect, full.0, full.1);
            let whole = world.render.internal_size_at(full.0, full.1, self.scale(&world.render));
            let part = |all: u32, part: u32, of: u32| (f64::from(all) * f64::from(part) / f64::from(of.max(1))).round().max(1.0) as u32;
            let shot = Shot {
                extra: true,
                camera: view.world_camera(&world.scene, world.time.alpha()),
                region: Some(region),
                keep: true,
                defer_ui: true,
                no_effects: !view.effects,
                background: view.background,
                internal: Some((part(whole.0, region[2], full.0), part(whole.1, region[3], full.1))),
                mirror: None,
            };
            if shot.camera.is_some() {
                self.draw_camera(world, (id, view), shot, (region[2], region[3]), Output::Picture(output, format))?;
            }
        }
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark ui") });
        self.draw_ui_layer(&mut encoder, output, format, world);
        self.queue.submit([encoder.finish()]);
        Ok(())
    }
}

/// A texture a camera draws into, with room for its smaller mips.
pub(crate) fn target_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark render target"),
        size: crate::gpu_util::extent((width, height)),
        mip_level_count: crate::mips::mip_levels(width, height),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: COLOR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

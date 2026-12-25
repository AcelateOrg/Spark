use crate::animation::Animator;
use crate::assets::{Assets, MeshId};
use crate::audio::Audio;
use crate::branding::Branding;
use crate::canvas::Canvas;
use crate::destruction::Destruction;
use crate::input::Input;
use crate::material::Material;
use crate::mesh::MeshData;
use crate::phases::PhaseLog;
use crate::physics::Physics;
use crate::physics2d::Physics2d;
use crate::render::RenderSettings;
use crate::scene::{Object, ObjectId, Scene};
use crate::time::Time;

/// Window state a game can change at runtime. The app applies changes every frame.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowSettings {
    /// Borderless fullscreen on the current monitor (F11 / Alt+Enter toggle it too).
    pub fullscreen: bool,
    /// Without the title bar and frame of the system.
    pub borderless: bool,
    /// One pending request: the window follows the mouse until its button is up. For a title bar the program draws.
    pub drag: bool,
    /// Window title (`None` = the app's title).
    pub title: Option<String>,
    /// Minimum content size in logical pixels, or None for the platform default.
    pub min_size: Option<(u32, u32)>,
    /// One pending request for a content size in logical pixels.
    pub requested_size: Option<(u32, u32)>,
    /// Shows whole frames at the pace of the monitor. The project file sets how a game starts.
    pub vsync: bool,
    /// Most frames per second; `None` = no limit.
    pub max_fps: Option<f32>,
    pub cursor: Cursor,
    /// How many times brighter than white the monitor can show a picture now, set by the renderer; 1 without HDR.
    pub headroom: f32,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            fullscreen: false,
            borderless: false,
            drag: false,
            title: None,
            min_size: None,
            requested_size: None,
            vsync: true,
            max_fps: None,
            cursor: Cursor::Arrow,
            headroom: 1.0,
        }
    }
}

/// The mouse cursor over the game.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Cursor {
    #[default]
    Arrow,
    /// A cursor of the system by its CSS name, one of [`Cursor::SHAPES`].
    Shape(String),
    /// A picture, `size` logical pixels high; `hot` is the point that clicks, 0..1 of the picture.
    Image { texture: crate::TextureId, size: f32, hot: [f32; 2] },
    /// Not shown (a game that draws its own).
    Hidden,
}

impl Cursor {
    pub const SHAPES: [&'static str; 19] = [
        "default",
        "pointer",
        "text",
        "move",
        "grab",
        "grabbing",
        "crosshair",
        "wait",
        "progress",
        "help",
        "not-allowed",
        "all-scroll",
        "ew-resize",
        "ns-resize",
        "nwse-resize",
        "nesw-resize",
        "zoom-in",
        "zoom-out",
        "copy",
    ];

    /// Largest picture, logical pixels.
    pub const MAX_SIZE: f32 = 128.0;
}

/// An object script that failed (ADR 0005, section 4). The game keeps running; the script host reports it here so
/// that devtools and tools can show it next to the node.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptFailure {
    /// Node id of the object (`None` when it was already destroyed).
    pub node_id: Option<crate::node_id::NodeId>,
    /// Name of the object (empty = unnamed).
    pub object: String,
    /// Stable error code (`SPK-1000`, ...).
    pub code: String,
    /// Full message: script path, callback, object and the error.
    pub message: String,
}

/// Failures kept for the next [`World::take_script_failures`]; more are dropped (the host logs every one).
const MAX_PENDING_FAILURES: usize = 256;

/// Which scene files the game has loaded: what an editor that mirrors its edits must match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Level {
    /// Game paths (`levels/arena.scene`), the replacing one first, then the ones added to it.
    pub files: Vec<String>,
    /// Bumped by every load and every restart.
    pub generation: u64,
}

/// What `spark serve` tells the game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServeSettings {
    /// Overrides the port the game asks `net.host` for.
    pub port: Option<u16>,
    /// Listen on every address (other machines can join).
    pub public: bool,
}

/// Everything the game can touch. Pure data: renderer, window and scripts read/write it.
#[derive(Debug, Default)]
pub struct World {
    pub scene: Scene,
    /// How far the world was moved to stay near zero (see [`crate::origin`]).
    pub origin: crate::origin::Origin,
    pub assets: Assets,
    /// Which objects are drawn with `render.lightmap`.
    pub lightmap: crate::lightmap::LightmapState,
    pub input: Input,
    /// Language and texts.
    pub locale: crate::locale::Locale,
    pub subtitles: crate::subtitles::Subtitles,
    /// Mouths that follow speech.
    pub speakers: crate::lips::Speakers,
    /// Commands and messages over the running game.
    pub console: crate::console::Console,
    pub time: Time,
    /// Per-system CPU frame timing (disabled by default; enable it with
    /// [`crate::profile::FrameProfile::set_enabled`]).
    pub profile: crate::profile::FrameProfile,
    /// Resolution, texture sampling, custom shaders and post passes.
    pub render: RenderSettings,
    /// What virtual geometry did in the last drawn frame.
    pub virtual_stats: crate::render::VirtualStats,
    /// 3D physics: gravity, the pause switch, this frame's collision events, joints and the backend.
    /// Crate-private since ADR 0014 slice 2: outside `spark-core` the only path is [`World::physics`] and
    /// [`World::physics_mut`].
    pub(crate) physics: Physics,
    pub(crate) physics2d: Physics2d,
    pub audio: Audio,
    /// Immediate-mode 2D drawing, cleared every frame.
    pub canvas: Canvas,
    /// Spark splash / badge state (see [`crate::branding`]).
    pub branding: Branding,
    /// Spawned glTF models and their animations (see [`crate::animation`]).
    pub animator: Animator,
    /// Renderer supports compute skinning. Headless simulations keep the CPU path.
    pub(crate) gpu_skinning: bool,
    /// Largest compute storage binding accepted by the active renderer, in bytes.
    pub(crate) gpu_skinning_max_bytes: u64,
    pub(crate) gpu_skinning_max_workgroups: u32,
    /// The renderer can trace rays (`graphics.rt_*`). False without one.
    pub ray_tracing: bool,
    /// Particle emitters (see [`crate::particles`]).
    pub(crate) particles: crate::particles::Particles,
    /// Ribbons behind objects, camera-facing or flat on the ground (see [`crate::trail`]).
    pub trails: crate::trail::Trails,
    pub sequences: crate::sequence::Sequences,
    /// What the `sound` components of the objects play.
    pub emitters: crate::audio::Emitters,
    /// World-space polyline ribbons made by scripts (see [`crate::trail`]).
    pub lines: crate::trail::Lines,
    /// `path.follow` runners (see [`crate::spline`]).
    pub path_followers: crate::spline::PathFollowers,
    /// 2D particle emitters in canvas coordinates (see [`crate::particles2d`]).
    pub particles2d: crate::particles2d::Particles2d,
    /// Loaded 2D skeletons and the ones attached to objects (see [`crate::skeleton2d`]).
    pub skeletons2d: crate::skeleton2d::Skeletons2d,
    /// The camera rig that drives the render camera, if any (see [`crate::camera_rig`]).
    pub camera_rigs: crate::camera_rig::CameraRigs,
    /// Images projected onto surfaces (see [`crate::decal`]).
    pub decals: crate::decal::Decals,
    /// Boxes with post effects of their own (see [`crate::zones`]).
    pub post_zones: crate::zones::Zones<crate::zones::PostZone>,
    /// Cameras besides the main one (see [`crate::view`]).
    pub views: crate::zones::Zones<crate::view::CameraView>,
    /// More windows of the system (see [`crate::windows`]).
    pub windows: crate::windows::Windows,
    /// Texts standing in the scene (see [`crate::label`]).
    pub labels: crate::label::Labels,
    /// Objects drawn as thousands of copies (see [`crate::instances`]).
    pub instances: crate::instances::Instances,
    /// People that walk by the thousand (see [`crate::crowd`]).
    pub crowds: crate::crowd::Crowds,
    /// Clothes that hang and swing on characters (see [`crate::garment`]).
    pub garments: crate::garment::Garments,
    /// Hair and fur that grow on meshes (see [`crate::hair`]).
    pub hairs: crate::hair::Hairs,
    /// The drawn surfaces of water volumes (see [`crate::water`]).
    pub waters: crate::water::Surfaces,
    /// What `water` and `foliage` components made (see [`crate::scenery`]).
    pub scenery: crate::scenery::Scenery,
    /// What `blocks` components made (see [`crate::blocks`]).
    pub blocks: crate::blocks::BlockWorld,
    /// What `solid` components made (see [`crate::solid`]).
    pub solids: crate::solid::SolidWorld,
    /// Clouds of local fog (see [`crate::zones`]).
    pub fog_zones: crate::zones::Zones<crate::zones::FogZone>,
    /// Box-shaped scene captures reflected on the surfaces inside them (see [`crate::reflection_probe`]).
    pub reflection_probes: crate::reflection_probe::ReflectionProbes,
    /// Destructible objects, their debris and pending `broken` events (see [`crate::destruction`]).
    pub destruction: Destruction,
    /// Height-grid terrains and their chunks (see [`crate::terrain`]).
    pub terrains: crate::terrain::Terrains,
    /// The atmosphere sky that follows the sun, if `sky { atmosphere = true }` made one (see [`crate::atmosphere`]).
    pub live_sky: Option<crate::atmosphere::LiveSky>,
    /// Walkable grid and walking objects (see [`crate::nav`]).
    pub(crate) nav: crate::nav::Nav,
    /// Playing video clips and their textures (see [`crate::video`]).
    pub video: crate::video::Videos,
    /// Compute shaders: their buffers and what waits for the GPU.
    pub compute: crate::compute::Compute,
    /// A video of the run being written, and requests for one (ignored in tests and servers).
    pub recording: crate::record::Recording,
    /// Fullscreen / title requests for the window (ignored in headless runs).
    pub window: WindowSettings,
    /// What the script host's streamed world (`world.stream`) is doing; empty until a game streamed a world.
    pub stream: crate::stream::StreamStats,
    /// Set by `spark serve` before startup. The server may override `net.host`'s port and opt in to listening beyond loopback.
    pub serve: Option<ServeSettings>,
    /// Debug overlay (FPS, GPU, scene stats). Toggle with F1 in the runner.
    pub debug: crate::debug::DebugOverlay,
    /// Immediate-mode UI state (buttons, sliders, panels).
    pub ui: crate::ui::Ui,
    /// `NodeId -> ObjectId` table (see [`crate::node_id`]).
    pub(crate) nodes: crate::node_id::NodeIndex,
    /// Live prefab instances (see [`crate::doc::PrefabInstance`]).
    pub(crate) prefabs: crate::doc::PrefabTable,
    /// The phases the last frame entered, in order (see [`crate::phases`] and [`World::phases`]).
    pub(crate) phases: PhaseLog,
    // Frame state lives here, not on Scene: a restore can swap the whole arena mid-callback.
    recording_retirements: bool,
    script_failures: Vec<ScriptFailure>,
    quit: bool,
    restart: bool,
    resets: u64,
    level: Level,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    /// The 3D physics state: gravity, `enabled`, this frame's collision events, joints and the backend.
    /// Read-only; change it through [`World::physics_mut`]. Crate-private field since ADR 0014 slice 2.
    ///
    /// ```
    /// # use spark_core::{Vec3, World};
    /// let mut world = World::new();
    /// world.physics_mut().gravity = Vec3::ZERO;
    /// assert_eq!(world.physics().gravity, Vec3::ZERO);
    /// ```
    pub fn physics(&self) -> &Physics {
        &self.physics
    }

    /// The 3D physics state, to change it: gravity, `enabled`, collision layers and the backend.
    pub fn physics_mut(&mut self) -> &mut Physics {
        crate::physics::invalidate_sync(self);
        &mut self.physics
    }

    /// Planar solver state. Query through this view; edits invalidate the cached backend sync.
    pub fn physics2d(&self) -> &Physics2d {
        &self.physics2d
    }

    /// Edit gravity, collision filters, joints or the planar backend.
    pub fn physics2d_mut(&mut self) -> &mut Physics2d {
        self.physics2d.invalidate_sync();
        &mut self.physics2d
    }

    /// Baked navigation surfaces, routes and the live agents.
    pub fn nav(&self) -> &crate::nav::Nav {
        &self.nav
    }

    /// Register obstacles, change surfaces or drain link traversals.
    pub fn nav_mut(&mut self) -> &mut crate::nav::Nav {
        &mut self.nav
    }

    /// Runtime model instances, events and skinning jobs, not the authored components.
    pub fn animator(&self) -> &Animator {
        &self.animator
    }

    /// Edit the animation runtime or drain markers for the script host.
    pub fn animator_mut(&mut self) -> &mut Animator {
        &mut self.animator
    }

    /// Whether the active renderer has enabled compute skinning. The renderer sets all limits
    /// together through [`crate::animation::configure_gpu_skinning`].
    pub fn gpu_skinning(&self) -> bool {
        self.gpu_skinning
    }

    /// Mixer state and queued commands.
    pub fn audio(&self) -> &Audio {
        &self.audio
    }

    /// Install a backend or queue changes to the mixer.
    pub fn audio_mut(&mut self) -> &mut Audio {
        &mut self.audio
    }

    /// Running emitters, including fading effects whose scene object has gone.
    pub fn particles(&self) -> &crate::particles::Particles {
        &self.particles
    }

    /// Start or pause births on a live emitter. Detached effects may finish but cannot restart.
    pub fn set_particle_emitting(&mut self, owner: ObjectId, emitting: bool) -> bool {
        let Some(emitter) = self.particles.attached_mut(&self.scene, owner) else { return false };
        emitter.emitting = emitting;
        true
    }

    /// Adds an object with a mesh and material. Returns its handle.
    pub fn spawn(&mut self, mesh: MeshId, material: Material) -> ObjectId {
        let mut object = Object::empty();
        object.mesh = Some(mesh);
        object.material = material;
        object.local_bounds = self.assets.mesh_bounds(mesh);
        self.scene.add(object)
    }

    pub(crate) fn begin_retirements(&mut self) {
        self.scene.truncate_retirements(0);
        self.recording_retirements = true;
    }

    pub(crate) fn end_retirements(&mut self) {
        self.recording_retirements = false;
    }

    /// Handles removed via World during the current or last completed frame, in retirement order.
    /// The journal is cleared at the next frame, on reset or on snapshot restore. Standalone
    /// edits outside a frame clean up immediately without accumulating an unbounded history.
    pub fn destroyed_this_frame(&self) -> &[ObjectId] {
        self.scene.retired()
    }

    /// Destroys an object and its entire subtree, purging subsystem state before returning.
    /// Returns false if the object is already gone.
    pub fn destroy_object(&mut self, id: ObjectId) -> bool {
        self.destroy_objects(&[id])
    }

    /// Remove several subtrees in one operation. Repeated, overlapping and stale handles are
    /// harmless; returns true if at least one object was removed. Use this for staged replacement.
    pub fn destroy_objects(&mut self, mut roots: &[ObjectId]) -> bool {
        let mut changed = false;
        while !roots.is_empty() {
            changed |= self.destroy_batch(&mut roots);
        }
        changed
    }

    fn destroy_batch(&mut self, roots: &mut &[ObjectId]) -> bool {
        // Commands, direct runtime destruction and nested helpers use one path. A staged
        // replacement may already own the same name; only unlink the retiring generation.
        let mut affected_prefabs = std::collections::BTreeSet::new();
        let mut retire_node = |id, object: &Object| {
            if let Some(node) = object.node_id()
                && self.nodes.unbind(id, Some(node))
                && let Some(root) = self.prefabs.unlink(node)
            {
                affected_prefabs.insert(root);
            }
        };
        // A ribbon is its own root. Authored terrain may own a detached helper, too.
        // Flush only at an owner, not for unrelated roots in scenes with these components.
        let needs_cleanup = |id, object: &Object| object.terrain_spec.is_some() || self.trails.get(id).is_some();
        let batch = if self.particles.is_empty() && !self.audio.has_attached_sources() {
            self.scene.destroy_subtrees(roots, |_, _| (), |id, object, ()| retire_node(id, object), needs_cleanup)
        } else {
            // Capture the final pose even when a script moved and destroyed a parent this frame.
            self.scene.destroy_subtrees(
                roots,
                |scene, parent| parent.map_or(glam::Mat4::IDENTITY, |p| scene.world_matrix(p)),
                |oid, object, inherited| {
                    let pose = inherited * object.local_matrix();
                    retire_node(oid, object);
                    self.particles.remove_object(oid, pose);
                    self.audio.detach_object(oid, pose.w_axis.truncate());
                    pose
                },
                needs_cleanup,
            )
        };
        if batch.is_empty() {
            return false;
        }
        self.prefabs.compact(affected_prefabs);
        self.path_followers.retain_live(&self.scene);
        // Both sets of joint handles become invalid before another script can inspect them.
        self.physics.prune_joints(&self.scene);
        self.physics2d.prune_joints(&self.scene);
        let start = batch.start;
        for index in batch {
            // A trail ribbon may itself retire another root. It appends a different range;
            // do not hold a borrow or dispatch its cleanup a second time.
            let oid = self.scene.retired()[index];
            self.animator.remove_object(oid);
            self.sequences.remove_object(oid);
            self.destruction.remove_object(oid);
            self.nav.remove_object(oid);
            self.physics.remove_object(oid);
            self.skeletons2d.remove_object(oid);
            crate::trail::drop_runtime(self, oid);
            self.drop_terrain_component(oid);
        }
        if !self.recording_retirements {
            // Keep the last frame and any outer removal's prefix, not every out-of-frame edit.
            self.scene.truncate_retirements(start);
        }
        true
    }

    /// Adds an empty object (group / pivot) to parent other objects to.
    pub fn spawn_empty(&mut self) -> ObjectId {
        self.scene.add(Object::empty())
    }

    /// Shortcut for `assets.add_mesh`.
    pub fn add_mesh(&mut self, mesh: MeshData) -> MeshId {
        self.assets.add_mesh(mesh)
    }

    /// Changes an object's mesh (updates bounds).
    pub fn set_mesh(&mut self, id: ObjectId, mesh: MeshId) {
        let bounds = self.assets.mesh_bounds(mesh);
        if let Some(o) = self.scene.get_mut(id) {
            o.mesh = Some(mesh);
            o.local_bounds = bounds;
        }
    }

    /// Records a failed object script (called by the script host).
    pub fn report_script_failure(&mut self, failure: ScriptFailure) {
        if self.script_failures.len() < MAX_PENDING_FAILURES {
            self.script_failures.push(failure);
        }
    }

    /// Object script failures since the last call (devtools sends them to the editor).
    pub fn take_script_failures(&mut self) -> Vec<ScriptFailure> {
        std::mem::take(&mut self.script_failures)
    }

    /// Object script failures not taken yet.
    pub fn script_failures(&self) -> &[ScriptFailure] {
        &self.script_failures
    }

    /// Ask the app to close after this frame.
    pub fn quit(&mut self) {
        self.quit = true;
    }

    pub fn quit_requested(&self) -> bool {
        self.quit
    }

    /// Ask the script host to restart the game (scene cleared, `start()` runs again) at the next frame.
    pub fn request_restart(&mut self) {
        self.restart = true;
    }

    /// True once after `request_restart` (the script host consumes it).
    pub fn take_restart(&mut self) -> bool {
        std::mem::take(&mut self.restart)
    }

    /// How many times [World::reset] ran: node ids and handles taken before a change are stale (devtools drops its undo tokens).
    pub fn resets(&self) -> u64 {
        self.resets
    }

    /// The phases of the last completed frame, in the order [`crate::game::run_frame`] entered them: the executed order
    /// that [`crate::phases::frame_schedule`] declares (see [`crate::phases`]).
    pub fn phases(&self) -> &PhaseLog {
        &self.phases
    }

    /// Everything an agent can read without a window (`spark inspect`): the scene dump of [`Scene::dump_json`] plus
    /// `time`, `ui` (the named widgets of the last frame), `texts` (drawn labels), `physics` (gravity, bodies, recent collisions) and
    /// `resources` (how many meshes, textures, cubemaps and shaders are loaded).
    pub fn inspect_json(&self) -> String {
        use std::fmt::Write;
        fn esc(s: &str) -> String {
            s.chars()
                .flat_map(|c| match c {
                    '"' => vec!['\\', '"'],
                    '\\' => vec!['\\', '\\'],
                    c if (c as u32) < 0x20 => format!("\\u{:04x}", c as u32).chars().collect(),
                    c => vec![c],
                })
                .collect()
        }
        let num = |n: f32| if n.is_finite() { format!("{n:.4}") } else { "null".into() };
        let who = |id: ObjectId| match self.scene.get(id) {
            Some(o) => format!("{{\"id\":{},\"name\":\"{}\"}}", id.index(), esc(&o.name)),
            None => "null".to_string(),
        };
        let (width, height) = self.canvas.output_size();
        let mut scene = self.scene.dump_json_for_aspect(width.max(1) as f32 / height.max(1) as f32);
        scene.pop(); // the closing brace: more members follow
        let t = &self.time;
        let _ = write!(
            scene,
            ",\"time\":{{\"frame\":{},\"elapsed\":{:.4},\"scale\":{},\"fps\":{},\"fixed_dt\":{}}}",
            t.frame,
            t.elapsed,
            num(t.scale),
            num(t.fps),
            num(t.fixed_dt)
        );
        scene.push_str(",\"ui\":[");
        // Inspect runs after render; last_widgets belongs to the previous input phase.
        for (i, w) in self.ui.visible_widgets().iter().enumerate() {
            let _ = write!(
                scene,
                "{}{{\"id\":\"{}\",\"kind\":\"{}\",\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"text\":\"{}\"",
                if i > 0 { "," } else { "" },
                esc(&w.name),
                w.kind,
                num(w.rect.x),
                num(w.rect.y),
                num(w.rect.w),
                num(w.rect.h),
                esc(&w.text)
            );
            if let Some((value, min, max)) = w.range {
                let _ = write!(scene, ",\"value\":{},\"min\":{},\"max\":{}", num(value), num(min), num(max));
            }
            scene.push('}');
        }
        scene.push_str("],\"texts\":[");
        // Match test.texts(): two different HUD elements can have the same label.
        for (i, text) in self.canvas.visible_texts().iter().enumerate() {
            let _ = write!(scene, "{}\"{}\"", if i > 0 { "," } else { "" }, esc(text));
        }
        let g = self.physics.gravity;
        let bodies = self.scene.objects().filter(|(_, o)| o.body.is_some()).count();
        let _ = write!(
            scene,
            "],\"physics\":{{\"enabled\":{},\"gravity\":[{},{},{}],\"bodies\":{},\"recent_collisions\":[",
            self.physics.enabled,
            num(g.x),
            num(g.y),
            num(g.z),
            bodies
        );
        let collisions = |scene: &mut String, recent: &std::collections::VecDeque<(u64, crate::Collision)>| {
            for (i, (frame, c)) in recent.iter().enumerate() {
                let _ = write!(
                    scene,
                    "{}{{\"frame\":{},\"a\":{},\"b\":{},\"started\":{},\"sensor\":{},\"speed\":{}}}",
                    if i > 0 { "," } else { "" },
                    frame,
                    who(c.a),
                    who(c.b),
                    c.started,
                    c.sensor,
                    num(c.speed)
                );
            }
        };
        collisions(&mut scene, &self.physics.recent);
        let p = &self.physics2d;
        let bodies = self.scene.objects().filter(|(_, o)| o.body2d.is_some()).count();
        let _ = write!(
            scene,
            "]}},\"physics2d\":{{\"enabled\":{},\"gravity\":[{},{}],\"bodies\":{},\"recent_collisions\":[",
            p.enabled,
            num(p.gravity.x),
            num(p.gravity.y),
            bodies
        );
        collisions(&mut scene, &p.recent);
        let a = &self.assets;
        let _ = write!(
            scene,
            "]}},\"resources\":{{\"meshes\":{},\"textures\":{},\"cubemaps\":{},\"shaders\":{},\"mesh_bytes\":{},\"texture_bytes\":{},\"assets\":[",
            a.mesh_count(),
            a.texture_count(),
            a.cubemap_count(),
            a.shader_count(),
            a.mesh_bytes(),
            a.texture_bytes()
        );
        for (i, (path, bytes)) in a.memory_by_path().iter().enumerate() {
            let _ = write!(scene, "{}{{\"path\":\"{}\",\"bytes\":{}}}", if i > 0 { "," } else { "" }, esc(path), bytes);
        }
        scene.push_str("]}}");
        scene
    }

    /// The scene files that are loaded now.
    pub fn level(&self) -> &Level {
        &self.level
    }

    /// Remembers that the game loaded a scene file (`replace`: it took the place of what was there).
    pub fn note_scene_loaded(&mut self, path: &str, replace: bool) {
        let path = path.replace('\\', "/");
        let path = path.trim_start_matches("./").to_string();
        if replace {
            self.level.files.clear();
        }
        if !self.level.files.contains(&path) {
            self.level.files.push(path);
        }
        self.level.generation += 1;
    }

    /// The state a game starts from: clears scene, render settings, bodies, sounds and what scripts changed (time scale,
    /// mouse lock, title). Keeps input, the clock, backends, the asset root and the assets loaded from files that did
    /// not change, and the phase log of the frame that is running (see [`crate::phases`]). Used by hot reload and
    /// `restart()`, both of which run inside a script callback.
    pub fn reset(&mut self) {
        self.resets += 1;
        self.level.files.clear();
        self.level.generation += 1;
        let fresh = Time::default();
        self.time.scale = fresh.scale;
        self.time.resume_scale = fresh.resume_scale;
        self.time.fixed_dt = fresh.fixed_dt;
        self.time.max_fixed_steps = fresh.max_fixed_steps;
        self.time.max_frame_time = fresh.max_frame_time;
        self.time.fixed_accumulator = 0.0;
        self.input.lock_mouse = false;
        self.input.actions.clear();
        self.window.title = None;
        self.scene.reset();
        crate::origin::clear(self);
        self.nodes.clear();
        self.prefabs.clear();
        self.script_failures.clear();
        // The phase log is the frame's own record and is left alone: a restart or hot reload runs inside a script
        // callback, in the middle of a frame, and `run_frame` begins the next frame's log itself.
        self.physics.clear();
        self.physics.gravity = Physics::default().gravity;
        self.physics.enabled = true;
        self.physics2d.clear();
        self.physics2d.gravity = Physics2d::default().gravity;
        self.physics2d.enabled = true;
        self.audio.stop_all(0.0);
        self.audio.reset_mixer();
        self.audio.clear_cache();
        // Videos own pinned textures: free them before the asset reload, or the textures would survive it.
        crate::video::clear(self);
        self.compute.clear();
        self.assets.reload();
        self.animator.clear();
        crate::particles::clear(self);
        crate::trail::clear(self);
        self.sequences.clear();
        self.path_followers.clear();
        crate::particles2d::clear(self);
        crate::skeleton2d::clear(self);
        self.camera_rigs.clear();
        self.decals.clear();
        self.post_zones.clear();
        self.fog_zones.clear();
        self.views.clear();
        self.windows.clear();
        self.labels.clear();
        self.instances.clear();
        self.crowds.clear();
        self.garments.clear();
        self.hairs.clear();
        self.waters.clear();
        self.scenery.clear();
        self.blocks.clear();
        self.solids.clear();
        self.reflection_probes.clear();
        self.destruction.clear();
        self.terrains.clear();
        self.live_sky = None;
        self.nav.clear();
        self.render = RenderSettings::default();
        self.canvas.reset();
        self.debug = crate::debug::DebugOverlay::default();
        self.ui = crate::ui::Ui::default();
        self.locale = Default::default();
        self.subtitles = Default::default();
        self.speakers.forget();
        self.window.cursor = Cursor::Arrow;
        self.stream = crate::stream::StreamStats::default();
    }
}

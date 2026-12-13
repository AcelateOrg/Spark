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
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowSettings {
    /// Borderless fullscreen on the current monitor (F11 / Alt+Enter toggle it too).
    pub fullscreen: bool,
    /// Window title (`None` = the app's title).
    pub title: Option<String>,
    /// Minimum content size in logical pixels, or None for the platform default.
    pub min_size: Option<(u32, u32)>,
    /// One pending request for a content size in logical pixels.
    pub requested_size: Option<(u32, u32)>,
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
    pub assets: Assets,
    pub input: Input,
    pub time: Time,
    /// Per-system CPU frame timing (disabled by default; enable it with
    /// [`crate::profile::FrameProfile::set_enabled`]).
    pub profile: crate::profile::FrameProfile,
    /// Resolution, texture sampling, custom shaders and post passes.
    pub render: RenderSettings,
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
    /// Particle emitters (see [`crate::particles`]).
    pub(crate) particles: crate::particles::Particles,
    /// Ribbons behind objects, camera-facing or flat on the ground (see [`crate::trail`]).
    pub trails: crate::trail::Trails,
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
        self.assets.reload();
        self.animator.clear();
        crate::particles::clear(self);
        crate::trail::clear(self);
        self.path_followers.clear();
        crate::particles2d::clear(self);
        crate::skeleton2d::clear(self);
        self.camera_rigs.clear();
        self.decals.clear();
        self.reflection_probes.clear();
        self.destruction.clear();
        self.terrains.clear();
        self.live_sky = None;
        self.nav.clear();
        self.render = RenderSettings::default();
        self.canvas.reset();
        self.debug = crate::debug::DebugOverlay::default();
        self.ui = crate::ui::Ui::default();
        self.stream = crate::stream::StreamStats::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_handles_do_not_alias_between_worlds() {
        let mut first = World::new();
        let old = first.spawn_empty();
        let mut second = World::new();
        let new = second.spawn_empty();
        assert_ne!(old, new);
        assert!(second.scene.get(old).is_none());
        assert!(first.scene.get(new).is_none());
    }

    /// `spark inspect` reads time, widgets, physics and resources next to the scene, as valid JSON.
    #[test]
    fn inspect_json_has_time_ui_physics_and_resources() {
        let mut w = World::new();
        let a = w.spawn_empty();
        let b = w.spawn_empty();
        w.scene[a].name = "ball \"1\"".into();
        w.physics.events.push(crate::physics::Collision { a, b, started: true, sensor: false, speed: 2.5 });
        w.time.frame = 7;
        w.physics.end_frame_events(6);
        w.ui.note_widget(0, "old".into(), "button", crate::ui::Rect::new(1.0, 2.0, 3.0, 4.0), "Old screen");
        w.ui.begin(&w.canvas, &w.input);
        w.ui.note_widget(1, "save".into(), "button", crate::ui::Rect::new(1.0, 2.0, 3.0, 4.0), "Save");
        w.ui.note_widget(2, "volume".into(), "slider", crate::ui::Rect::new(5.0, 6.0, 30.0, 4.0), "Volume");
        w.ui.note_range(2, 0.75, -1.0, 1.0);
        let json: serde_json::Value = serde_json::from_str(&w.inspect_json()).expect("valid JSON");
        assert_eq!(json["objects"].as_array().unwrap().len(), 2);
        assert_eq!(json["time"]["frame"], 7);
        assert_eq!(json["ui"][0]["id"], "save");
        assert_eq!(json["ui"][0]["kind"], "button");
        assert!(json["ui"][0].get("value").is_none());
        let slider = &json["ui"][1];
        assert_eq!(slider["value"], 0.75);
        assert_eq!(slider["min"], -1.0);
        assert_eq!(slider["max"], 1.0);
        let c = &json["physics"]["recent_collisions"][0];
        assert_eq!((c["frame"].as_u64(), c["started"].as_bool()), (Some(6), Some(true)));
        assert_eq!(c["a"]["name"], "ball \"1\"");
        assert!(json["resources"]["texture_bytes"].is_number() && json["resources"]["assets"].is_array());
        assert!(json["resources"]["meshes"].is_number() && json["physics"]["gravity"][1].as_f64().unwrap() < 0.0);
        assert!(w.physics.events.is_empty());
    }

    #[test]
    fn inspect_json_reports_all_hud_text_in_draw_order() {
        let mut w = World::new();
        let label = "Score: \"12\"\nBonus";
        w.canvas.begin_frame((1280, 720));
        for text in [label, label, "Ready", label] {
            w.canvas.text(text, glam::Vec2::ZERO, &crate::TextParams::default());
        }
        let json: serde_json::Value = serde_json::from_str(&w.inspect_json()).unwrap();
        assert_eq!(json["texts"], serde_json::json!([label, label, "Ready", label]));
        assert_eq!(json["ui"], serde_json::json!([]));
        w.canvas.begin_frame((1280, 720));
        assert_eq!(w.canvas.drawn_texts(), [label, label, "Ready", label]);
        let empty: serde_json::Value = serde_json::from_str(&w.inspect_json()).unwrap();
        assert_eq!(empty["texts"], serde_json::json!([]));
    }

    #[test]
    fn inspect_json_uses_the_canvas_aspect_for_visibility() {
        use glam::{Quat, Vec3};
        let mut w = World::new();
        w.scene.camera.position = Vec3::ZERO;
        w.scene.camera.rotation = Quat::IDENTITY;
        w.scene.camera.ortho = Some(10.0);
        let id = w.spawn_empty();
        w.scene[id].transform.position = Vec3::new(7.0, 0.0, -5.0);
        w.scene[id].local_bounds = crate::mesh::Aabb { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) };
        for (width, expected) in [(1600, true), (900, false)] {
            w.canvas.set_output_size(width, 900);
            let json: serde_json::Value = serde_json::from_str(&w.inspect_json()).unwrap();
            assert_eq!(json["objects"][0]["in_view"], expected);
        }
    }

    #[test]
    fn reset_invalidates_every_previous_object_handle() {
        let mut w = World::new();
        let first = w.spawn_empty();
        let second = w.spawn_empty();
        w.destroy_object(first);
        let reused = w.spawn_empty();
        w.reset();
        let fresh = [w.spawn_empty(), w.spawn_empty(), w.spawn_empty()];
        for old in [first, second, reused] {
            assert!(!w.scene.contains(old));
        }
        assert!(fresh.iter().all(|id| w.scene.contains(*id)));
    }

    #[test]
    fn a_reset_starts_from_a_clean_state() {
        let mut w = World::new();
        w.time.scale = 0.0;
        w.time.fixed_dt = 0.1;
        w.input.lock_mouse = true;
        w.window.title = Some("Boss".into());
        w.window.fullscreen = true;
        let music = w.audio.bus("music");
        w.audio.set_bus_volume(music, 0.2, 0.0);
        w.audio.pause_bus(music, true, 0.0);
        let muffled = crate::audio::BusEffects { lowpass: 400.0, ..Default::default() };
        w.audio.set_bus_effects(music, muffled, 0.0);
        w.audio.set_master_volume(0.5);
        w.canvas.fonts.set_fallbacks(vec![crate::text::FontId(0)]);
        w.note_scene_loaded("./levels\\a.scene", true);
        w.note_scene_loaded("levels/b.scene", false);
        assert_eq!(w.level().files, ["levels/a.scene", "levels/b.scene"]);
        let g = w.level().generation;
        w.reset();
        assert_eq!((w.time.scale, w.time.fixed_dt), (1.0, Time::default().fixed_dt));
        assert!(!w.input.lock_mouse && w.window.title.is_none());
        assert!(w.window.fullscreen, "the player's choice");
        assert!(w.level().files.is_empty() && w.level().generation > g);
        assert_eq!((w.audio.bus_volume(music), w.audio.master_volume()), (1.0, 1.0));
        assert!(!w.audio.bus_paused(music) && w.audio.bus_effects(music) == Default::default());
        assert_eq!(w.audio.bus("music"), music, "the number stays");
        use crate::audio::AudioCommand as C;
        let sent = w.audio.pending();
        assert!(sent.iter().rev().any(|c| matches!(c, C::BusVolume { volume, .. } if *volume == 1.0)), "the backend is told");
        assert!(sent.iter().any(|c| matches!(c, C::MasterVolume { volume } if *volume == 1.0)));
        assert!(w.canvas.fonts.fallbacks().is_empty());
    }

    #[test]
    fn frame_retirement_keeps_reused_slots_and_rebound_names_alive() {
        use crate::game::{Game, run_frame};
        use crate::physics2d::{Body2d, Joint2d};
        use crate::{CameraNode, JointKind, ScriptComponent, Vec2};

        struct Replace(bool);
        impl Game for Replace {
            fn update(&mut self, w: &mut World, _: f32) {
                if self.0 {
                    assert!(w.destroyed_this_frame().is_empty());
                    return;
                }
                self.0 = true;
                let [parent, child, sibling, survivor] = std::array::from_fn(|_| w.spawn_empty());
                w.scene.set_parent(child, Some(parent)).unwrap();
                for id in [child, sibling, survivor] {
                    w.scene[id].body2d = Some(Body2d::default());
                    w.scene.set_script(id, Some(ScriptComponent { path: "door.luau".into(), props: Vec::new() }));
                    w.scene.set_camera_node(id, Some(CameraNode::default()));
                    w.scene.mark_script_props_changed(id);
                }
                let joint = Joint2d::at(w, child, survivor, JointKind::Fixed, Vec2::ZERO, Vec2::X).unwrap();
                let joint_id = w.physics2d_mut().add_joint(joint);
                let name = w.node_id(child).unwrap();
                w.bind_node(survivor, name.clone());
                assert!(w.destroy_objects(&[parent, child, parent, sibling]));
                assert!(!w.destroy_object(child));
                let fresh = w.spawn_empty();
                assert_eq!(fresh.index(), sibling.index());
                assert_ne!(fresh, sibling);
                assert!(w.scene.contains(fresh));
                assert_eq!(w.find_node(&name), Some(survivor));
                assert!(w.physics2d().joint(joint_id).is_none());
                assert_eq!(w.scene.camera_nodes(), [survivor]);
                assert_eq!(w.scene.scripted().iter().map(|(_, id)| *id).collect::<Vec<_>>(), [survivor]);
                assert_eq!(w.scene.take_script_props_changed(), [survivor]);
                assert_eq!(w.destroyed_this_frame(), [parent, child, sibling]);
            }
        }

        let (mut game, mut w) = (Replace(false), World::new());
        run_frame(&mut game, &mut w, 0.0);
        assert_eq!(w.destroyed_this_frame().len(), 3);
        let temporary = w.spawn_empty();
        assert!(w.destroy_object(temporary));
        assert_eq!(w.destroyed_this_frame().len(), 3, "off-frame edits must not accumulate");
        run_frame(&mut game, &mut w, 0.0);
        assert!(w.destroyed_this_frame().is_empty());
    }

    #[test]
    fn restore_keeps_retirement_active_and_helpers_retire_before_the_next_root() {
        use crate::game::{Game, run_frame};
        use crate::trail::{self, TrailSpec};

        struct Rewind;
        impl Game for Rewind {
            fn update(&mut self, w: &mut World, _: f32) {
                let snapshot = w.snapshot();
                let terrain = w.spawn_empty();
                let node = w.node_id(terrain).unwrap();
                w.apply(&crate::Command::AddComponent { node, component: "terrain".into(), value: None }).unwrap();
                assert!(w.terrain_for_object(terrain).is_some());
                let old = w.spawn_empty();
                assert!(w.destroy_object(old));
                assert_eq!(w.destroyed_this_frame(), [old]);
                // A live terrain causes restore to swap the entire scene, even mid-frame.
                w.restore(&snapshot).unwrap();
                assert!(w.destroyed_this_frame().is_empty());

                let [parent, owner, last] = std::array::from_fn(|_| w.spawn_empty());
                w.scene.set_parent(owner, Some(parent)).unwrap();
                trail::attach(w, owner, TrailSpec::default());
                trail::update(w, 1.0 / 60.0);
                w.scene[owner].transform.position = glam::Vec3::X;
                trail::update(w, 1.0 / 60.0);
                let ribbon = w.scene.iter().map(|(id, _)| id).find(|id| ![parent, owner, last].contains(id)).unwrap();

                assert!(w.destroy_objects(&[parent, last]));
                assert_eq!(w.destroyed_this_frame(), [parent, owner, ribbon, last]);
                assert!(w.scene.is_empty());
                assert_eq!(w.spawn_empty().index(), last.index());
            }
        }

        let mut w = World::new();
        run_frame(&mut Rewind, &mut w, 0.0);
        assert_eq!(w.destroyed_this_frame().len(), 4);
    }

    #[test]
    fn destroy_object_purges_subtree_side_tables() {
        let mut w = World::new();
        let parent = w.spawn_empty();
        let child = w.spawn_empty();
        w.scene.set_parent(child, Some(parent)).unwrap();
        let node_id = w.node_id(child).unwrap();
        crate::particles::attach(&mut w, child, crate::particles::ParticleSpec::default());
        crate::trail::attach(&mut w, child, crate::trail::TrailSpec::default());
        w.path_followers.add(crate::spline::PathFollow {
            object: child,
            spline: crate::spline::Spline::new(vec![crate::Vec3::ZERO, crate::Vec3::X], false, crate::spline::SplineKind::Catmull),
            speed: 1.0,
            looped: false,
            orient: false,
            distance: 0.0,
            finished: false,
        });
        assert!(w.particles.get(child).is_some());
        assert!(w.trails.get(child).is_some());
        assert_eq!(w.path_followers.len(), 1);
        assert_eq!(w.find_node(&node_id), Some(child));

        assert!(w.destroy_object(parent));
        assert!(!w.scene.contains(parent));
        assert!(!w.scene.contains(child));
        assert!(w.particles.get(child).is_none(), "child particles entry must be purged on parent destroy");
        assert!(w.trails.get(child).is_none(), "child trail entry must be purged on parent destroy");
        assert!(w.path_followers.is_empty(), "child path follower must be purged on parent destroy");
        assert_eq!(w.find_node(&node_id), None, "child node id must be purged on parent destroy");
        assert!(!w.destroy_object(parent), "destroying an already-destroyed object returns false");
    }
}

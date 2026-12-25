//! The animation preview: the clips of the selected node's model, or the clip its saved animator starts with, scrubbed
//! on a timeline. Nothing here runs a game: the panel keeps a world of its own, spawns the model into it and poses it,
//! and [`Surface`] draws that world on egui's GPU device.
//!
//! The scrub ([`sample_at`]) is the testable half: it puts one clip on the instance, seeks to a time and reads the
//! local transform of every model node, so a test asserts a pose without a window and the same time always gives the
//! same pose.
//!
//! An event track edits the model root in the active scene, never the source GLB/glTF.
//! Clip sampling, hovering, drafting and cancelling leave both files and history alone.

mod context;
mod markers;
mod probe;
mod rig;
mod studio;
mod timeline;
mod track;
mod transport;

use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use eframe::egui_wgpu;
use engine::animation::{self, AnimParams};
use engine::{MeshSource, NodeId, ObjectId, Quat, Transform, Vec3, World};

use super::Blocked;
use super::gpu::Surface;
use crate::i18n::{t, tf};
use crate::scene::AssetDrag;
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

/// One clip of a model.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
}

/// Keep placement and the selected start state in one undoable scene edit.
pub(crate) fn insert_clip(doc: &mut SceneDocument, path: &Path, clip: &Clip) -> Result<NodeId, String> {
    rig::insert(doc, path, Some(clip))
}

/// What the panel found on the selected node.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub model: PathBuf,
    pub clips: Vec<Clip>,
    /// The initial state of the node's `animator` component, when it has one.
    pub machine: Option<String>,
}

/// One node of a posed model: its name and its local transform at the scrubbed time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PosSample {
    pub object: ObjectId,
    pub transform: Transform,
}

/// A model posed at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    pub nodes: Vec<(String, PosSample)>,
}

/// Prefer the actual instance, not a random mesh under a group. The root of a
/// saved skinned character usually has *no* mesh; its body and bones are children.
fn model_asset(doc: &SceneDocument, node: &NodeId) -> Option<String> {
    if let Some(instance) = doc.world.animator.instance(doc.object(node)?)
        && let Some(path) = doc.world.assets.model_path(instance.model)
    {
        return Some(path);
    }
    match doc.mesh_source(node)? {
        MeshSource::Asset { asset, .. } | MeshSource::AssetLod { asset, .. } => is_model_file(&asset).then_some(asset),
        _ => None,
    }
}

fn is_model_file(asset: &str) -> bool {
    Path::new(asset)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["glb", "gltf", "fbx", "blend"].iter().any(|known| e.eq_ignore_ascii_case(known)))
}

/// The state the node's saved `animator` starts in: what the game would play first.
fn saved_machine(doc: &SceneDocument, node: &NodeId) -> Option<String> {
    let object = doc.object(node)?;
    let initial = doc.world.scene[object].animator.as_ref()?.initial.clone();
    // An empty `initial` means the machine has no state yet, so it plays nothing.
    (!initial.is_empty()).then_some(initial)
}

fn load(doc: &SceneDocument) -> Result<(Target, World, engine::ModelId), Blocked> {
    let node = doc.primary().ok_or(Blocked::NoSelection)?;
    let asset = model_asset(doc, node).ok_or(Blocked::NoModel)?;
    let machine = saved_machine(doc, node);
    let path = engine::vfs::jail(doc.root(), &asset).map_err(Blocked::Unreadable)?;
    if !path.is_file() {
        return Err(Blocked::Missing);
    }
    // The clips live in the model, so it is loaded the way the document loads it: in a world of its own, since a
    // preview never touches the open scene.
    let mut world = World::new();
    world.assets.root = doc.root().to_path_buf();
    world.assets.confine = true;
    world.assets.asset_memory_limit = doc.world.assets.asset_memory_limit;
    world.assets.isolate_renderer_cache();
    let id = world.assets.load_model(&asset).map_err(Blocked::Unreadable)?;
    let model = world.assets.model(id).ok_or(Blocked::Missing)?;
    let clips: Vec<Clip> = model.clips.iter().map(|clip| Clip { name: clip.name.clone(), duration: clip.duration }).collect();
    // A model without clips is still worth showing when its animator names clips it may load later.
    if clips.is_empty() && machine.is_none() {
        return Err(Blocked::NoClips);
    }
    Ok((Target { model: path, clips, machine }, world, id))
}

/// Poses the model at `time` seconds of `clip`: deterministic (the same time always gives the same pose).
pub fn sample_at(world: &mut World, root: ObjectId, clip: &str, time: f32) -> Result<Pose, Blocked> {
    let params = AnimParams { looping: false, speed: 0.0, fade: 0.0, restart: true, inertial: false };
    animation::play(world, root, clip, params).map_err(Blocked::Unreadable)?;
    // `seek` clamps to the clip duration, so a time past the end holds the last frame.
    animation::seek(world, root, time).map_err(Blocked::Unreadable)?;
    let instance = world.animator.instance(root).ok_or(Blocked::NoModel)?;
    let model = world.assets.model(instance.model).ok_or(Blocked::Missing)?;
    let nodes = model
        .nodes
        .iter()
        .zip(&instance.nodes)
        .map(|(node, &object)| (node.name.clone(), PosSample { object, transform: world.scene[object].transform }))
        .collect();
    Ok(Pose { nodes })
}

/// A camera that orbits what a preview shows: the animation preview's turntable, shared with the particle preview so
/// both panels turn and zoom the same way.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Orbit {
    center: Vec3,
    yaw: f32,
    pitch: f32,
    dist: f32,
    /// Radius of what is shown: it keeps the zoom range and the clip planes in range.
    radius: f32,
}

impl Orbit {
    /// A three-quarter view of something of this radius at this center, framed so it fits.
    pub(crate) fn framed(center: Vec3, radius: f32) -> Self {
        let radius = if radius.is_finite() && radius > 0.0 { radius } else { 1.0 };
        let center = if center.is_finite() { center } else { Vec3::ZERO };
        let mut orbit = Self { center, yaw: 0.6, pitch: -0.3, dist: 4.0, radius };
        orbit.frame();
        orbit
    }

    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }

    /// Distance that shows the whole thing in a 45 degree vertical field of view.
    fn frame(&mut self) {
        self.dist = self.radius / (45f32.to_radians() * 0.5).sin() * 1.2;
    }

    /// Turns in place: the turntable of a playing preview.
    pub(crate) fn spin(&mut self, dt: f32) {
        self.yaw += dt * 0.35;
    }

    /// Drag orbits, the wheel zooms, a double click frames. Returns whether the user moved the camera, so a turntable
    /// stops while they are looking at something of their own.
    pub(crate) fn interact(&mut self, ui: &egui::Ui, response: &egui::Response) -> bool {
        let mut moved = false;
        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            self.yaw -= delta.x * 0.01;
            self.pitch = (self.pitch - delta.y * 0.01).clamp(-1.5, 1.5);
            moved = true;
        }
        if response.hovered() {
            let wheel: f32 = ui.input(|input| input.smooth_scroll_delta.y);
            if wheel != 0.0 {
                self.dist = (self.dist * 0.9f32.powf(wheel / 40.0)).clamp(self.radius * 0.05, self.radius * 200.0);
                moved = true;
            }
        }
        if response.double_clicked() {
            self.yaw = 0.6;
            self.pitch = -0.3;
            self.frame();
            moved = true;
        }
        moved
    }

    /// Writes the camera of `world` from the orbit.
    pub(crate) fn apply(&self, world: &mut World) {
        let camera = &mut world.scene.camera;
        camera.rotation = self.rotation();
        camera.position = self.center + camera.rotation * Vec3::new(0.0, 0.0, self.dist);
        camera.fov = 45.0;
        camera.near = (self.dist * 0.01).max(0.001);
        camera.far = self.dist * 4.0 + self.radius * 4.0;
    }
}

/// Which entry of the clip combo plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// A clip of the model, by its index in [`Target::clips`].
    Clip(usize),
    /// What the node's saved animator starts with.
    Machine,
}

/// What the panel shows, by the selection it was resolved for: loading a model is not a per-frame cost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Key {
    document: PathBuf,
    node: Option<NodeId>,
    mesh_revision: u64,
    model: Option<(PathBuf, Option<std::time::SystemTime>)>,
}

impl Key {
    /// Reads the selection cheaply: the node, the model file it draws (with its date, so an edited model reloads) and
    /// the generation of its render assets (including external glTF dependencies).
    fn of(doc: &SceneDocument) -> Self {
        let Some(node) = doc.primary() else { return Self::default() };
        let model = model_asset(doc, node).map(|asset| {
            let path = doc.root().join(&asset);
            let stamp = engine::vfs::modified(&path);
            (path, stamp)
        });
        Self { document: doc.path().to_owned(), node: Some(node.clone()), mesh_revision: doc.world.assets.mesh_edits(), model }
    }
}

/// The panel's own world with the model spawned into it, or the reason there is nothing to show.
#[derive(Default)]
struct Loaded {
    /// Whether [`load`] ran for `key` already.
    resolved: bool,
    key: Key,
    blocked: Option<Blocked>,
    target: Option<std::sync::Arc<Target>>,
    world: Option<World>,
    root: Option<ObjectId>,
    stage: Option<studio::Stage>,
    /// Bind-pose bounds of the model: what the turntable frames.
    center: Vec3,
    radius: f32,
}

impl Loaded {
    fn is_current(&self, doc: &SceneDocument) -> bool {
        self.resolved && self.key == Key::of(doc)
    }

    /// Resolves the selection again and spawns the model into a fresh world.
    fn refresh(&mut self, doc: &SceneDocument) {
        self.resolved = true;
        self.key = Key::of(doc);
        self.blocked = None;
        self.target = None;
        self.world = None;
        self.root = None;
        self.stage = None;
        let (target, mut world, id) = match load(doc) {
            Ok(loaded) => loaded,
            Err(blocked) => {
                self.blocked = Some(blocked);
                return;
            }
        };
        let bounds = world.assets.model(id).map(|model| model.bounds).unwrap_or_default();
        let Some(root) = animation::spawn_model(&mut world, id, None) else {
            self.blocked = Some(Blocked::NoModel);
            return;
        };
        self.center = bounds.center();
        self.radius = (bounds.size().length() * 0.5).max(0.1);
        let stage = match studio::Stage::new(&mut world, root, bounds, self.radius) {
            Ok(stage) => stage,
            Err(e) => {
                self.blocked = Some(Blocked::Unreadable(e));
                return;
            }
        };
        self.stage = Some(stage);
        self.root = Some(root);
        self.world = Some(world);
        self.target = Some(std::sync::Arc::new(target));
    }
}

/// The animation preview panel.
pub struct AnimationPreview {
    surface: Surface,
    loaded: Loaded,
    probe: Option<probe::Runner>,
    choice: Choice,
    track: track::Track,
    studio: studio::Studio,
    grid: timeline::Grid,
    last_event: Option<String>,
    presented: Option<String>,
    revision: Option<(u64, Option<engine::file_tx::Revision>)>,
    scene_dirty: bool,
    playing: bool,
    turntable: bool,
    /// Playback speed multiplier (0 freezes the pose, as in the game).
    speed: f32,
    /// Where the scrub is, in seconds into the chosen clip.
    time: f32,
    orbit: Orbit,
    last_frame: Instant,
}

impl Default for AnimationPreview {
    fn default() -> Self {
        // No GPU until the workspace hands one over: a preview never opens a window of its own.
        Self {
            surface: Surface::default(),
            loaded: Loaded::default(),
            probe: None,
            choice: Choice::Clip(0),
            track: track::Track::default(),
            studio: studio::Studio::default(),
            grid: timeline::Grid::default(),
            last_event: None,
            presented: None,
            revision: None,
            scene_dirty: false,
            playing: false,
            turntable: false,
            speed: 1.0,
            time: 0.0,
            orbit: Orbit::framed(Vec3::ZERO, 1.0),
            last_frame: Instant::now(),
        }
    }
}

impl AnimationPreview {
    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        self.surface.set_gpu(gpu);
    }

    pub(crate) fn editing_event(&self) -> bool {
        self.track.editing()
    }

    /// The ruler accepts frame keys but is not a text field. Leave undo and
    /// save with the scene while it has focus, never while typing a marker name.
    pub(crate) fn owns_keyboard(&self, ctx: &egui::Context) -> bool {
        self.track.focus.is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    /// Plays the clip from where the scrub left it, at the panel's speed: play and pause do not jump.
    fn start(&mut self, doc: &SceneDocument, clip: &Clip) -> Result<(), String> {
        let (Some(world), Some(root)) = (&mut self.loaded.world, self.loaded.root) else { return Err(Blocked::NoModel.text()) };
        markers::bind(world, root, &clip.name, markers::machine(doc))?;
        let range = self.track.window.range.unwrap_or(timeline::Span { start: 0.0, end: clip.duration });
        if !range.contains(self.time) || self.time >= range.end {
            self.time = range.start;
        }
        let params = AnimParams {
            looping: self.grid.looping && self.track.window.range.is_none(),
            speed: 1.0,
            fade: 0.0,
            restart: false,
            inertial: false,
        };
        animation::play(world, root, &clip.name, params)?;
        animation::seek(world, root, self.time)?;
        // Scale the delta once, before splitting it at a preview range boundary.
        animation::set_speed(world, root, 1.0);
        self.playing = true;
        self.last_event = None;
        Ok(())
    }

    fn seek(&mut self, clip: &Clip, events: &mut Vec<SceneEvent>) {
        self.playing = false;
        self.last_event = None;
        if let (Some(world), Some(root)) = (&mut self.loaded.world, self.loaded.root)
            && let Err(error) = sample_at(world, root, &clip.name, self.time)
        {
            let reason = error.text();
            log::debug!("animation seek [{}] at {:.3}s: {reason}", error.code(), self.time);
            events.push(SceneEvent::Error(reason));
        }
    }

    /// A preview range is local, never saved to the runtime clip. Let the engine
    /// cross its real markers up to the out-point; a seek doesn't emit events.
    fn advance(&mut self, dt: f32) -> Result<(), String> {
        if let (Some(world), Some(root)) = (&mut self.loaded.world, self.loaded.root) {
            let delta = dt * self.speed;
            if let Some(span) = self.track.window.range {
                let left = (span.end - self.time).max(0.0);
                if delta < left {
                    animation::update(world, delta);
                } else {
                    if left > 0.0 {
                        animation::update(world, left);
                    }
                    if self.grid.looping {
                        let rest = delta - left;
                        // The preview reports the most recent event, never runs gameplay
                        // callbacks. A tiny loop may wrap hundreds of times in one frame:
                        // one complete pass and the tail produce the same pose and badge.
                        if rest >= span.size() {
                            animation::seek(world, root, span.start)?;
                            animation::update(world, span.size());
                        }
                        animation::seek(world, root, span.start)?;
                        let tail = rest.rem_euclid(span.size());
                        if tail > 0.0 {
                            animation::update(world, tail);
                        }
                    } else {
                        animation::seek(world, root, span.end)?;
                        self.playing = false;
                    }
                }
            } else {
                animation::update(world, delta);
                if !self.grid.looping && !animation::is_playing(world, root, None) {
                    self.playing = false;
                }
            }
            self.time = animation::time(world, root);
            if let Some(event) = world.animator.take_events().last() {
                self.last_event = Some(format!("{} · {:.3} {}", event.name, event.time, t("anim_track.seconds")));
            }
        }
        Ok(())
    }

    fn sync_selection(&mut self, doc: &SceneDocument) {
        // Never carry preview parameters over to another root or a changed graph.
        let refresh = !self.loaded.is_current(doc)
            || self.probe.is_some() && (doc.selection().len() != 1 || self.revision.is_none_or(|(revision, _)| revision != doc.revision()));
        let generation = (doc.revision(), doc.disk_revision());
        // Ctrl+S can save the already accepted commands underneath an open
        // draft. No scene revision moved. A reload, undo or model change still
        // invalidates its old event index, even with an identical clip name.
        let saved = self.scene_dirty && !doc.is_dirty() && self.revision.is_some_and(|(rev, _)| rev == generation.0);
        if refresh || (self.revision != Some(generation) && !saved) {
            if refresh {
                self.track = track::Track::default();
            } else {
                self.track.draft = None;
                self.track.selected = None;
                self.track.window.anchor = None;
            }
            self.playing = false;
            self.last_event = None;
        }
        self.revision = Some(generation);
        self.scene_dirty = doc.is_dirty();
        if refresh {
            self.probe = None;
            self.loaded.refresh(doc);
            self.presented = None;
            self.time = 0.0;
            self.choice = if self.loaded.target.as_ref().is_some_and(|target| target.machine.is_some())
                && markers::machine(doc).and_then(markers::initial).is_some()
            {
                Choice::Machine
            } else {
                Choice::Clip(0)
            };
            self.orbit = Orbit::framed(self.loaded.center, self.loaded.radius);
            self.studio.fit = true;
        }
    }

    pub(crate) fn preview_model(&mut self, doc: &mut SceneDocument, path: &std::path::Path) {
        match rig::insert(doc, path, None) {
            Ok(node) => {
                doc.select(node);
                self.prepare_shot(doc, false);
            }
            Err(error) => log::warn!("{error}"),
        }
    }

    /// Same model, authored events and pose sampler as the interactive tab. A camera
    /// turn is useful for source rigs authored facing -Z rather than +Z.
    pub(crate) fn prepare_shot(&mut self, doc: &SceneDocument, reverse: bool) {
        self.sync_selection(doc);
        let Some(target) = self.loaded.target.clone() else { return };
        let Some(machine) = markers::machine(doc) else { return };
        let first = markers::initial(machine);
        let Some(clip) = target.clips.iter().find(|c| Some(c.name.as_str()) == first) else { return };
        if !markers::unambiguous(&target, clip) {
            return;
        }
        self.choice = Choice::Machine;
        self.playing = false;
        self.orbit = Orbit::framed(self.loaded.center, self.loaded.radius);
        self.studio.fit = true;
        if reverse {
            self.orbit.yaw += std::f32::consts::PI;
        }
        if let Some((index, marker)) = machine.events.iter().enumerate().find(|(_, m)| m.clip == clip.name)
            && (0.0..=clip.duration).contains(&marker.time)
            && let (Some(world), Some(root)) = (&mut self.loaded.world, self.loaded.root)
            && sample_at(world, root, &clip.name, marker.time).is_ok()
        {
            self.presented = Some(clip.name.clone());
            self.time = marker.time;
            self.track.select(index);
            self.load_motion(clip);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: Option<&mut SceneDocument>, events: &mut Vec<SceneEvent>, inspector: bool) {
        let Some(doc) = doc else {
            self.loaded = Loaded::default();
            self.probe = None;
            self.track = track::Track::default();
            ui.label(Blocked::NoScene.text());
            return;
        };
        // Dragging a model is explicit placement, not automatic insertion on selection.
        if ui.is_enabled()
            && !self.track.editing()
            && doc.edits_environment()
            && egui::DragAndDrop::has_payload_of_type::<AssetDrag>(ui.ctx())
            && ui.rect_contains_pointer(ui.max_rect())
        {
            let rect = ui.available_rect_before_wrap().shrink(4.0);
            ui.allocate_rect(rect, egui::Sense::hover());
            ui.painter().rect_filled(rect, theme::RADIUS, theme::SELECT);
            ui.painter().rect_stroke(rect, theme::RADIUS, (1.5, theme::ACCENT), egui::StrokeKind::Inside);
            ui.put(rect.shrink(8.0), egui::Label::new(t("anim_track.drop_hint")).wrap());
            // The drop zone first appears when a drag enters: the user may release
            // in that same frame, before egui has registered its previous-frame hit box.
            if ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
                && let Some(asset) = egui::DragAndDrop::take_payload::<AssetDrag>(ui.ctx())
            {
                match rig::insert(doc, &asset.0, None) {
                    Ok(_) => ui.ctx().request_repaint(),
                    Err(error) => events.push(SceneEvent::Error(error)),
                }
            }
            return;
        }
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(0.0, 0.1);
        self.last_frame = now;
        self.sync_selection(doc);
        if let Some(blocked) = &self.loaded.blocked {
            egui::ScrollArea::vertical().show(ui, |ui| {
                theme::panel_header(ui, icon::ANIMATOR, t("anim_track.title"), "GLB / glTF", theme::ASSISTANT);
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.18).clamp(10., 88.));
                    theme::symbol_label(ui, icon::ANIMATOR, 34., theme::ASSISTANT);
                    ui.add_space(5.);
                    if matches!(blocked, Blocked::NoSelection) {
                        ui.label(egui::RichText::new(t("sections.anim_pick")).size(16.).strong());
                    } else {
                        ui.label(egui::RichText::new(blocked.text()).color(theme::TEXT_DIM));
                    }
                    if doc.edits_environment() {
                        ui.weak(t("anim_track.drop_hint"));
                    }
                    ui.add_space(8.);
                    Self::select_root(ui, doc);
                    if doc.edits_environment()
                        && ui.add(theme::primary_button(format!("{}  {}", icon::PLUS, t("studio.add_rig")))).clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_directory(doc.root())
                            .add_filter("glTF, FBX, Blender", &["glb", "gltf", "fbx", "blend"])
                            .pick_file()
                    {
                        match rig::insert(doc, &path, None) {
                            Ok(_) => ui.ctx().request_repaint(),
                            Err(error) => events.push(SceneEvent::Error(error)),
                        }
                    }
                    if matches!(blocked, Blocked::NoModel)
                        && doc.selection().len() == 1
                        && markers::machine(doc).is_none()
                        && doc.primary().and_then(|node| doc.object(node)).is_some_and(|id| !doc.world.scene[id].child_ids().is_empty())
                        && ui.button(t("anim_track.attach")).on_hover_text(t("anim_track.attach_hint")).clicked()
                        && let Err(error) = rig::attach(doc)
                    {
                        events.push(SceneEvent::Error(error));
                    }
                    if doc.edits_environment() {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(format!("{}   Ctrl+Shift+E", t("anim_track.open_project")))
                                .size(12.)
                                .color(theme::TEXT_DIM),
                        );
                    }
                });
            });
            return;
        }
        let Some(target) = self.loaded.target.clone() else { return };
        let min = egui::vec2(318.0, if inspector { 216.0 } else { 248.0 });
        let size = ui.available_size();
        let mut show = |ui: &mut egui::Ui| {
            ui.set_width(size.x.max(min.x));
            self.panel(ui, doc, &target, events, (size.y.max(min.y), dt), inspector);
        };
        if size.x < min.x || size.y < min.y {
            egui::ScrollArea::both().id_salt("short-track").auto_shrink([false, false]).show(ui, show);
        } else {
            show(ui);
        }
    }

    fn select_root(ui: &mut egui::Ui, doc: &mut SceneDocument) {
        if let Some(parent) = rig::root_above(doc) {
            let go = tf("anim_track.go_root", &[("name", &doc.display_name(&parent))]);
            if ui.button(go).clicked() {
                doc.select(parent);
            }
        }
    }

    fn active<'a>(&self, doc: &SceneDocument, target: &'a Target) -> Option<&'a Clip> {
        match self.choice {
            Choice::Clip(index) => target.clips.get(index),
            Choice::Machine => {
                let name = markers::machine(doc).and_then(markers::initial)?;
                target.clips.iter().find(|c| c.name == name)
            }
        }
    }

    fn load_motion(&mut self, clip: &Clip) {
        self.track.motion = self.loaded.world.as_ref().and_then(|world| {
            let instance = world.animator.instance(self.loaded.root?)?;
            let model = world.assets.model(instance.model)?;
            timeline::Motion::read(model, &clip.name)
        });
    }

    fn prepare_clip(&mut self, clip: &Clip, events: &mut Vec<SceneEvent>) {
        if self.presented.as_ref() != Some(&clip.name) {
            self.track = track::Track::default();
            self.presented = Some(clip.name.clone());
            self.time = 0.0;
            self.load_motion(clip);
            self.seek(clip, events);
        }
    }

    fn finish_edit(&mut self, before: f32, doc: &SceneDocument, clip: &Clip, events: &mut Vec<SceneEvent>) {
        if self.time != before {
            self.track.window.reveal(clip.duration, self.time);
            self.seek(clip, events);
        }
        let generation = (doc.revision(), doc.disk_revision());
        if self.track.editing() || self.revision != Some(generation) {
            self.playing = false;
            self.last_event = None;
        }
        // A successful Inspector apply and the canvas may run in either order.
        // Preserve the newly selected event; external changes are handled in sync_selection.
        self.revision = Some(generation);
        self.scene_dirty = doc.is_dirty();
    }

    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        target: &Target,
        events: &mut Vec<SceneEvent>,
        frame: (f32, f32),
        inspector: bool,
    ) {
        let (height, dt) = frame;
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
        ui.spacing_mut().interact_size.y = 26.0;
        if self.probe.is_some() {
            self.probe_panel(ui, doc, events, frame, inspector);
            return;
        }
        let top = ui.cursor().min.y;
        if self.header(ui, target, doc) {
            if let Err(error) = self.start_probe(doc) {
                events.push(SceneEvent::Error(error));
            }
            ui.ctx().request_repaint();
            return;
        }
        let Some(clip) = self.active(doc, target) else {
            self.playing = false;
            ui.weak(t("anim_track.no_single"));
            return;
        };
        if !markers::unambiguous(target, clip) {
            self.playing = false;
            ui.weak(t("anim_track.bad_clip"));
            return;
        }
        self.prepare_clip(clip, events);
        let rows = self.grid.rows(height).min(height - if inspector { 123.0 } else { 153.0 });
        let used = ui.cursor().min.y - top;
        let free = height - used - rows - 44.0 - if inspector { 0.0 } else { 30.0 };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), free.max(48.0)), egui::Sense::click_and_drag());
        self.grid.grip(ui, height);
        let before = self.time;
        let mode = (self.grid.looping, self.track.window.range);
        let mut toggle = self.transport(ui, doc, clip, events);
        if let Err(e) = self.track.ui(ui, doc, clip, &mut self.time, self.grid, rows) {
            events.push(SceneEvent::Error(e));
        }
        if let Some(draft) = &mut self.track.draft {
            draft.time = self.time;
        } else if ui.is_enabled() && self.owns_keyboard(ui.ctx()) && !egui::Popup::is_any_open(ui.ctx()) {
            toggle |= ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space));
        }
        if !inspector {
            self.inline(ui, doc, target, clip, events);
        }
        self.finish_edit(before, doc, clip, events);
        if toggle && self.playing {
            self.playing = false;
        } else if (toggle || (self.playing && mode != (self.grid.looping, self.track.window.range)))
            && let Err(e) = self.start(doc, clip)
        {
            self.playing = false;
            events.push(SceneEvent::Error(e));
        }
        let moved = self.orbit.interact(ui, &response);
        if self.playing && self.speed > 0.0 {
            if let Err(e) = self.advance(dt) {
                self.playing = false;
                events.push(SceneEvent::Error(e));
            }
            self.track.window.reveal(clip.duration, self.time);
            if self.turntable && !moved {
                self.orbit.spin(dt);
            }
            ui.ctx().request_repaint();
        }
        self.draw_stage(ui, rect, &response);
    }

    fn draw_stage(&mut self, ui: &mut egui::Ui, rect: egui::Rect, response: &egui::Response) {
        if (std::mem::take(&mut self.studio.fit) || response.double_clicked())
            && let Some(stage) = &self.loaded.stage
        {
            stage.fit(&mut self.orbit, rect.aspect_ratio());
        }
        if self.surface.has_gpu() {
            if let (Some(world), Some(stage)) = (&mut self.loaded.world, &self.loaded.stage) {
                self.orbit.apply(world);
                stage.light(world, &self.orbit, &self.studio);
                if self.surface.draw(ui, rect, world).is_none() {
                    stage.overlay(ui, rect, world, &self.studio);
                }
            }
        } else {
            // Do not change the layout cursor after placing the time ruler.
            ui.painter_at(rect).text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                Blocked::NoGpu.text(),
                egui::FontId::proportional(12.0),
                theme::TEXT_DIM,
            );
        }
        if let Some(event) = &self.last_event {
            let at = rect.left_top() + egui::vec2(6.0, 6.0);
            let area = egui::Rect::from_min_max(at, egui::pos2(rect.right() - 6.0, at.y + 24.0));
            let p = ui.painter_at(area);
            let text = p.layout_no_wrap(event.clone(), egui::FontId::proportional(12.0), theme::TEXT);
            let badge = egui::Rect::from_min_size(at, egui::vec2(text.size().x + 32.0, 24.0));
            p.rect_filled(badge, theme::RADIUS, theme::PANEL);
            theme::symbol(&p, badge.left_center() + egui::vec2(12.0, 0.0), icon::MARKER, 15.0, theme::ACCENT);
            p.galley(at + egui::vec2(23.0, 4.0), text, theme::TEXT);
        }
    }
}

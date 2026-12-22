//! The particle preview: the `particles` component of the selected node, played without running the game.
//!
//! Two halves, both of them testable without a window: [`simulate`] steps an emitter in a world of its own and
//! reads where its particles are, and the panel runs the same emitter in a world it draws. The emitters are seeded, so
//! a spec always makes the same particles, and the preview can be trusted to show the emitter the scene saves.
//!
//! Playing, stepping and bursting are private to the panel. Assigning a sprite is a document command.

use std::time::Instant;

use eframe::egui::{self, RichText};
use eframe::egui_wgpu;
use engine::particles::{self, EmitShape, ParticleSpec};
use engine::{CubemapId, ObjectId, TextureId, Vec3, World};
use spark_reflect::Value;

use super::Blocked;
use super::anim::Orbit;
use super::gpu::Surface;
use crate::i18n::t;
use crate::scene::document::SceneDocument;
use crate::scene::inspector::{self, material::Files};
use crate::scene::{AssetDrag, SceneEvent};
use crate::theme::{self, icon};

/// Steps per simulated second: the fixed step that keeps a rerun of [`simulate`] identical.
const STEPS_PER_SECOND: f32 = 60.0;
const STEP: f32 = 1.0 / STEPS_PER_SECOND;

/// The emitter after `seconds` of simulation, and where its particles are.
#[derive(Clone, Debug, PartialEq)]
pub struct Simulation {
    pub alive: usize,
    /// Where the live particles are, in the emitter's space (its object sits at the origin, unrotated).
    pub positions: Vec<[f32; 3]>,
    pub elapsed: f32,
}

/// Resolves the selected node's `particles` component.
pub fn resolve(doc: &SceneDocument) -> Result<ParticleSpec, Blocked> {
    let node = doc.primary().ok_or(Blocked::NoSelection)?;
    let object = doc.object(node).ok_or(Blocked::NoParticles)?;
    doc.world.scene[object].emitter.clone().ok_or(Blocked::NoParticles)
}

/// Plays the emitter of `spec` for `seconds` in a world of its own, in fixed 1/60 s steps: the same spec
/// always makes the same particles, however often it is simulated.
pub fn simulate(spec: ParticleSpec, seconds: f32) -> Simulation {
    let steps = (seconds.max(0.0) * STEPS_PER_SECOND).round() as usize;
    let mut world = World::new();
    let owner = world.spawn_empty();
    // The spec's texture is an id in another world's asset table, which means nothing here.
    particles::attach(&mut world, owner, ParticleSpec { texture: None, ..spec });
    for _ in 0..steps {
        particles::update(&mut world, STEP);
    }
    let alive = world.particles().get(owner).map_or(0, |emitter| emitter.count());
    Simulation { alive, positions: quads(&world, alive), elapsed: steps as f32 / STEPS_PER_SECOND }
}

/// The center of each particle quad the emitter drew. The live particles are the engine's own business; the mesh of
/// camera-facing quads is what it publishes for them, one quad per particle around the particle's place.
fn quads(world: &World, alive: usize) -> Vec<[f32; 3]> {
    let Some(mesh) = world.scene.iter().find(|(_, object)| object.is_transient()).and_then(|(_, object)| object.mesh) else {
        return Vec::new();
    };
    let Some(mesh) = world.assets.mesh(mesh) else { return Vec::new() };
    mesh.vertices
        .as_chunks::<4>()
        .0
        .iter()
        .take(alive)
        .map(|quad| {
            let mut center = [0.0f32; 3];
            for vertex in quad {
                for (axis, value) in vertex.position.iter().enumerate() {
                    center[axis] += value * 0.25;
                }
            }
            center
        })
        .collect()
}

/// How far from the emitter its particles can drift: the radius the camera frames.
fn reach(spec: &ParticleSpec) -> f32 {
    let speed = spec.speed[0].abs().max(spec.speed[1].abs());
    let extent = match spec.shape {
        EmitShape::Point => 0.0,
        EmitShape::Sphere { radius } => radius.abs(),
        EmitShape::Box { size } => size.length() * 0.5,
    };
    let life = spec.life[0].max(spec.life[1]).max(0.01);
    let size = spec.size[0].abs().max(spec.size[1].abs());
    (extent + speed * life + spec.gravity.length() * life * life * 0.5 + size).max(0.5)
}

/// Slot numbers can be reused across documents and hot-reloads. Only a
/// change of upload identity should copy a texture, not an edit to the rate.
#[derive(Clone, Copy, PartialEq, Eq)]
struct AssetsKey {
    generation: u64,
    sprite: Option<u64>,
    sky: Option<u64>,
}

impl AssetsKey {
    fn of(doc: &SceneDocument, spec: ParticleSpec) -> Self {
        let assets = &doc.world.assets;
        Self {
            generation: assets.generation(),
            sprite: spec.texture.map(|id| assets.texture_uid(id)),
            sky: doc.world.scene.sky.and_then(|sky| sky.cubemap).map(|id| assets.cubemap_uid(id)),
        }
    }
}

/// Only the backdrop changes. In particular it is not part of AssetsKey:
/// comparing contrast while paused must keep the same seed, frame and orbit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Backdrop {
    Scene,
    Dark,
    Light,
}

struct Stage {
    key: AssetsKey,
    world: World,
    owner: ObjectId,
    sprite: Option<TextureId>,
    sky: Option<CubemapId>,
}

impl Stage {
    fn new(doc: &SceneDocument, spec: ParticleSpec, key: AssetsKey) -> Result<Self, String> {
        let from = &doc.world.assets;
        let mut world = World::new();
        world.assets.root = doc.root().to_path_buf();
        world.assets.confine = true;
        world.assets.asset_memory_limit = from.asset_memory_limit;
        world.assets.isolate_renderer_cache();
        let sprite = spec.texture.map(|id| super::copy_texture(from, &mut world.assets, id, false)).transpose()?;
        let sky = super::copy_cubemap(from, &mut world.assets, doc.world.scene.sky.and_then(|sky| sky.cubemap))?;
        let owner = world.spawn_empty();
        Ok(Self { key, world, owner, sprite, sky })
    }

    fn set_environment(&mut self, doc: &SceneDocument, backdrop: Backdrop) {
        let mut environment = super::environment(doc);
        match backdrop {
            Backdrop::Scene => {
                if let Some(sky) = &mut environment.sky {
                    sky.cubemap = self.sky;
                }
            }
            Backdrop::Dark | Backdrop::Light => {
                environment.sky = None;
                environment.fog = None;
                environment.background = engine::Color::hex(if backdrop == Backdrop::Dark { 0x15191f } else { 0xe7ebef });
            }
        }
        environment.apply_to(&mut self.world.scene);
    }
}

/// The particle preview panel.
pub struct ParticlePreview {
    surface: Surface,
    stage: Option<Stage>,
    target: Option<ObjectId>,
    /// The original component, with the document's texture id, not the preview's.
    spec: Option<ParticleSpec>,
    playing: bool,
    elapsed: f32,
    remainder: f32,
    burst_count: usize,
    backdrop: Backdrop,
    files: Files,
    /// Cached one-second estimate for a headless editor.
    offline: Option<(ParticleSpec, Simulation)>,
    orbit: Orbit,
    last_frame: Instant,
}

impl Default for ParticlePreview {
    fn default() -> Self {
        Self {
            surface: Surface::default(),
            stage: None,
            target: None,
            spec: None,
            playing: false,
            elapsed: 0.0,
            remainder: 0.0,
            burst_count: 32,
            backdrop: Backdrop::Dark,
            files: Files::default(),
            offline: None,
            orbit: Orbit::framed(Vec3::ZERO, 1.0),
            last_frame: Instant::now(),
        }
    }
}

impl ParticlePreview {
    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        self.surface.set_gpu(gpu);
    }

    /// Re-use the local image and mesh allocations when restarting the seed.
    fn restart(&mut self) {
        let (Some(stage), Some(spec)) = (&mut self.stage, self.spec.clone()) else { return };
        self.orbit.apply(&mut stage.world);
        particles::attach(&mut stage.world, stage.owner, ParticleSpec { texture: stage.sprite, ..spec });
        self.elapsed = 0.0;
        self.remainder = 0.0;
        self.playing = self.surface.has_gpu();
        self.last_frame = Instant::now();
    }

    fn clear(&mut self) {
        self.stage = None;
        self.target = None;
        self.spec = None;
        self.files = Files::default();
        self.offline = None;
        self.elapsed = 0.0;
        self.remainder = 0.0;
        self.playing = false;
    }

    fn follow(&mut self, spec: ParticleSpec, doc: &SceneDocument) -> Result<(), String> {
        let key = AssetsKey::of(doc, spec.clone());
        let target = doc.primary().and_then(|node| doc.object(node));
        let refresh = self.stage.as_ref().is_none_or(|s| s.key != key);
        if refresh {
            self.stage = None;
            self.stage = Some(Stage::new(doc, spec.clone(), key)?);
        }
        if let Some(stage) = &mut self.stage {
            stage.set_environment(doc, self.backdrop);
        }
        if refresh || self.target != target || self.spec.as_ref() != Some(&spec) {
            self.target = target;
            self.spec = Some(spec.clone());
            self.orbit = Orbit::framed(Vec3::ZERO, reach(&spec));
            self.restart();
        }
        Ok(())
    }

    fn emitter(&self) -> Option<&particles::Emitter> {
        let stage = self.stage.as_ref()?;
        stage.world.particles().get(stage.owner)
    }

    fn alive(&self) -> usize {
        self.emitter().map_or(0, particles::Emitter::count)
    }

    /// A zero-delta update rebuilds the billboard mesh after a burst or orbit
    /// without ageing any particles while paused.
    fn update(&mut self, dt: f32) {
        if let Some(stage) = &mut self.stage {
            self.orbit.apply(&mut stage.world);
            particles::update(&mut stage.world, dt);
            self.elapsed += dt;
        }
    }

    fn burst(&mut self) {
        if let Some(stage) = &mut self.stage
            && particles::burst(&mut stage.world, stage.owner, self.burst_count)
        {
            self.update(0.0);
            self.last_frame = Instant::now();
        }
    }

    fn step(&mut self) {
        self.playing = false;
        self.remainder = 0.0;
        self.update(STEP);
    }

    /// Fixed steps keep a seeded preview independent of the UI frame rate.
    /// No perpetual repaints for a manual burst or an expired emitter.
    fn tick(&mut self, dt: f32) -> bool {
        let active = self.emitter().is_some_and(|e| e.count() > 0 || (e.emitting && e.spec.rate > 0.0));
        if !self.playing || !active {
            return false;
        }
        self.remainder += dt.min(0.1);
        while self.remainder >= STEP {
            self.update(STEP);
            self.remainder -= STEP;
        }
        true
    }

    /// Capture the same interactive burst 18 frames in. No script runs and
    /// the editor selection never receives a live emitter or transient mesh.
    pub(crate) fn prepare_shot(&mut self, doc: &SceneDocument) {
        let Ok(spec) = resolve(doc) else { return };
        if self.follow(spec.clone(), doc).is_ok() {
            self.restart();
            self.burst();
            for _ in 0..18 {
                self.step();
            }
        }
    }

    fn background_options(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 3.;
        ui.small(t("vfx_slice.background"));
        for (value, label) in
            [(Backdrop::Scene, t("vfx_slice.scene")), (Backdrop::Dark, t("vfx_slice.dark")), (Backdrop::Light, t("vfx_slice.light"))]
        {
            ui.selectable_value(&mut self.backdrop, value, label).on_hover_text(t("vfx_slice.background_hint"));
        }
    }
    fn transport(&mut self, ui: &mut egui::Ui, spec: ParticleSpec) {
        let limit = (spec.max as usize).clamp(1, particles::MAX_PARTICLES);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let (glyph, tip) = if self.playing { (icon::PAUSE, t("preview.pause")) } else { (icon::RUN, t("preview.play_emitter")) };
            if theme::icon_button(ui, glyph, false, tip).clicked() {
                self.playing = !self.playing;
                self.last_frame = Instant::now();
            }
            if theme::icon_button(ui, icon::STEP, false, t("vfx_slice.step")).clicked() {
                self.step();
            }
            if theme::icon_button(ui, icon::RESTART, false, t("preview.restart")).clicked() {
                self.restart();
            }
            if theme::icon_button(ui, icon::CAMERA_RESET, false, t("preview.frame")).clicked() {
                self.orbit = Orbit::framed(Vec3::ZERO, reach(&spec));
                self.update(0.0);
            }
            ui.separator();
            if ui.available_width() > 332. {
                ui.small(t("sections.burst_size"));
            }
            ui.add(egui::DragValue::new(&mut self.burst_count).range(1..=limit)).on_hover_text(t("vfx_slice.count"));
            ui.add_enabled_ui(self.alive() < limit, |ui| {
                if theme::command_button(ui, icon::PARTICLES, t("vfx_slice.burst"), false, t("vfx_slice.burst_hint")).clicked() {
                    self.burst();
                }
            });
        });
    }

    fn counters(&self, ui: &mut egui::Ui, spec: ParticleSpec) {
        let limit = (spec.max as usize).clamp(1, particles::MAX_PARTICLES);
        let alive = self.alive();
        ui.horizontal_wrapped(|ui| {
            theme::readout(ui, t("preview.alive"), format!("{alive} / {limit}"), theme::TEXT);
            if ui.available_width() > 385. {
                let w = (ui.available_width() - 315.).clamp(60., 220.);
                let (bar, response) = ui.allocate_exact_size(egui::vec2(w, 6.), egui::Sense::hover());
                response.on_hover_text(format!("{:.1} %", 100. * alive as f32 / limit as f32));
                ui.painter().rect_filled(bar, 1., theme::RAISED);
                let mut fill = bar;
                fill.max.x = bar.left() + bar.width() * (alive as f32 / limit as f32).min(1.);
                ui.painter().rect_filled(fill, 1., if alive >= limit { theme::WARN } else { theme::OK });
            }
            ui.separator();
            theme::readout(ui, t("preview.elapsed"), format!("{:.2} {}", self.elapsed, t("anim_track.seconds")), theme::TEXT);
            ui.separator();
            theme::readout(ui, t("preview.emit_rate"), format!("{:.1} /{}", spec.rate, t("anim_track.seconds")), theme::TEXT);
        });
    }

    /// One edit on one node through the same command path as the Inspector.
    /// A preview burst must never be serialized into this command.
    fn assign_sprite(doc: &mut SceneDocument, file: Option<&str>) -> Result<(), String> {
        let [node] = doc.selection() else { return Err(t("vfx_slice.single").to_owned()) };
        let node = node.clone();
        let spec = resolve(doc).map_err(|why| why.text())?;
        let value = match file {
            Some(path) => {
                let file = inspector::checked_file(doc.root(), path, engine::ImageData::SOURCE_EXTENSIONS)
                    .ok_or_else(|| t("inspect_ui.bad_asset").to_owned())?;
                if doc.world.emitter_asset(&spec, "texture").as_deref() == Some(file.as_str()) {
                    return Ok(());
                }
                Value::Asset(file)
            }
            None if spec.texture.is_none() => return Ok(()),
            None => Value::None,
        };
        doc.set_property(&[node], "particles.texture", value, false)
    }

    fn sprite_row(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, spec: ParticleSpec, events: &mut Vec<SceneEvent>) {
        if doc.selection().len() != 1 {
            self.files = Files::default();
            ui.weak(t("vfx_slice.single"));
            return;
        }
        let mut pick = None;
        let mut clear = false;
        let mut browsing = false;
        let row = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.menu_button(format!("{}  {}", icon::IMAGE, t("vfx_slice.sprite")), |ui| {
                browsing = true;
                pick = self.files.choose(ui, doc, "particles.texture", engine::ImageData::SOURCE_EXTENSIONS);
            })
            .response
            .on_hover_text(t("inspect_ui.browse"));
            if spec.texture.is_some() {
                clear = theme::icon_button_sized(ui, icon::CLOSE, false, t("inspect_ui.clear_asset"), 20.0).clicked();
            }
            if spec.grid != [1, 1] {
                ui.small(format!("{}×{}", spec.grid[0], spec.grid[1]));
            }
            let name = doc.world.emitter_asset(&spec, "texture");
            let hint = if spec.texture.is_some() { t("vfx_slice.generated") } else { t("vfx_slice.drop") };
            let full = name.as_deref().unwrap_or(hint);
            let short = name
                .as_deref()
                .and_then(|path| path.rsplit('/').next())
                .unwrap_or_else(|| if spec.texture.is_none() { t("sections.drop") } else { hint });
            ui.add(egui::Label::new(RichText::new(short).color(theme::TEXT_DIM).size(12.)).truncate()).on_hover_text(full);
        });
        if !browsing {
            self.files = Files::default();
        }
        if ui.is_enabled()
            && let Some(dragged) = row.response.dnd_release_payload::<AssetDrag>()
        {
            let Some(file) = dragged.0.strip_prefix(doc.root()).ok().and_then(std::path::Path::to_str) else {
                events.push(SceneEvent::Error(t("inspect_ui.bad_asset").to_owned()));
                return;
            };
            pick = Some(file.to_owned());
        }
        if pick.is_some() || clear {
            match Self::assign_sprite(doc, pick.as_deref()) {
                Ok(()) => ui.ctx().request_repaint(),
                Err(error) => events.push(SceneEvent::Error(error)),
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: Option<&mut SceneDocument>, events: &mut Vec<SceneEvent>) {
        let Some(doc) = doc else {
            self.clear();
            ui.label(Blocked::NoScene.text());
            return;
        };
        let spec = match resolve(doc) {
            Ok(spec) => spec,
            Err(blocked) => {
                self.clear();
                theme::section_bar(ui, icon::PARTICLES, t("tab.particle_preview"));
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.18).clamp(10., 88.));
                    theme::symbol_label(ui, icon::PARTICLES, 34., theme::ACCENT);
                    ui.add_space(5.);
                    if matches!(blocked, Blocked::NoSelection) {
                        ui.label(egui::RichText::new(t("sections.particle_pick")).size(16.).strong());
                    } else {
                        ui.label(egui::RichText::new(blocked.text()).color(theme::TEXT_DIM));
                    }
                    ui.add_space(4.);
                    if let [id] = doc.selection()
                        && matches!(blocked, Blocked::NoParticles)
                    {
                        let label = format!("{} · {}", t("studio.emitter"), doc.display_name(id));
                        let target = id.clone();
                        if ui.button(label).clicked()
                            && let Err(error) = doc.add_component(&[target], "particles", None)
                        {
                            events.push(SceneEvent::Error(error));
                        }
                    } else if ui.button(t("tab.hierarchy")).clicked() {
                        events.push(SceneEvent::ShowHierarchy);
                    }
                });
                return;
            }
        };
        let target = (doc.world.assets.generation(), doc.primary().cloned());
        ui.push_id(target, |ui| {
            if ui.available_width() > 580. {
                ui.horizontal(|ui| {
                    let w = ui.available_width() - 265.;
                    ui.allocate_ui_with_layout(egui::vec2(w, 24.), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(w);
                        self.sprite_row(ui, doc, spec, events);
                    });
                    ui.separator();
                    self.background_options(ui);
                });
            } else {
                self.sprite_row(ui, doc, spec, events);
                ui.horizontal_wrapped(|ui| self.background_options(ui));
            }
        });
        let Ok(spec) = resolve(doc) else { return };
        if let Err(error) = self.follow(spec.clone(), doc) {
            self.clear();
            ui.colored_label(theme::ERROR, error);
            return;
        }
        egui::Frame::new().fill(theme::INPUT_BG).inner_margin(egui::Margin::symmetric(5, 2)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.transport(ui, spec.clone());
        });
        egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.counters(ui, spec.clone());
        });
        if spec.rate <= 0.0 && self.alive() == 0 {
            ui.weak(t("vfx_slice.still"));
        }
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        if self.tick(dt) {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(STEP - self.remainder));
        }
        if !self.surface.has_gpu() {
            // Keep the headless one-second estimate separate from the live preview controls.
            ui.label(Blocked::NoGpu.text());
            if self.offline.as_ref().is_none_or(|(cached, _)| *cached != spec) {
                self.offline = Some((spec.clone(), simulate(spec.clone(), 1.0)));
            }
            if self.elapsed == 0.0
                && self.alive() == 0
                && let Some((_, made)) = &self.offline
            {
                let line = format!(
                    "{} {:.0} s · {} {} · {} {:.1} /s",
                    t("preview.elapsed"),
                    made.elapsed,
                    t("preview.alive"),
                    made.alive,
                    t("preview.emit_rate"),
                    spec.rate
                );
                ui.label(RichText::new(line).color(theme::TEXT_DIM));
            }
            return;
        }
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if self.orbit.interact(ui, &response) {
            self.update(0.0);
        }
        if let Some(stage) = &mut self.stage {
            self.surface.draw(ui, rect, &mut stage.world);
        }
    }
}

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
    doc.world.scene[object].emitter.ok_or(Blocked::NoParticles)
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
            backdrop: Backdrop::Scene,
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
        let (Some(stage), Some(spec)) = (&mut self.stage, self.spec) else { return };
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
        let key = AssetsKey::of(doc, spec);
        let target = doc.primary().and_then(|node| doc.object(node));
        let refresh = self.stage.as_ref().is_none_or(|s| s.key != key);
        if refresh {
            self.stage = None;
            self.stage = Some(Stage::new(doc, spec, key)?);
        }
        if let Some(stage) = &mut self.stage {
            stage.set_environment(doc, self.backdrop);
        }
        if refresh || self.target != target || self.spec != Some(spec) {
            self.target = target;
            self.spec = Some(spec);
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
        if self.follow(spec, doc).is_ok() {
            self.restart();
            self.burst();
            for _ in 0..18 {
                self.step();
            }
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
            ui.add(egui::DragValue::new(&mut self.burst_count).range(1..=limit)).on_hover_text(t("vfx_slice.count"));
            ui.add_enabled_ui(self.alive() < limit, |ui| {
                if theme::command_button(ui, icon::PARTICLES, t("vfx_slice.burst"), false, t("vfx_slice.burst_hint")).clicked() {
                    self.burst();
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.small(format!("{} {} / {limit}", t("preview.alive"), self.alive()));
            ui.small(format!("{:.2} {}", self.elapsed, t("anim_track.seconds"))).on_hover_text(t("preview.elapsed"));
            ui.small(format!("{:.1} /{}", spec.rate, t("anim_track.seconds"))).on_hover_text(t("preview.emit_rate"));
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
            ui.menu_button(t("vfx_slice.sprite"), |ui| {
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
            let short = name.as_deref().and_then(|path| path.rsplit('/').next()).unwrap_or(hint);
            ui.add(egui::Label::new(RichText::new(short).small()).truncate()).on_hover_text(full);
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
                ui.label(blocked.text());
                return;
            }
        };
        let target = (doc.world.assets.generation(), doc.primary().cloned());
        ui.push_id(target, |ui| self.sprite_row(ui, doc, spec, events));
        let Ok(spec) = resolve(doc) else { return };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.small(t("vfx_slice.background"));
            for (value, label) in
                [(Backdrop::Scene, t("vfx_slice.scene")), (Backdrop::Dark, t("vfx_slice.dark")), (Backdrop::Light, t("vfx_slice.light"))]
            {
                ui.selectable_value(&mut self.backdrop, value, label).on_hover_text(t("vfx_slice.background_hint"));
            }
        });
        if let Err(error) = self.follow(spec, doc) {
            self.clear();
            ui.colored_label(theme::ERROR, error);
            return;
        }
        self.transport(ui, spec);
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
                self.offline = Some((spec, simulate(spec, 1.0)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::fixtures;
    use crate::scene::document::NewNode;

    fn manual_emitter(tag: &str) -> SceneDocument {
        let root = fixtures::temp_dir(tag);
        let mut doc = SceneDocument::from_text(
            &root,
            &root.join("level.scene"),
            r#"
[scene]
format_version = 2
[[node]]
id = "flare"
name = "Flare"
[node.particles]
rate = 0.0
max = 4
grid = { columns = 2, rows = 1 }
seed = 42
"#,
        )
        .unwrap();
        doc.select(engine::NodeId::new("flare").unwrap());
        doc
    }

    #[test]
    fn sprite_assignment_roundtrips_and_the_burst_uses_the_actual_atlas() {
        use engine::{Color, ImageData};
        let mut doc = manual_emitter("sprite");
        let file = doc.root().join("flare.png");
        let atlas = ImageData::checker(8, 2, Color::RED, Color::BLUE);
        atlas.save_png(&file).unwrap();
        // Force different handles in the two worlds.
        doc.world.assets.add_texture(ImageData::solid(Color::WHITE));
        assert!(ParticlePreview::assign_sprite(&mut doc, Some("../outside.png")).is_err());
        assert!(!doc.is_dirty());
        ParticlePreview::assign_sprite(&mut doc, Some("flare.png")).unwrap();
        let spec = resolve(&doc).unwrap();
        let source = spec.texture.unwrap();
        doc.undo().unwrap();
        assert_eq!(resolve(&doc).unwrap().texture, None);
        doc.redo().unwrap();
        doc.save().unwrap();
        let mut panel = ParticlePreview::default();
        let revision = doc.revision();
        panel.prepare_shot(&doc);
        assert_eq!(panel.alive(), 4, "burst respects the authored limit");
        assert!(!panel.playing && (panel.elapsed - 0.3).abs() < 1e-5);
        let first_quad = |panel: &ParticlePreview, expected: &ImageData| {
            let stage = panel.stage.as_ref().unwrap();
            let world = &stage.world;
            let (_, object) = world.scene.iter().find(|(_, o)| o.is_transient()).unwrap();
            assert!(object.visible);
            let id = object.material.texture.unwrap();
            assert_ne!(id, source);
            assert_eq!(world.assets.texture(id), Some(expected));
            world.assets.mesh(object.mesh.unwrap()).unwrap().vertices[0].uv[0] % 2.0
        };
        assert_eq!(first_quad(&panel, &atlas), 0.0);
        for _ in 0..15 {
            panel.step();
        }
        assert_eq!(first_quad(&panel, &atlas), 0.5, "advanced to the second flipbook cell");
        let generation = panel.stage.as_ref().unwrap().world.assets.generation();
        panel.restart();
        assert_eq!(panel.alive(), 0);
        assert_eq!(panel.stage.as_ref().unwrap().world.assets.generation(), generation);
        let blue = ImageData::solid(Color::BLUE);
        blue.save_png(&file).unwrap();
        assert!(doc.refresh_render_assets(&[file].into()).is_empty());
        assert_eq!(resolve(&doc).unwrap().texture, Some(source));
        panel.prepare_shot(&doc);
        assert_ne!(panel.stage.as_ref().unwrap().world.assets.generation(), generation);
        assert_eq!(first_quad(&panel, &blue), 0.0);
        assert_eq!(doc.revision(), revision);
        assert!(!doc.is_dirty());
        let mut reopened = SceneDocument::open(doc.root(), doc.path()).unwrap();
        reopened.select(doc.primary().unwrap().clone());
        let stored = resolve(&reopened).unwrap();
        assert_eq!(stored.grid, [2, 1]);
        assert_eq!(reopened.world.emitter_asset(&stored, "texture").as_deref(), Some("flare.png"));
        ParticlePreview::assign_sprite(&mut reopened, None).unwrap();
        assert_eq!(resolve(&reopened).unwrap().texture, None);
        reopened.undo().unwrap();
        assert_eq!(resolve(&reopened).unwrap(), stored);
    }

    fn click(ctx: &egui::Context, doc: &mut SceneDocument, panel: &mut ParticlePreview, label: &str) {
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(280., 320.));
        let frame = |doc: &mut SceneDocument, panel: &mut ParticlePreview, events| {
            let mut input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.5);
            let mut messages = Vec::new();
            let mut out = ctx.run_ui(input, |ui| panel.ui(ui, Some(doc), &mut messages));
            out.textures_delta.clear();
            assert!(messages.is_empty());
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    let rect = text.visual_bounding_rect();
                    assert!(screen.contains_rect(rect));
                    Some(rect.center())
                }
                _ => None,
            })
        };
        let pos = frame(doc, panel, vec![]).unwrap_or_else(|| panic!("missing {label} in the compact dock"));
        let press = |pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
        frame(doc, panel, vec![Event::PointerMoved(pos), press(true)]);
        frame(doc, panel, vec![press(false)]);
    }

    #[test]
    fn burst_button_and_paused_stepping_use_the_same_seed_and_never_edit_the_scene() {
        let mut doc = manual_emitter("burst");
        let original = (doc.world.scene.iter().count(), resolve(&doc).unwrap());
        let mut panel = ParticlePreview::default();
        click(&egui::Context::default(), &mut doc, &mut panel, t("vfx_slice.burst"));
        assert_eq!((panel.alive(), panel.elapsed), (4, 0.0));
        panel.step();
        panel.step();
        assert!(!panel.tick(0.1));
        let positions = |p: &ParticlePreview| quads(&p.stage.as_ref().unwrap().world, p.alive());
        let stepped = positions(&panel);
        assert_eq!(stepped.len(), 4);
        panel.restart();
        panel.playing = true;
        assert!(!panel.tick(STEP), "zero-rate emitter should sleep before the burst");
        panel.burst();
        assert!(panel.tick(2.0 * STEP));
        assert_eq!(positions(&panel), stepped);
        assert!(!doc.is_dirty() && doc.take_applied().is_empty());
        assert_eq!((doc.world.scene.iter().count(), resolve(&doc).unwrap()), original);
    }

    #[test]
    fn changing_the_backdrop_preserves_the_paused_burst_and_saved_gravity_matches_the_game() {
        use crate::i18n::{Lang, with_language};
        use engine::{Color, Fog, Sky};
        let mut doc = manual_emitter("contrast");
        doc.world.scene.sky = Some(Sky::gradient(Color::BLUE, Color::WHITE));
        doc.world.scene.fog = Some(Fog { color: Color::WHITE, near: 8.0, far: 20.0 });
        let environment = super::super::environment(&doc);
        let mut panel = ParticlePreview::default();
        panel.prepare_shot(&doc);
        panel.orbit = Orbit::framed(Vec3::ZERO, 1.3);
        panel.update(0.0);
        let camera = panel.stage.as_ref().unwrap().world.scene.camera.position;
        let positions = |p: &ParticlePreview| quads(&p.stage.as_ref().unwrap().world, p.alive());
        let before = positions(&panel);
        assert_eq!(before.len(), 4);
        let elapsed = panel.elapsed;
        let generation = panel.stage.as_ref().unwrap().world.assets.generation();
        for language in Lang::ALL {
            with_language(language, || {
                let ctx = egui::Context::default();
                for (key, color) in [
                    ("vfx_slice.dark", Some(Color::hex(0x15191f))),
                    ("vfx_slice.light", Some(Color::hex(0xe7ebef))),
                    ("vfx_slice.scene", None),
                ] {
                    click(&ctx, &mut doc, &mut panel, t(key));
                    let stage = panel.stage.as_ref().unwrap();
                    assert_eq!(stage.world.assets.generation(), generation);
                    assert_eq!(stage.world.scene.camera.position, camera);
                    let shown = engine::doc::Environment::of(&stage.world.scene);
                    if let Some(background) = color {
                        assert_eq!(shown.background, background);
                        assert!(shown.fog.is_none() && shown.sky.is_none());
                    } else {
                        assert_eq!(shown, environment);
                    }
                    assert!(!panel.playing);
                    assert_eq!(panel.elapsed, elapsed);
                    assert_eq!(positions(&panel), before);
                    panel.prepare_shot(&doc);
                    assert_eq!(positions(&panel), before);
                }
            });
        }
        assert_eq!(super::super::environment(&doc), environment);
        assert!(!doc.is_dirty() && doc.take_applied().is_empty());

        // Exactly the Inspector's edit. Reload the serialized level into a
        // new game world, not a second preview or the editor's live copy.
        let node = doc.primary().unwrap().clone();
        doc.set_property(&[node], "particles.gravity", Value::Vec3([0., -2., 0.]), false).unwrap();
        panel.prepare_shot(&doc);
        let changed = positions(&panel);
        assert_ne!(before, changed);
        doc.save().unwrap();
        let file = spark_scene::parse(&std::fs::read_to_string(doc.path()).unwrap()).unwrap().file;
        let mut game = World::new();
        let mut loader = spark_scene::FsLoader::new(doc.root(), true);
        let loaded = spark_scene::load_scene(&mut game, &file, &mut loader, true).unwrap();
        let owner = loaded.roots[0];
        panel.orbit.apply(&mut game);
        particles::sync(&mut game);
        assert_eq!(game.scene[owner].emitter.unwrap().seed, 42);
        assert!(particles::burst(&mut game, owner, panel.burst_count));
        for _ in 0..18 {
            particles::update(&mut game, STEP);
        }
        assert_eq!(game.particles().get(owner).unwrap().count(), changed.len());
        assert_eq!(quads(&game, changed.len()), changed);
    }

    #[test]
    fn the_emitter_is_deterministic_under_its_seed() {
        let spec = ParticleSpec { rate: 20.0, life: [1.0, 1.0], seed: 7, ..Default::default() };
        let first = simulate(spec, 1.0);
        let again = simulate(spec, 1.0);
        assert!(first.alive > 0, "20 particles a second for a second made none");
        assert_eq!((first.elapsed, again.elapsed), (1.0, 1.0));
        assert_eq!(first.alive, again.alive, "the same spec makes the same count");
        assert_eq!(first.positions, again.positions, "the same seed makes the same particles");
        assert_eq!(first.positions.len(), first.alive, "every live particle has a place");

        // Another seed is another run, not the same particles replayed.
        let other = simulate(ParticleSpec { seed: 8, ..spec }, 1.0);
        assert_ne!(first.positions, other.positions, "a different seed makes different particles");

        // An emitter that emits nothing makes nothing.
        let still = simulate(ParticleSpec { rate: 0.0, ..spec }, 1.0);
        assert_eq!((still.alive, still.positions.len()), (0, 0), "rate 0 made particles");
    }

    #[test]
    fn a_node_without_an_emitter_says_why() {
        let dir = fixtures::temp_dir("particles-no-emitter");
        let mut doc = SceneDocument::new_scene(&dir, &dir.join("level.scene"));
        let node = doc.create(&NewNode::Empty, None, Vec3::ZERO).expect("a node is created");
        doc.select(node.clone());
        assert_eq!(resolve(&doc).unwrap_err(), Blocked::NoParticles);

        // The panel says the same thing and runs nothing. egui lays the panel out without a device, which is the
        // headless case the workspace starts in.
        let ctx = egui::Context::default();
        let mut events = Vec::new();
        let mut panel = ParticlePreview::default();
        let mut frame = |panel: &mut ParticlePreview, doc: &mut SceneDocument| {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| panel.ui(ui, Some(doc), &mut events));
            // Nothing paints here, so the font atlas the panel touched goes nowhere.
            output.drop_without_applying_deltas();
        };
        frame(&mut panel, &mut doc);
        assert!(panel.stage.is_none() && panel.spec.is_none() && panel.offline.is_none(), "an empty node runs nothing");

        // Give the node the component the inspector would add: the panel takes it up and, with no device, still says
        // what a second of it makes.
        doc.add_component(std::slice::from_ref(&node), "particles", None).expect("the node gets an emitter");
        frame(&mut panel, &mut doc);
        let (spec, made) = panel.offline.clone().expect("the panel simulated the emitter");
        assert_eq!(spec, ParticleSpec::default(), "the component the inspector adds");
        assert!(made.alive > 0, "a second of the default emitter made {:?} particles", made.alive);
        assert_eq!(made.positions.len(), made.alive, "and the panel has where they are");
    }
}

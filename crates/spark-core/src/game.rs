use crate::phases::{FramePhase, frame_schedule};
use crate::profile::Phase;
use crate::world::World;

/// A game. Implement this and pass it to `spark::App::run`.
///
/// The frame's phases are declared in [`crate::phases::frame_schedule`] and run in that order; `World::phases()` reports
/// what the last frame entered. The callbacks below run inside those phases:
/// 1. `fixed_update` 0..N times (fixed step `world.time.fixed_dt`, for physics / deterministic logic), in the
///    `object_scripts` entry of each fixed step, each one followed by the `fixed_simulation` entry: the nav walkers,
///    then independent 3D and 2D physics steps, in that order
/// 2. `update` once (variable `dt`), in an `object_scripts` entry
/// 3. animations advance after it (models spawned from glTF files are posed and skinned)
/// 4. `late_update` once (cameras, things that follow other things), in the next `object_scripts` entry; then the
///    active camera rig updates and the scene camera is synced from its camera node (a scene with an active camera
///    node renders from that node; the rig wins over it)
/// 5. `draw` once (2D drawing on `world.canvas`; the canvas is cleared at the start of every frame)
///
/// The engine then sends queued sounds to the audio backend and the runner renders. See [`crate::phases`] for the
/// phases and `docs/dev/adr/0014-world-phases.md` for why the order is what it is.
///
/// All `dt` values are scaled by `world.time.scale`.
pub trait Game {
    /// Called once before the first frame. Build the scene here.
    fn start(&mut self, _world: &mut World) {}

    /// Called 0..N times per frame with a constant `dt` (default 1/60 s).
    fn fixed_update(&mut self, _world: &mut World, _dt: f32) {}

    /// Called every frame. `dt` = seconds since the previous frame.
    fn update(&mut self, _world: &mut World, _dt: f32) {}

    /// Called every frame after `update`.
    fn late_update(&mut self, _world: &mut World, _dt: f32) {}

    /// Called every frame after `late_update`: draw 2D shapes, sprites and text on `world.canvas`.
    fn draw(&mut self, _world: &mut World) {}

    /// Finish explicitly requested persistent outputs before the runner drops the game.
    /// Returning an error makes the run fail rather than report success for a missing save.
    fn flush_outputs(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// The game itself, for a runner that knows its type (the devtools connect a script game with its debugger).
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }

    /// The error that currently stops the game, if any (a script error shown on screen).
    /// Tools like Spark Editor display it; `None` = running fine.
    fn error(&self) -> Option<&str> {
        None
    }
}

/// Runs one frame of game logic. Used by every runner so they behave identically.
///
/// `real_dt` is the measured wall-clock delta. The simulation delta is clamped and scaled by `world.time`; a hitch
/// is reported through `time.unscaled_*` without fast-forwarding the game.
///
/// The frame enters the phases [`crate::phases::frame_schedule`] declares, in that order, and records every entry in
/// `world.phases`: the declaration and the run are the same frame (the tests assert it for every frame kind, and a
/// debug build re-checks it at the end of the frame).
///
/// `world.profile` is off by default; when a caller enables it, every phase is timed with [`crate::clock::Instant`].
/// Profiling adds no allocation per frame and reads no clock when it is disabled.
pub fn run_frame<G: Game + ?Sized>(game: &mut G, world: &mut World, real_dt: f32) {
    world.time.advance(real_dt);
    run_frame_after_advance(game, world);
}

/// Like [`run_frame`], but the caller supplies the simulation delta explicitly (deterministic headless runs: one
/// simulated step per frame). `real_dt` is still recorded as real time, so `time.unscaled_*` never lies.
pub fn run_frame_fixed<G: Game + ?Sized>(game: &mut G, world: &mut World, real_dt: f32, sim_dt: f32) {
    world.time.advance_fixed(real_dt, sim_dt);
    run_frame_after_advance(game, world);
}

fn run_frame_after_advance<G: Game + ?Sized>(game: &mut G, world: &mut World) {
    let frame_start = world.profile.begin_frame();
    // The fixed-step count decides the phases the frame declares: the accumulator is consumed here, so nothing may read
    // it before the loop below.
    let steps = world.time.fixed_steps();
    world.phases.begin_frame(steps);
    let mut t = world.profile.mark();
    crate::console::begin(world);
    world.input.advance(world.time.unscaled_dt);
    // As it was when the frame began: the key that ends the pause belongs to the pause.
    let paused = world.time.is_paused();
    world.phases.enter(FramePhase::RenderPreparation);
    let (w, h) = world.canvas.output_size();
    let internal = world.render.internal_size(w, h);
    world.canvas.begin_frame(internal);
    world.branding.begin_frame();
    crate::windows::begin_frame(world);
    world.profile.record(Phase::Other, t);
    crate::origin::update(world);
    // `time.frame` still counts the frame that ended: the events belong to it.
    t = world.profile.mark();
    world.phases.enter(FramePhase::Cleanup);
    let ended = world.time.frame.saturating_sub(1);
    world.begin_retirements();
    world.physics.end_frame_events(ended);
    world.physics2d.events.clear();
    world.profile.record(Phase::Physics, t);
    // The script host dispatches this frame's network messages at its first script stage, inside the first step's
    // `fixed_update` (or `update` on a frame without a step): core marks the boundary, the host runs the body.
    world.phases.enter_boundary(FramePhase::Replication);
    let fixed = world.time.fixed_dt;
    for i in 0..steps {
        world.phases.enter(FramePhase::Input);
        t = world.profile.mark();
        world.input.begin_fixed_step(i == 0);
        world.profile.record(Phase::Input, t);
        world.phases.enter(FramePhase::ObjectScripts);
        t = world.profile.mark();
        world.scene.begin_interp_step();
        world.profile.record(Phase::Scene, t);
        t = world.profile.mark();
        game.fixed_update(world, fixed);
        world.profile.record(Phase::FixedUpdate, t);
        world.phases.enter(FramePhase::FixedSimulation);
        t = world.profile.mark();
        crate::nav::update(world, fixed);
        if let Err(e) = crate::physics::step(world, fixed) {
            log::error!("physics: {e}");
        }
        if let Err(e) = crate::physics2d::step(world, fixed) {
            log::error!("physics2d: {e}");
        }
        crate::cloth::update(world, fixed);
        crate::rope::update(world, fixed);
        crate::spline::update_followers(world, fixed);
        world.profile.record(Phase::Physics, t);
        t = world.profile.mark();
        world.scene.end_interp_step();
        world.profile.record(Phase::Scene, t);
    }
    if steps > 0 {
        world.phases.enter(FramePhase::Input);
        t = world.profile.mark();
        world.input.end_fixed_steps();
        world.profile.record(Phase::Input, t);
    }
    let dt = world.time.dt;
    world.phases.enter(FramePhase::Ui);
    t = world.profile.mark();
    world.ui.dt = world.time.unscaled_dt;
    world.ui.begin(&world.canvas, world.input.devices());
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::ObjectScripts);
    t = world.profile.mark();
    game.update(world, dt);
    world.profile.record(Phase::Update, t);
    // The script host flushes the callbacks queued during `update` here: core marks the boundary, the host runs the body.
    world.phases.enter_boundary(FramePhase::DeferredCommands);
    // A camera node that a script moved (obj.position = ...) moves the render camera (no camera node: one check).
    world.phases.enter(FramePhase::RenderPreparation);
    t = world.profile.mark();
    world.scene.sync_camera_from_node();
    world.profile.record(Phase::Scene, t);
    world.phases.enter(FramePhase::Animation);
    t = world.profile.mark();
    crate::sequence::update(world, dt);
    crate::audio::emitter::update(world);
    crate::subtitles::update(world, dt);
    crate::lips::update(world, dt);
    crate::animation::update(world, dt);
    crate::garment::update(world, dt);
    crate::hair::update(world, dt);
    crate::crowd::update(world, dt);
    // Skinning and IK have written the final bone transforms, including frames with no fixed step.
    crate::cloth::sync_pins(world);
    crate::video::update(world, dt);
    crate::skeleton2d::update(world, dt);
    world.profile.record(Phase::Animation, t);
    world.phases.enter(FramePhase::ObjectScripts);
    t = world.profile.mark();
    game.late_update(world, dt);
    world.profile.record(Phase::Scripts, t);
    world.phases.enter(FramePhase::CameraRig);
    t = world.profile.mark();
    world.scene.sync_camera_from_node();
    crate::camera_rig::update(world, dt);
    crate::sequence::apply_camera(world);
    crate::atmosphere::update(world);
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::Particles);
    t = world.profile.mark();
    world.prepare_view();
    crate::particles::update(world, dt);
    crate::trail::update(world, dt);
    crate::particles2d::update(world, dt);
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::ObjectScripts);
    t = world.profile.mark();
    game.draw(world);
    crate::particles2d::draw(world);
    crate::lightmap::update(world);
    world.profile.record(Phase::Scripts, t);
    world.phases.enter(FramePhase::Ui);
    t = world.profile.mark();
    crate::subtitles::draw(world);
    world.ui.end();
    world.canvas.finish();
    world.phases.enter(FramePhase::Cleanup);
    world.input.show();
    world.input.end_frame();
    crate::windows::end_frame(world);
    if paused {
        world.input.drop_carried();
    }
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::Audio);
    t = world.profile.mark();
    crate::audio::flush(world);
    world.end_retirements();
    world.profile.record(Phase::Audio, t);
    debug_assert_eq!(world.phases.order(), frame_schedule(steps).as_slice(), "the frame entered the declared phase order");
    world.profile.end_frame(frame_start);
}

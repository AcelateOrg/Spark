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
/// `world.profile` is off by default; when a caller enables it, every phase is timed with [`std::time::Instant`].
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
    // As it was when the frame began: the key that ends the pause belongs to the pause.
    let paused = world.time.is_paused();
    world.phases.enter(FramePhase::RenderPreparation);
    let (w, h) = world.canvas.output_size();
    let internal = world.render.internal_size(w, h);
    world.canvas.begin_frame(internal);
    world.branding.begin_frame();
    world.profile.record(Phase::Other, t);
    // `time.frame` still counts the frame that ended: the events belong to it.
    t = world.profile.mark();
    world.phases.enter(FramePhase::Cleanup);
    let ended = world.time.frame.saturating_sub(1);
    world.scene.begin_retirements();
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
    world.ui.begin(&world.canvas, &world.input);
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
    crate::animation::update(world, dt);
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
    crate::atmosphere::update(world);
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::Particles);
    t = world.profile.mark();
    crate::particles::update(world, dt);
    crate::trail::update(world, dt);
    crate::particles2d::update(world, dt);
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::ObjectScripts);
    t = world.profile.mark();
    game.draw(world);
    crate::particles2d::draw(world);
    world.profile.record(Phase::Scripts, t);
    world.phases.enter(FramePhase::Ui);
    t = world.profile.mark();
    world.ui.end();
    world.phases.enter(FramePhase::Cleanup);
    world.input.end_frame();
    if paused {
        world.input.drop_carried();
    }
    world.profile.record(Phase::Other, t);
    world.phases.enter(FramePhase::Audio);
    t = world.profile.mark();
    crate::audio::flush(world);
    world.scene.end_retirements();
    world.profile.record(Phase::Audio, t);
    debug_assert_eq!(world.phases.order(), frame_schedule(steps).as_slice(), "the frame entered the declared phase order");
    world.profile.end_frame(frame_start);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Key;

    /// Counts the presses `fixed_update` sees; Escape ends the pause.
    #[derive(Default)]
    struct Count {
        space: u32,
        escape: u32,
    }

    impl Game for Count {
        fn fixed_update(&mut self, world: &mut World, _: f32) {
            self.space += u32::from(world.input.pressed(Key::Space));
            self.escape += u32::from(world.input.pressed(Key::Escape));
        }
        fn update(&mut self, world: &mut World, _: f32) {
            if world.input.pressed(Key::Escape) {
                world.time.scale = 1.0;
            }
        }
    }

    #[test]
    fn presses_of_a_pause_do_not_reach_fixed_update() {
        let (mut g, mut w) = (Count::default(), World::new());
        let mut tap = |w: &mut World, key| {
            w.input.key_event(key, true);
            w.input.key_event(key, false);
            run_frame(&mut g, w, 1.0 / 60.0);
            (g.space, g.escape)
        };
        assert_eq!(tap(&mut w, Key::Space), (1, 0));
        w.time.scale = 0.0;
        tap(&mut w, Key::Space);
        assert_eq!(tap(&mut w, Key::Escape), (1, 0));
        assert_eq!(w.time.scale, 1.0);
        assert_eq!(tap(&mut w, Key::A), (1, 0), "nothing of the pause is left");
        assert_eq!(tap(&mut w, Key::Space), (2, 0));
    }

    /// The frame enters exactly the phases [`frame_schedule`] declares, in that order, for every way a runner drives the
    /// loop: the windowed wall-clock delta, the headless fixed delta, a `check` frame, a `test` frame, and a windowed
    /// frame whose hitch runs several fixed steps.
    #[test]
    fn every_frame_kind_executes_the_declared_phase_order() {
        struct Nothing;
        impl Game for Nothing {}

        let (mut game, mut world) = (Nothing, World::new());
        let dt = 1.0 / 60.0;
        // (frame kind, the simulation delta the runner passes, the delta it measures)
        let kinds: [(&str, Option<f32>, f32); 5] =
            [("windowed", None, dt), ("headless", Some(dt), dt), ("check", None, dt), ("test", None, dt), ("windowed hitch", None, 0.05)];
        for (frame, i) in kinds.iter().zip(1..) {
            let (kind, fixed, real) = *frame;
            match fixed {
                Some(sim) => run_frame_fixed(&mut game, &mut world, real, sim),
                None => run_frame(&mut game, &mut world, real),
            }
            let log = world.phases();
            let steps = log.fixed_steps();
            assert_eq!(log.order(), frame_schedule(steps).as_slice(), "{kind}: the frame entered the declared order");
            assert!(log.matches_declared(), "{kind}: the executed order is the declared one");
            assert_eq!(log.frames(), i, "{kind}: the log counts the frames it was begun for");
            // The per-step phases run once per step, input closes the loop one extra time, and the frame-level phases
            // run the fixed number of times the declaration says.
            assert_eq!(log.calls(FramePhase::FixedSimulation), steps, "{kind}");
            assert_eq!(log.calls(FramePhase::ObjectScripts), steps + 3, "{kind}");
            assert_eq!(log.calls(FramePhase::Input), if steps > 0 { steps + 1 } else { 0 }, "{kind}");
            for (phase, calls) in [
                (FramePhase::RenderPreparation, 2),
                (FramePhase::Cleanup, 2),
                (FramePhase::Ui, 2),
                (FramePhase::Replication, 1),
                (FramePhase::DeferredCommands, 1),
                (FramePhase::Animation, 1),
                (FramePhase::CameraRig, 1),
                (FramePhase::Particles, 1),
                (FramePhase::Audio, 1),
            ] {
                assert_eq!(log.calls(phase), calls, "{kind}: {}", phase.name());
            }
            // The two boundaries are handed to the script host: core enters them and does no work of its own.
            assert!(!log.worked(FramePhase::Replication), "{kind}: replication is the host's body");
            assert!(!log.worked(FramePhase::DeferredCommands), "{kind}: deferred commands are the host's body");
            // Every core phase that ran did work; one that did not run did not.
            for phase in FramePhase::ALL {
                if phase.owner() == crate::phases::PhaseOwner::Core {
                    assert_eq!(log.worked(phase), log.calls(phase) > 0, "{kind}: {}", phase.name());
                }
            }
        }
    }

    /// A restart or a hot reload resets the world inside a script callback, in the middle of a frame. The frame still
    /// reports the phases it entered: `World::reset` leaves the log alone, so the assertion at the end of `run_frame`
    /// holds and `World::phases()` is not a truncated list (spark-script's `hot_reload` suite proves the same path
    /// through the script host).
    #[test]
    fn a_mid_frame_reset_keeps_the_frames_phase_log() {
        /// Resets in `fixed_update` on the first frame and in `update` on the next one.
        struct Restart {
            resets: u32,
        }
        impl Game for Restart {
            fn fixed_update(&mut self, world: &mut World, _: f32) {
                if self.resets == 0 {
                    self.resets = 1;
                    world.reset();
                }
            }
            fn update(&mut self, world: &mut World, _: f32) {
                if self.resets == 1 {
                    self.resets = 2;
                    world.reset();
                }
            }
        }

        let (mut game, mut world) = (Restart { resets: 0 }, World::new());
        for _ in 0..3 {
            run_frame(&mut game, &mut world, 1.0 / 60.0);
            let log = world.phases();
            assert!(log.matches_declared(), "the frame entered the declared order: {:?}", log.names());
        }
        assert_eq!(game.resets, 2, "both reset paths ran inside a frame");
        assert!(world.resets() >= 2);
    }

    /// The equality the test above asserts is order-sensitive: the same frame with two declared phases swapped is not the
    /// frame that ran - which is what a deliberately wrong order has to trip.
    #[test]
    fn a_swapped_declaration_does_not_match_the_frame() {
        struct Nothing;
        impl Game for Nothing {}

        let (mut game, mut world) = (Nothing, World::new());
        run_frame(&mut game, &mut world, 1.0 / 60.0);
        let steps = world.phases().fixed_steps();
        let mut swapped = frame_schedule(steps);
        swapped.swap(0, 1); // render_preparation and cleanup
        assert_ne!(swapped, frame_schedule(steps), "the swap moves two different phases");
        assert_ne!(world.phases().order(), swapped.as_slice(), "a swapped declaration is not the frame that ran");
    }
}

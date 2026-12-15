//! The frame's phases as data: the order a frame declares, and the order it actually entered.
//!
//! W4-PASS made the render passes a graph (spark-render's pass_graph.rs): the order became data, execution followed
//! it, and a test compared the declared order with the recorded one. This module does the same one level up, for
//! `crate::game::run_frame`. A frame is not a flat list of phases - a fixed step re-enters input, object scripts and
//! the simulation - so the declaration is a function of the step count: [`frame_schedule`].
//!
//! # The canonical model order
//!
//! [`FramePhase::ALL`] is the model order: the phases a frame is made of, in the reading order of the engine, with
//! what each one means and who runs its body. It is the order of the model, not the order of the frame; see below.
//!
//! | phase | meaning | body run by |
//! |---|---|---|
//! | `input` | input housekeeping: `input.begin_fixed_step` for a step, `input.end_fixed_steps` after the loop, `input.end_frame` at cleanup | core |
//! | `object_scripts` | the game's script callbacks: `fixed_update`, `update`, `late_update`, `draw` | core calls, the script host answers |
//! | `fixed_simulation` | the deterministic simulation of one fixed step: nav walkers, 3D physics, 2D physics | core |
//! | `deferred_commands` | boundary: the script host flushes the callbacks queued during `update` | script host |
//! | `animation` | the animation / animation-graph update of the variable-dt part of the frame | core |
//! | `camera_rig` | the active camera rig (and the camera-node sync for movers of `late_update`) | core |
//! | `particles` | the particle update, behind the camera re-sync it draws with | core |
//! | `audio` | queued sounds are sent to the audio backend | core |
//! | `replication` | boundary: the script host dispatches network messages before the frame's gameplay | script host |
//! | `ui` | the UI frame: `ui.begin` before scripts run, `ui.end` in cleanup | core |
//! | `render_preparation` | what the renderer needs from the world: canvas begin_frame (clear + internal size) and branding, then the camera node -> render camera sync | core |
//! | `cleanup` | start of frame: retire the previous frame's physics / 2D event queues; end of frame: `input.end_frame`, `drop_carried` while paused | core |
//!
//! # The real entry order is [`frame_schedule`]
//!
//! A frame re-enters phases, so its entry order is a schedule, not a permutation of the model order:
//!
//! - the canvas opens and the previous frame's event queues are retired before any gameplay (`render_preparation`,
//!   `cleanup` first): a frame draws into a buffer that must exist and reads events that belong to the frame that
//!   produced them;
//! - `replication` is entered before the first fixed step: the script host dispatches the network messages the frame
//!   simulates;
//! - each fixed step enters `input`, `object_scripts`, `fixed_simulation` in that order, `fixed_steps` times,
//!   then `input` once more for `end_fixed_steps` when at least one step ran;
//! - `ui` begins before scripts run and closes in `cleanup`, so a script can add UI nodes and the UI can still be
//!   laid out after `draw`;
//! - `object_scripts` recurs: `update`, then `late_update`, then `draw`; `deferred_commands` sits between
//!   `update` and the animation that reads its command results;
//! - the camera is synced for the renderer twice (`render_preparation` after update, and in `camera_rig` for the
//!   movers of `late_update`; an active rig then writes the camera before particles read it);
//! - `deferred_commands` and `replication` are boundaries: `run_frame` enters them, the script host runs the body.
//!
//! # The guarantee
//!
//! [`crate::game::run_frame`] records every phase it enters in [`PhaseLog`], and every frame satisfies
//! `PhaseLog::matches_declared`: [`PhaseLog::order`] equals `frame_schedule(log.fixed_steps())`. The tests here
//! prove the declaration at each step count (no step, one step, three steps), and `game.rs` runs the same comparison for
//! every runner frame kind (windowed, headless, check, test, and a windowed hitch), so a phase added to `run_frame` without
//! being added here - or one reordered - fails a test instead of drifting.
//!
//! # The profile mapping
//!
//! `spark profile` times ten systems ([`crate::profile::Phase`]); [`FramePhase::profile_systems`] states which
//! frame phase times which of them. The two boundaries own no timing: the script host times its own body.
//!
//! | frame phase | profile systems |
//! |---|---|
//! | `input` | `input` |
//! | `object_scripts` | `scripts`, `update`, `fixed_update` |
//! | `fixed_simulation` | `physics`, `scene` |
//! | `deferred_commands` | - |
//! | `animation` | `animation` |
//! | `camera_rig` | `other` |
//! | `particles` | `other` |
//! | `audio` | `audio` |
//! | `replication` | - |
//! | `ui` | `other` |
//! | `render_preparation` | `scene`, `other`, `render_submit` |
//! | `cleanup` | `input`, `other` |

use crate::profile::Phase;

/// Who runs the body of a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseOwner {
    /// The engine itself: the body lives in `crate::game::run_frame`.
    Core,
    /// The script host driver: `run_frame` enters the phase, the body belongs to the host (network dispatch, deferred
    /// callbacks).
    ScriptHost,
}

/// One phase of a game frame. See the [module docs](self) for the model order and the entry order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum FramePhase {
    /// Input housekeeping that opens a fixed step and closes the step loop.
    Input = 0,
    /// The game's script callbacks: `fixed_update`, `update`, `late_update`, `draw`.
    ObjectScripts,
    /// One fixed step of the deterministic simulation: nav walkers, 3D physics, 2D physics.
    FixedSimulation,
    /// Boundary: the script host flushes the callbacks queued during `update`.
    DeferredCommands,
    /// The animation / animation-graph update.
    Animation,
    /// The active camera rig plus the camera-node sync for movers of `late_update`.
    CameraRig,
    /// The particle update.
    Particles,
    /// Queued sounds sent to the audio backend.
    Audio,
    /// Boundary: the script host dispatches network messages.
    Replication,
    /// The UI frame: begin before scripts, end in cleanup.
    Ui,
    /// What the renderer needs from the world: canvas / branding begin_frame and the camera sync.
    RenderPreparation,
    /// End of frame: event queues retired, input closed, pause cleanup.
    Cleanup,
}

impl FramePhase {
    /// Every phase, in the canonical model order (`FramePhase::ALL[i] as usize == i`).
    pub const ALL: [FramePhase; 12] = [
        FramePhase::Input,
        FramePhase::ObjectScripts,
        FramePhase::FixedSimulation,
        FramePhase::DeferredCommands,
        FramePhase::Animation,
        FramePhase::CameraRig,
        FramePhase::Particles,
        FramePhase::Audio,
        FramePhase::Replication,
        FramePhase::Ui,
        FramePhase::RenderPreparation,
        FramePhase::Cleanup,
    ];

    /// Number of phases in [`FramePhase::ALL`].
    pub const COUNT: usize = 12;

    /// The stable name used in the log, the report and the tests.
    pub fn name(self) -> &'static str {
        match self {
            FramePhase::Input => "input",
            FramePhase::ObjectScripts => "object_scripts",
            FramePhase::FixedSimulation => "fixed_simulation",
            FramePhase::DeferredCommands => "deferred_commands",
            FramePhase::Animation => "animation",
            FramePhase::CameraRig => "camera_rig",
            FramePhase::Particles => "particles",
            FramePhase::Audio => "audio",
            FramePhase::Replication => "replication",
            FramePhase::Ui => "ui",
            FramePhase::RenderPreparation => "render_preparation",
            FramePhase::Cleanup => "cleanup",
        }
    }

    /// Who runs the body of this phase. Only the two boundaries belong to the script host.
    pub fn owner(self) -> PhaseOwner {
        match self {
            FramePhase::DeferredCommands | FramePhase::Replication => PhaseOwner::ScriptHost,
            _ => PhaseOwner::Core,
        }
    }

    /// The [`crate::profile::Phase`] systems timed inside this frame phase (empty for a boundary, whose body the
    /// script host times itself).
    pub fn profile_systems(self) -> &'static [crate::profile::Phase] {
        match self {
            FramePhase::Input => INPUT_SYSTEMS,
            FramePhase::ObjectScripts => OBJECT_SCRIPT_SYSTEMS,
            FramePhase::FixedSimulation => FIXED_SIMULATION_SYSTEMS,
            FramePhase::DeferredCommands | FramePhase::Replication => &[],
            FramePhase::Animation => ANIMATION_SYSTEMS,
            FramePhase::CameraRig => OTHER_SYSTEMS,
            FramePhase::Particles => OTHER_SYSTEMS,
            FramePhase::Audio => AUDIO_SYSTEMS,
            FramePhase::Ui => OTHER_SYSTEMS,
            FramePhase::RenderPreparation => RENDER_PREPARATION_SYSTEMS,
            FramePhase::Cleanup => CLEANUP_SYSTEMS,
        }
    }
}

/// The profile systems of [`FramePhase::Input`].
const INPUT_SYSTEMS: &[Phase] = &[Phase::Input];
/// The profile systems of [`FramePhase::ObjectScripts`].
const OBJECT_SCRIPT_SYSTEMS: &[Phase] = &[Phase::Scripts, Phase::Update, Phase::FixedUpdate];
/// The profile systems of [`FramePhase::FixedSimulation`].
const FIXED_SIMULATION_SYSTEMS: &[Phase] = &[Phase::Physics, Phase::Scene];
/// The profile systems of [`FramePhase::Animation`].
const ANIMATION_SYSTEMS: &[Phase] = &[Phase::Animation];
/// The profile system of the housekeeping phases ([`FramePhase::CameraRig`], [`FramePhase::Particles`],
/// [`FramePhase::Ui`]).
const OTHER_SYSTEMS: &[Phase] = &[Phase::Other];
/// The profile systems of [`FramePhase::Audio`].
const AUDIO_SYSTEMS: &[Phase] = &[Phase::Audio];
/// The profile systems of [`FramePhase::RenderPreparation`].
const RENDER_PREPARATION_SYSTEMS: &[Phase] = &[Phase::Scene, Phase::Other, Phase::RenderSubmit];
/// The profile systems of [`FramePhase::Cleanup`].
const CLEANUP_SYSTEMS: &[Phase] = &[Phase::Input, Phase::Other];

/// The canonical phase list, in the documented model order (= [`FramePhase::ALL`]).
pub fn frame_phases() -> &'static [FramePhase] {
    &FramePhase::ALL
}

/// The one declaration: the phases a frame of `fixed_steps` fixed steps runs, in the order `run_frame` runs them.
pub fn frame_schedule(fixed_steps: u32) -> Vec<FramePhase> {
    let mut s = Vec::with_capacity(24);
    s.push(FramePhase::RenderPreparation); // canvas.begin_frame (clear + internal size) + branding.begin_frame
    s.push(FramePhase::Cleanup); // the previous frame's physics/2D event queues are retired
    s.push(FramePhase::Replication); // boundary: the script host dispatches network messages before this frame's gameplay
    for _ in 0..fixed_steps {
        s.push(FramePhase::Input); // input.begin_fixed_step
        s.push(FramePhase::ObjectScripts); // the fixed-stage object scripts (game.fixed_update) + the step's interpolation snapshot
        s.push(FramePhase::FixedSimulation); // nav walkers, 3D physics, 2D physics
    }
    if fixed_steps > 0 {
        s.push(FramePhase::Input); // input.end_fixed_steps
    }
    s.push(FramePhase::Ui); // ui.begin
    s.push(FramePhase::ObjectScripts); // game.update
    s.push(FramePhase::DeferredCommands); // boundary: the script host flushes deferred callbacks after update
    s.push(FramePhase::RenderPreparation); // camera node -> render camera
    s.push(FramePhase::Animation); // crate::animation::update
    s.push(FramePhase::ObjectScripts); // game.late_update
    s.push(FramePhase::CameraRig); // camera node -> render camera for late_update movers, then the active camera rig
    s.push(FramePhase::Particles); // crate::particles::update
    s.push(FramePhase::ObjectScripts); // game.draw
    s.push(FramePhase::Ui); // ui.end
    s.push(FramePhase::Cleanup); // input.end_frame (+ drop_carried while paused)
    s.push(FramePhase::Audio); // crate::audio::flush
    s
}

/// What one frame actually entered: the phases in entry order, their call counts, whether each one did work, and the
/// number of fixed steps the frame ran. `run_frame` begins a frame and enters a phase before its body;
/// [`PhaseLog::matches_declared`] compares the result against [`frame_schedule`].
#[derive(Clone, Debug, Default)]
pub struct PhaseLog {
    /// The phases the frame entered, in entry order, repeats kept.
    order: Vec<FramePhase>,
    /// How many times each phase was entered this frame.
    calls: [u32; FramePhase::COUNT],
    /// Whether the body of each phase did work this frame (a boundary entered by core does not).
    worked: [bool; FramePhase::COUNT],
    /// The number of fixed steps this frame resolved (the argument of [`frame_schedule`]).
    fixed_steps: u32,
    /// Frames begun through [`PhaseLog::begin_frame`] since the last [`PhaseLog::clear`].
    frames: u64,
}

impl PhaseLog {
    /// Starts a frame of `fixed_steps` fixed steps: clears the entry order, the call counts and the worked flags,
    /// keeps the buffer (so a steady run allocates on its first frame only) and counts the frame.
    pub fn begin_frame(&mut self, fixed_steps: u32) {
        self.order.clear();
        self.calls = [0; FramePhase::COUNT];
        self.worked = [false; FramePhase::COUNT];
        self.fixed_steps = fixed_steps;
        self.frames += 1;
    }

    /// Records a phase whose body `crate::game::run_frame` runs.
    pub(crate) fn enter(&mut self, phase: FramePhase) {
        self.enter_boundary(phase);
        self.worked[phase as usize] = true;
    }

    /// Records a phase core enters whose body belongs to the script host: it is part of the frame's order, but core did
    /// no work of its own, so [`PhaseLog::worked`] stays false.
    pub(crate) fn enter_boundary(&mut self, phase: FramePhase) {
        self.order.push(phase);
        self.calls[phase as usize] += 1;
    }

    /// The phases in the order the frame entered them (repeats kept).
    pub fn order(&self) -> &[FramePhase] {
        &self.order
    }

    /// The names of the entered phases, in entry order.
    pub fn names(&self) -> Vec<&'static str> {
        self.order.iter().map(|phase| phase.name()).collect()
    }

    /// How many times the frame entered `phase`.
    pub fn calls(&self, phase: FramePhase) -> u32 {
        self.calls[phase as usize]
    }

    /// Whether the body of `phase` ran this frame. A boundary entered by core, whose body belongs to the script host,
    /// reports false: the host works, core only hands over.
    pub fn worked(&self, phase: FramePhase) -> bool {
        self.worked[phase as usize]
    }

    /// The number of fixed steps this frame declared.
    pub fn fixed_steps(&self) -> u32 {
        self.fixed_steps
    }

    /// Frames begun since the log was created or cleared.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Whether the frame entered exactly [`frame_schedule`] of [`PhaseLog::fixed_steps`]: the assertion that the
    /// declaration and the run are the same frame. The comparison is order-sensitive: repeats and position matter.
    pub fn matches_declared(&self) -> bool {
        self.order == frame_schedule(self.fixed_steps)
    }

    /// Forgets everything: the entry order, the counts and the frame counter. `run_frame` does not need it (it begins
    /// every frame itself) and `World::reset` does not call it: a restart happens mid-frame, inside a script callback.
    pub fn clear(&mut self) {
        self.order.clear();
        self.calls = [0; FramePhase::COUNT];
        self.worked = [false; FramePhase::COUNT];
        self.fixed_steps = 0;
        self.frames = 0;
    }
}

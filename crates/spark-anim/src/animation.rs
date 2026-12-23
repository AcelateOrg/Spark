//! Model instances in the scene: spawning glTF models as object trees, playing / blending animation
//! clips and CPU skinning. [`update`] runs every frame between `update` and `late_update`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};

use crate::anim_graph::{AnimMachine, EventArg, Ik, Machine, Step};
use crate::bones::{BoundConstraint, Inertia, SpringChain};
use crate::motion::{MotionDatabase, MotionTarget};
use spark_import::model::{ModelData, ModelId};
use spark_types::MeshId;
use spark_types::ObjectId;

/// Options for [`play`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimParams {
    pub looping: bool,
    pub speed: f32,
    /// Cross-fade time from the current animation (seconds).
    pub fade: f32,
    /// Start from the beginning even if this clip is already playing.
    pub restart: bool,
    /// Keeps the speed of the body and flows into the clip at once, instead of mixing both clips during the fade.
    pub inertial: bool,
}

impl Default for AnimParams {
    fn default() -> Self {
        Self { looping: true, speed: 1.0, fade: 0.2, restart: false, inertial: false }
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub clip: usize,
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
    pub weight: f32,
    pub target: f32,
    /// Weight change per second.
    pub rate: f32,
    /// How often the clip has played (1 = once to the end).
    pub played: f32,
}

/// A separate animation applied after the base animation, optionally restricted to selected nodes.
#[derive(Clone, Debug)]
pub struct Layer {
    pub clip: usize,
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
    /// The weight this frame blends with; it moves towards `target` at `rate` per second.
    pub weight: f32,
    pub target: f32,
    pub rate: f32,
    /// Fading out to be removed (`stop_layer` with a fade): gone when the weight reaches 0.
    pub removing: bool,
    /// Script layers survive state changes; machine-owned overlays end with the state.
    pub from_state: bool,
    /// Blend order: lower first, then by name. A later layer blends over an earlier one.
    pub order: i32,
    pub additive: bool,
    pub nodes: Option<BTreeSet<usize>>,
    pub played: f32,
}

/// Weight change per second for a fade from `from` to `to` over `fade` seconds (0 = at once).
pub fn fade_rate(from: f32, to: f32, fade: f32) -> f32 {
    if fade > 0.0 && fade.is_finite() { (to - from).abs() / fade } else { f32::INFINITY }
}

/// Settings for an independently playing animation layer.
#[derive(Clone, Debug)]
pub struct LayerParams {
    pub speed: f32,
    pub looping: bool,
    pub weight: f32,
    pub additive: bool,
    /// Named model nodes and all their descendants. None applies to the whole model.
    pub mask: Option<Vec<String>>,
    /// Seconds to fade the layer in from its current weight (0 for a new layer); 0 = at once.
    pub fade: f32,
    /// Blend order: layers blend from the lowest order up (ties by name), so a higher one wins where they overlap.
    pub order: i32,
}

impl Default for LayerParams {
    fn default() -> Self {
        Self { speed: 1.0, looping: true, weight: 1.0, additive: false, mask: None, fade: 0.0, order: 0 }
    }
}

/// One leg of a [`FootIk`] chain: hip, knee and ankle bones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FootChain {
    pub upper: usize,
    pub lower: usize,
    pub tip: usize,
}

/// Automatic foot placement on uneven ground, run after the clips every frame.
///
/// A ray is cast down from every animated foot; a ground surface within `max_step` becomes its target
/// (`foot_height` above the surface), the foot turns towards the ground normal by at most
/// [`FOOT_IK_MAX_TILT`], and the pelvis lowers by the largest foot drop. Target changes are damped with an
/// exponential that does not depend on the frame rate. A foot without ground in reach stays as animated.
#[derive(Clone, Debug, PartialEq)]
pub struct FootIk {
    pub left: Option<FootChain>,
    pub right: Option<FootChain>,
    /// Bone lowered by the larger foot drop (usually the hips); `None` keeps the pelvis where the clip put it.
    pub pelvis: Option<usize>,
    /// Largest vertical distance from the animated foot to a ground surface that still plants it, in meters.
    pub max_step: f32,
    /// Distance from the ground surface to the ankle / tip bone, in meters.
    pub foot_height: f32,
    /// How much of the planted pose is applied, 0..1.
    pub weight: f32,
    /// Collision layers of the ground (empty = all layers).
    pub layers: Vec<String>,
}

impl Default for FootIk {
    fn default() -> Self {
        Self { left: None, right: None, pelvis: None, max_step: 0.5, foot_height: 0.08, weight: 1.0, layers: Vec::new() }
    }
}

/// Damping rate of a foot target, 1/s: a new ground target is reached in about a fifth of a second without a pop.
pub const FOOT_IK_SMOOTH_RATE: f32 = 14.0;
/// Most the foot may turn away from the clip pose (radians): keeps an ankle natural on slopes.
pub const FOOT_IK_MAX_TILT: f32 = 0.6;
/// A ray spans this many `max_step` above and below the animated foot, so a step up and a step down both fit.
pub const FOOT_IK_RAY_SPAN: f32 = 2.0;

/// Smoothed targets of one instance's foot IK, kept between frames.
#[derive(Clone, Debug, Default)]
pub struct FootIkState {
    /// Smoothed target minus the animated foot position of the left leg (world space).
    pub left: Option<Vec3>,
    /// Smoothed target minus the animated foot position of the right leg (world space).
    pub right: Option<Vec3>,
    /// Smoothed height the pelvis was lowered by.
    pub pelvis_drop: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct SkinnedPart {
    pub object: ObjectId,
    /// Node that holds the mesh (its world transform is cancelled, as glTF requires).
    pub node_object: ObjectId,
    pub skin: Option<usize>,
    pub node: usize,
    pub mesh_index: usize,
    pub prim: usize,
    /// This instance's own deformed copy of the mesh.
    pub mesh: MeshId,
}

/// A spawned model.
#[derive(Clone, Debug)]
pub struct Instance {
    pub model: ModelId,
    /// Scene object of every model node (same order as `ModelData::nodes`).
    pub nodes: Vec<ObjectId>,
    pub tracks: Vec<Track>,
    /// The timeline owns the pause flag. Replacing the clip or dropping the timeline releases it.
    pub clip_pause: Option<std::sync::Weak<std::sync::atomic::AtomicBool>>,
    pub layers: BTreeMap<String, Layer>,
    /// Resolved once at attachment, never re-expand bone masks during normal playback.
    pub state_layers: Option<Vec<BTreeMap<String, Layer>>>,
    pub restore_nodes: BTreeSet<usize>,
    pub parts: Vec<SkinnedPart>,
    pub morph_weights: BTreeMap<usize, Vec<f32>>,
    pub morph_evaluated: BTreeMap<usize, Vec<f32>>,
    /// Multiplies every track's speed (0 = frozen).
    pub speed: f32,
    pub skinned_once: bool,
    pub machine: Option<Machine>,
    pub ik: BTreeMap<String, Ik>,
    pub foot_ik: Option<FootIk>,
    pub full_body: Option<Arc<crate::full_body::BodyRig>>,
    pub foot_ik_state: FootIkState,
    pub root_motion: Option<RootMotion>,
    pub motion_warp: Option<MotionWarp>,
    /// What the root motion moved in the last update (world space).
    pub motion: Vec3,
    /// Motion matching: a pose database and the trajectory a game asks for.
    pub matching: Option<MotionState>,
    pub markers: BTreeMap<usize, Vec<ClipMarker>>,
    /// The `animator` component the machine was built from: a changed component restarts the machine.
    pub authored: Option<AnimMachine>,
    /// Local transforms of every node before the latest pose. Ragdolls start with the velocity these imply.
    pub previous_pose: BTreeMap<usize, (Vec3, Quat, Vec3)>,
    /// Seconds between [`Instance::previous_pose`] and the pose in the scene (0 = they do not describe motion).
    pub pose_dt: f32,
    /// State the overlays of [`Instance::state_layers`] belong to.
    pub entered: Option<usize>,
    /// What is left of the pose before a cut.
    pub inertia: Option<Inertia>,
    /// Bones that follow bones and objects.
    pub constraints: Vec<BoundConstraint>,
    pub springs: Vec<SpringChain>,
    /// Time since the pose was last computed, for characters that are too far away to pose every frame.
    pub waited: f32,
    /// What speech adds to the pose.
    pub face: Face,
}

/// Morph weights and a turn on top of the pose: a mouth that speaks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Face {
    /// Node, target, weight.
    pub morphs: Vec<(usize, usize, f32)>,
    /// A node and how it turns from where the clips have it.
    pub turn: Option<(usize, Quat)>,
}

/// A named event at a time in a clip (seconds from its start), with the values it carries.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipMarker {
    pub time: f32,
    pub name: String,
    /// What the event carries to scripts (a name per value: { damage = 10, sound = "step" }); empty = nothing.
    pub payload: Vec<EventArg>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationEvent {
    pub object: ObjectId,
    pub clip: String,
    pub name: String,
    pub time: f32,
    /// The values of the marker that fired (see [`ClipMarker::payload`]).
    pub payload: Vec<EventArg>,
}

#[derive(Clone, Copy, Debug)]
pub struct RootMotion {
    pub node: usize,
    /// The object is moved by it.
    pub apply: bool,
}

/// Align the horizontal end of a root motion window to a world-space point.
#[derive(Clone, Copy, Debug)]
pub struct MotionWarp {
    pub target: Vec3,
    pub remaining: f32,
}

/// A match within this many seconds of the playing time keeps the track (restarting it would only pop).
pub const MOTION_SAME_TIME: f32 = 1.0 / 60.0;

/// Motion matching of one instance: the database, the desired trajectory and the search timer.
#[derive(Clone, Debug)]
pub struct MotionState {
    pub database: Arc<MotionDatabase>,
    pub target: MotionTarget,
    /// Seconds until the next search.
    pub timer: f32,
    pub search: f32,
    pub blend: f32,
    /// The first update searches at once; later ones wait for the interval.
    pub searched: bool,
}

/// All model instances of the world.
#[derive(Debug, Default)]
pub struct Animator {
    /// Ordered: instances are updated (and their state machines send their events) in the same order every run.
    pub instances: BTreeMap<ObjectId, Instance>,
    /// Deformed mesh copies of destroyed instances, reused by new ones: (model, mesh, prim) -> meshes.
    pub spare: HashMap<(ModelId, usize, usize), Vec<MeshId>>,
    pub events: Vec<AnimationEvent>,
    pub warned_events: bool,
    /// One job per posed object: two instances of one mesh keep their own pose, never a shared one.
    pub gpu_jobs: BTreeMap<ObjectId, GpuSkinJob>,
    /// Parts that something else than the skeleton deforms (clothes): the skinning leaves them alone.
    pub worn: std::collections::BTreeSet<ObjectId>,
}

/// A posed skin to deform on the renderer's device. The source mesh and influences stay in the model.
#[derive(Clone, Debug)]
pub struct GpuSkinJob {
    /// The instance whose pose this is (the renderer keys palettes and deformed vertices by it).
    pub object: ObjectId,
    pub mesh: MeshId,
    pub model: ModelId,
    pub mesh_index: usize,
    pub primitive: usize,
    pub joints: Vec<Mat4>,
}

impl Animator {
    /// Retire the instance now, while we still know which copies belong to its model.
    /// An individual part may also disappear before the rest of the instance.
    pub fn remove_object(&mut self, id: ObjectId) {
        self.gpu_jobs.remove(&id);
        self.worn.remove(&id);
        if let Some(instance) = self.instances.remove(&id) {
            for part in instance.parts {
                self.gpu_jobs.remove(&part.object);
                self.worn.remove(&part.object);
                self.spare.entry((instance.model, part.mesh_index, part.prim)).or_default().push(part.mesh);
            }
        }
    }
    pub fn clear(&mut self) {
        self.instances.clear();
        self.spare.clear();
        self.events.clear();
        self.warned_events = false;
        self.gpu_jobs.clear();
        self.worn.clear();
    }

    pub fn instance(&self, root: ObjectId) -> Option<&Instance> {
        self.instances.get(&root)
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    pub fn gpu_jobs(&self) -> impl Iterator<Item = &GpuSkinJob> {
        self.gpu_jobs.values()
    }

    pub fn gpu_job(&self, object: ObjectId) -> Option<&GpuSkinJob> {
        self.gpu_jobs.get(&object)
    }

    pub fn take_events(&mut self) -> Vec<AnimationEvent> {
        self.warned_events = false;
        std::mem::take(&mut self.events)
    }
}

impl Instance {
    pub fn new(model: ModelId) -> Self {
        Self {
            model,
            nodes: Vec::new(),
            tracks: Vec::new(),
            clip_pause: None,
            layers: BTreeMap::new(),
            state_layers: None,
            restore_nodes: BTreeSet::new(),
            parts: Vec::new(),
            morph_weights: BTreeMap::new(),
            morph_evaluated: BTreeMap::new(),
            speed: 1.0,
            skinned_once: false,
            machine: None,
            ik: BTreeMap::new(),
            foot_ik: None,
            full_body: None,
            foot_ik_state: FootIkState::default(),
            root_motion: None,
            motion_warp: None,
            motion: Vec3::ZERO,
            matching: None,
            markers: BTreeMap::new(),
            authored: None,
            previous_pose: BTreeMap::new(),
            pose_dt: 0.0,
            entered: None,
            inertia: None,
            constraints: Vec::new(),
            springs: Vec::new(),
            waited: 0.0,
            face: Face::default(),
        }
    }

    pub fn machine(&self) -> Option<&Machine> {
        self.machine.as_ref()
    }

    /// Runs motion matching: at the search interval, compares the desired path (and the pose that plays) with every
    /// database sample and blends to the best one.
    pub fn run_motion(&mut self, model: &ModelData, dt: f32, object_rotation: Quat) {
        {
            let Some(state) = self.matching.as_mut() else { return };
            if dt > 0.0 {
                state.timer += dt;
            }
            if state.searched && state.timer < state.search {
                return;
            }
            state.timer = 0.0;
            state.searched = true;
        }
        let Some(state) = self.matching.as_ref() else { return };
        let database = state.database.clone();
        let blend = state.blend;
        // World space to the model's frame: the database stores every pose relative to the model root.
        let inverse = object_rotation.inverse();
        let target = MotionTarget { velocity: inverse * state.target.velocity, facing: state.target.facing.map(|facing| inverse * facing) };
        let active = self
            .tracks
            .iter()
            .filter(|track| track.target > 0.0)
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
            .map(|track| (track.clip, track.time));
        let current = active.and_then(|(clip, time)| database.pose(model, clip, time));
        let found = database.search(&database.query(target, current));
        self.apply_motion_match(model, found.clip, found.time, blend);
    }

    /// Fades the playing tracks to a matched clip and time. A nearby time of the same clip keeps its track; anything
    /// else starts a second track so the cross-fade hides the jump.
    pub fn apply_motion_match(&mut self, model: &ModelData, clip: usize, time: f32, blend: f32) {
        let fade = blend.max(0.0);
        let rate = fade_rate(0.0, 1.0, fade);
        let same = self.tracks.iter().position(|track| track.clip == clip && (track.time - time).abs() <= MOTION_SAME_TIME);
        for (i, track) in self.tracks.iter_mut().enumerate() {
            if Some(i) == same {
                track.target = 1.0;
                track.rate = fade_rate(track.weight, 1.0, fade);
                track.speed = 1.0;
                track.looping = true;
            } else {
                track.target = 0.0;
                track.rate = fade_rate(track.weight, 0.0, fade);
            }
        }
        if same.is_none() {
            let first = self.tracks.is_empty();
            self.tracks.push(Track {
                clip,
                time: time.clamp(0.0, model.clips[clip].duration),
                speed: 1.0,
                looping: true,
                weight: if fade > 0.0 && !first { 0.0 } else { 1.0 },
                target: 1.0,
                rate,
                played: 0.0,
            });
        }
    }

    /// Takes the state machine one step and sets what plays.
    pub fn run_machine(&mut self, model: &ModelData, dt: f32) -> Option<Step> {
        let mut m = self.machine.take()?;
        let weights = m.weights(m.current);
        let of_state = |t: &&Track| t.target > 0.0 && weights.iter().any(|w| w.0 == t.clip);
        let progress = self.tracks.iter().filter(of_state).map(|t| t.played).fold(0.0, f32::max);
        let step = m.step(progress);
        let fade = step.map(|s| if s.inertial { 0.0 } else { s.fade });
        let state = &m.states[m.current];
        let weights = m.weights(m.current);
        // Clips of a blend run in step: the same share of every clip is played at any time.
        let length: f32 = weights.iter().map(|(c, w)| model.clips[*c].duration * w).sum();
        let leader = self.tracks.iter().find(|t| fade.is_none() && t.target > 0.0 && weights.iter().any(|w| w.0 == t.clip));
        let phase = leader.map_or(0.0, |t| if model.clips[t.clip].duration > 0.0 { t.time / model.clips[t.clip].duration } else { 0.0 });
        let played = leader.map_or(0.0, |t| t.played);
        let first = self.tracks.is_empty();
        for t in &mut self.tracks {
            t.target = weights.iter().find(|w| w.0 == t.clip).map_or(0.0, |w| w.1);
            if let Some(f) = fade {
                t.rate = if f > 0.0 { 1.0 / f } else { f32::INFINITY };
            }
        }
        for (clip, w) in &weights {
            let d = model.clips[*clip].duration;
            let speed = state.speed * if length > 0.0 { d / length } else { 1.0 };
            let backwards = speed < 0.0;
            if let Some(t) = self.tracks.iter_mut().find(|t| t.clip == *clip) {
                t.speed = speed;
                t.looping = state.looping;
                if fade.is_some() {
                    t.played = 0.0;
                    t.time = if backwards { d } else { 0.0 };
                }
                continue;
            }
            let rate = match fade {
                Some(f) if f > 0.0 => 1.0 / f,
                Some(_) => f32::INFINITY,
                // A neighbour of a blend comes in quickly.
                None => 10.0,
            };
            let time = if fade.is_some() || first { if backwards { d } else { 0.0 } } else { phase * d };
            let weight = if first || rate.is_infinite() || dt == 0.0 { *w } else { 0.0 };
            self.tracks.push(Track {
                clip: *clip,
                time,
                speed,
                looping: state.looping,
                weight,
                target: *w,
                rate,
                played: if fade.is_some() { 0.0 } else { played },
            });
        }
        self.machine = Some(m);
        step
    }
}

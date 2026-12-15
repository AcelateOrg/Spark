//! Motion matching: a pose database built from clips, searched for the best match to a desired trajectory.
//!
//! A sample of the database is the pose of the feature bones (their places and speeds relative to the root) plus the
//! path the root takes over the next fraction of a second (future positions and directions). A search compares the
//! desired path and the current pose with every sample; [`crate::animation`] blends to the winner.
//!
//! Everything here is plain data and pure functions over [`ModelData`], so a database can be built ahead of time and
//! the same clip data always gives the same samples and the same match.

use glam::{Mat4, Quat, Vec3};

use spark_import::model::{Clip, ModelData, Property};

/// Most bones a database compares. A character needs its feet and hips, not every finger.
pub const MAX_MOTION_FEATURES: usize = 16;
/// Most future points in a trajectory.
pub const MAX_MOTION_TRAJECTORY: usize = 16;
/// Most clips one database is built from.
pub const MAX_MOTION_CLIPS: usize = 64;
/// Most poses in one database: bounds both memory and the linear search.
pub const MAX_MOTION_SAMPLES: usize = 32_768;

/// Seconds between two database poses (default): fast enough to catch a footfall, cheap enough for a few clips.
pub const DEFAULT_MOTION_SAMPLE: f32 = 1.0 / 30.0;
/// Shortest database step. Anything finer costs samples without adding a pose a character can show.
const MIN_MOTION_SAMPLE: f32 = 1.0 / 240.0;
/// Longest database step: a slow animation does not need more than this.
const MAX_MOTION_SAMPLE: f32 = 1.0;
/// Seconds between two searches (default): a few times a second, not every frame.
pub const DEFAULT_MOTION_SEARCH: f32 = 0.1;
/// Shortest interval between searches. Zero would search every frame for no visible gain.
const MIN_MOTION_SEARCH: f32 = 1.0 / 240.0;
/// Longest interval between searches: beyond this a character reacts late.
const MAX_MOTION_SEARCH: f32 = 2.0;
/// Seconds of cross-fade to a matched pose (default). Short enough to keep the feet planted.
pub const DEFAULT_MOTION_BLEND: f32 = 0.15;
/// Shortest cross-fade: zero applies the match at once.
const MIN_MOTION_BLEND: f32 = 0.0;
/// Longest cross-fade: a longer one looks like a slide, not a step.
const MAX_MOTION_BLEND: f32 = 2.0;

/// How strongly a mismatch of the future path position counts. The path is the main signal of motion matching.
const TRAJECTORY_POSITION_WEIGHT: f32 = 3.0;
/// How strongly a mismatch of the future path direction counts (a curved clip beats a straight one).
const TRAJECTORY_DIRECTION_WEIGHT: f32 = 2.0;
/// How strongly a mismatch of a feature bone's place counts. Lower than the path: the pose mostly keeps the blend smooth.
const BONE_POSITION_WEIGHT: f32 = 0.35;
/// How strongly a mismatch of a feature bone's speed counts.
const BONE_VELOCITY_WEIGHT: f32 = 0.05;
/// Time step of the finite difference that gives a bone's speed.
const VELOCITY_STEP: f32 = 1.0 / 60.0;
/// Horizontal vectors shorter than this have no direction (they are not a heading).
const DIRECTION_EPSILON: f32 = 1e-5;
/// Pieces used to integrate the desired path between two trajectory points. Eight is visually exact at 30 Hz.
const PATH_INTEGRATION_STEPS: usize = 8;

/// One pose database of a model: the clips, the feature bones, the trajectory and every sampled pose.
#[derive(Clone, Debug)]
pub struct MotionDatabase {
    /// Node indices of the feature bones, in the order the spec names them.
    features: Vec<usize>,
    /// Future times (seconds) of the trajectory, ascending.
    trajectory: Vec<f32>,
    /// Node whose movement is the trajectory (usually the hips).
    root: usize,
    /// Poses in a fixed order: by clip as the spec names them, then by time.
    samples: Vec<MotionSample>,
}

/// One sampled pose: a clip and a time, the feature bones and the future path.
#[derive(Clone, Debug)]
struct MotionSample {
    clip: usize,
    time: f32,
    /// Positions of the feature bones relative to the root, in the root's frame.
    bones: Vec<Vec3>,
    /// Speeds of those bones (m/s), in the root's frame.
    velocities: Vec<Vec3>,
    /// Where the root will be at each future time, relative to now, in the frame facing forward *now*.
    trajectory: Vec<Vec3>,
    /// Which way the root will face at each future time, in the frame facing forward *now*.
    directions: Vec<Vec3>,
}

/// What a game asks the character to do. Expressed in world space by the API; the database works in the model's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionTarget {
    /// Velocity of the character (m/s).
    pub velocity: Vec3,
    /// Direction the character should face at the end of the trajectory (horizontal); `None` keeps the current facing.
    pub facing: Option<Vec3>,
}

impl Default for MotionTarget {
    fn default() -> Self {
        Self { velocity: Vec3::ZERO, facing: None }
    }
}

/// The features a search compares: the desired path and (once something plays) the current pose.
#[derive(Clone, Debug)]
pub struct MotionQuery {
    trajectory: Vec<Vec3>,
    directions: Vec<Vec3>,
    bones: Option<Vec<Vec3>>,
    velocities: Option<Vec<Vec3>>,
}

/// The sample a search picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionMatch {
    /// Clip index of the model.
    pub clip: usize,
    /// Time in that clip.
    pub time: f32,
    /// Cost of the sample (lower is better); the first sample wins a tie.
    pub cost: f32,
    /// Samples the search compared; never more than [`MAX_MOTION_SAMPLES`].
    pub evaluated: usize,
}

/// What a game passes to build a database (the options of `obj:motion_matching`).
#[derive(Clone, Debug, PartialEq)]
pub struct MotionMatchingSpec {
    /// Clips to sample, by animation name.
    pub clips: Vec<String>,
    /// Bones compared, by model node name. Their names are kept only to report errors.
    pub features: Vec<String>,
    /// Future times (seconds) where the path is compared.
    pub trajectory: Vec<f32>,
    /// Bone whose movement is the path (default: `root`, then `hips`, then the first bone a clip moves).
    pub root: Option<String>,
    /// Seconds between database poses.
    pub sample: f32,
    /// Seconds between searches.
    pub search: f32,
    /// Seconds to blend to a matched pose.
    pub blend: f32,
}

impl Default for MotionMatchingSpec {
    fn default() -> Self {
        Self {
            clips: Vec::new(),
            features: Vec::new(),
            trajectory: Vec::new(),
            root: None,
            sample: DEFAULT_MOTION_SAMPLE,
            search: DEFAULT_MOTION_SEARCH,
            blend: DEFAULT_MOTION_BLEND,
        }
    }
}

impl MotionDatabase {
    /// Builds the pose database of a model. Fails on an unknown clip or bone, a bad interval and a database that would
    /// exceed [`MAX_MOTION_SAMPLES`], so a game learns about the mistake when it asks, not while playing.
    pub fn build(model: &ModelData, spec: &MotionMatchingSpec) -> Result<Self, String> {
        let clips = resolve_clips(model, &spec.clips)?;
        let features = resolve_features(model, &spec.features)?;
        let trajectory = resolve_trajectory(&spec.trajectory)?;
        let root = resolve_root(model, spec.root.as_deref())?;
        let sample = interval("sample", spec.sample, MIN_MOTION_SAMPLE, MAX_MOTION_SAMPLE)?;
        let mut total = 0usize;
        for &clip in &clips {
            let duration = model.clips[clip].duration;
            if !(duration.is_finite() && duration > 0.0) {
                return Err(format!("motion_matching: clip '{}' has no positive duration", model.clips[clip].name));
            }
            // Guard before `sample_times` turns a huge duration into an iterator: one clip alone must fit the cap.
            let steps = duration / sample;
            if !steps.is_finite() || steps >= MAX_MOTION_SAMPLES as f32 {
                return Err(format!(
                    "motion_matching: clip '{}' would give more poses than the {MAX_MOTION_SAMPLES} a database can hold; use a longer `sample`",
                    model.clips[clip].name
                ));
            }
            total = total.saturating_add(steps.floor() as usize + 1);
        }
        if total > MAX_MOTION_SAMPLES {
            return Err(format!(
                "motion_matching: {total} poses is more than the {MAX_MOTION_SAMPLES} a database can hold; use fewer clips or a longer `sample`"
            ));
        }
        let order = topological_order(model);
        let mut samples = Vec::with_capacity(total);
        for &clip in &clips {
            let data = &model.clips[clip];
            for time in sample_times(data.duration, sample) {
                let (bones, velocities) = bone_pose(model, &order, data, time, &features, root);
                let (trajectory_positions, directions) = root_path(model, &order, data, time, &trajectory, root);
                samples.push(MotionSample { clip, time, bones, velocities, trajectory: trajectory_positions, directions });
            }
        }
        Ok(Self { features, trajectory, root, samples })
    }

    /// Number of poses (the cost of one search, at most).
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Node indices of the feature bones.
    pub fn features(&self) -> &[usize] {
        &self.features
    }

    /// Node whose movement is the path.
    pub fn root(&self) -> usize {
        self.root
    }

    /// Future times of the trajectory.
    pub fn trajectory(&self) -> &[f32] {
        &self.trajectory
    }

    /// The current pose of one clip at one time, in the form a search compares (`None` when the clip has no such node).
    pub fn pose(&self, model: &ModelData, clip: usize, time: f32) -> Option<(Vec<Vec3>, Vec<Vec3>)> {
        let data = model.clips.get(clip)?;
        let order = topological_order(model);
        Some(bone_pose(model, &order, data, time, &self.features, self.root))
    }

    /// Turns a desired world velocity and facing into the features of a search. `current` is the pose that plays now,
    /// when something does; it keeps the blend from jumping to a very different stance.
    ///
    /// Both vectors are expected in the model's frame (turn them by the object's rotation first).
    pub fn query(&self, target: MotionTarget, current: Option<(Vec<Vec3>, Vec<Vec3>)>) -> MotionQuery {
        let basis = |v: Vec3| Vec3::new(v.x, 0.0, -v.z);
        let speed = Vec3::new(target.velocity.x, 0.0, target.velocity.z).length();
        let start = if speed > DIRECTION_EPSILON { basis(target.velocity).normalize_or(Vec3::Z) } else { Vec3::new(0.0, 0.0, 1.0) };
        let end = target.facing.map(basis).and_then(|f| f.try_normalize());
        let horizon = self.trajectory.last().copied().unwrap_or(0.0);
        let direction_at = |time: f32| match end {
            Some(end) if horizon > 0.0 => {
                let k = (time / horizon).clamp(0.0, 1.0);
                turn_towards(start, end, k)
            }
            _ => start,
        };
        let mut trajectory = Vec::with_capacity(self.trajectory.len());
        let mut directions = Vec::with_capacity(self.trajectory.len());
        // Integrate the path at the trajectory points: a turn is an arc, not a corner.
        let mut position = Vec3::ZERO;
        let mut cursor = 0.0;
        let mut previous = direction_at(0.0);
        for &time in &self.trajectory {
            let span = time - cursor;
            if span > 0.0 {
                for step in 1..=PATH_INTEGRATION_STEPS {
                    let at = cursor + span * step as f32 / PATH_INTEGRATION_STEPS as f32;
                    let direction = direction_at(at);
                    position += (previous + direction) * 0.5 * speed * span / PATH_INTEGRATION_STEPS as f32;
                    previous = direction;
                }
            }
            cursor = time.max(cursor);
            trajectory.push(position);
            directions.push(direction_at(time));
        }
        MotionQuery {
            trajectory,
            directions,
            bones: current.as_ref().map(|(bones, _)| bones.clone()),
            velocities: current.map(|(_, velocities)| velocities),
        }
    }

    /// Compares every sample with the query. Deterministic: samples are visited in a fixed order and the first of two
    /// equal costs wins.
    pub fn search(&self, query: &MotionQuery) -> MotionMatch {
        let mut best = MotionMatch {
            clip: self.samples.first().map_or(0, |s| s.clip),
            time: self.samples.first().map_or(0.0, |s| s.time),
            cost: f32::INFINITY,
            evaluated: 0,
        };
        for sample in &self.samples {
            best.evaluated += 1;
            let cost = self.cost(query, sample);
            if cost < best.cost {
                best = MotionMatch { clip: sample.clip, time: sample.time, cost, evaluated: best.evaluated };
            }
        }
        best
    }

    /// One difference of times: how wrong the sample is for the query.
    fn cost(&self, query: &MotionQuery, sample: &MotionSample) -> f32 {
        let mut cost = 0.0;
        for ((place, wanted), (&direction, &wanted_direction)) in
            sample.trajectory.iter().zip(&query.trajectory).zip(sample.directions.iter().zip(&query.directions))
        {
            cost += TRAJECTORY_POSITION_WEIGHT * place.distance_squared(*wanted);
            // A direction is a unit vector: the dot product is 1 when they agree, -1 when opposite.
            cost += TRAJECTORY_DIRECTION_WEIGHT * (1.0 - direction.dot(wanted_direction));
        }
        if let (Some(bones), Some(velocities)) = (&query.bones, &query.velocities) {
            for ((&place, &wanted), (&speed, &wanted_speed)) in sample.bones.iter().zip(bones).zip(sample.velocities.iter().zip(velocities))
            {
                cost += BONE_POSITION_WEIGHT * place.distance_squared(wanted);
                cost += BONE_VELOCITY_WEIGHT * speed.distance_squared(wanted_speed);
            }
        }
        if cost.is_finite() { cost } else { f32::MAX }
    }
}

/// The clip indices of a database, in the order the spec names them (duplicates are dropped).
fn resolve_clips(model: &ModelData, names: &[String]) -> Result<Vec<usize>, String> {
    if names.is_empty() {
        return Err("motion_matching: `clips` needs at least one animation name".into());
    }
    if names.len() > MAX_MOTION_CLIPS {
        return Err(format!("motion_matching: {} clips is more than the {MAX_MOTION_CLIPS} a database can hold", names.len()));
    }
    let mut clips = Vec::with_capacity(names.len());
    for name in names {
        if name.is_empty() {
            return Err("motion_matching: a clip name cannot be empty".into());
        }
        let clip = model.clip(name).ok_or_else(|| {
            format!("motion_matching: the model has no animation '{name}' (available: {})", model.clip_names().join(", "))
        })?;
        if !clips.contains(&clip) {
            clips.push(clip);
        }
    }
    Ok(clips)
}

/// The node indices of the feature bones.
fn resolve_features(model: &ModelData, names: &[String]) -> Result<Vec<usize>, String> {
    if names.is_empty() {
        return Err("motion_matching: `features` needs at least one bone name".into());
    }
    if names.len() > MAX_MOTION_FEATURES {
        return Err(format!("motion_matching: {} bones is more than the {MAX_MOTION_FEATURES} a database compares", names.len()));
    }
    let mut bones = Vec::with_capacity(names.len());
    for name in names {
        let mut matching = model.nodes.iter().enumerate().filter(|(_, node)| &node.name == name);
        let index = matching.next().map(|(i, _)| i).ok_or_else(|| {
            format!(
                "motion_matching: the model has no node '{name}' (nodes: {})",
                model.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", ")
            )
        })?;
        if matching.next().is_some() {
            return Err(format!("motion_matching: the node name '{name}' is ambiguous"));
        }
        if !bones.contains(&index) {
            bones.push(index);
        }
    }
    Ok(bones)
}

/// Future times of the trajectory, ascending.
fn resolve_trajectory(times: &[f32]) -> Result<Vec<f32>, String> {
    if times.is_empty() {
        return Err("motion_matching: `trajectory` needs at least one future time".into());
    }
    if times.len() > MAX_MOTION_TRAJECTORY {
        return Err(format!(
            "motion_matching: {} trajectory points is more than the {MAX_MOTION_TRAJECTORY} a database compares",
            times.len()
        ));
    }
    let mut trajectory = times.to_vec();
    for time in &trajectory {
        if !(time.is_finite() && *time >= 0.0) {
            return Err("motion_matching: trajectory times must be finite seconds, 0 or more".into());
        }
    }
    trajectory.sort_by(f32::total_cmp);
    trajectory.dedup();
    Ok(trajectory)
}

/// The bone whose movement is the path: the named one, else `root`, then `hips`, then the first bone a clip moves.
fn resolve_root(model: &ModelData, name: Option<&str>) -> Result<usize, String> {
    if let Some(name) = name {
        let mut matching = model.nodes.iter().enumerate().filter(|(_, node)| node.name == name);
        let index = matching.next().map(|(i, _)| i).ok_or_else(|| format!("motion_matching: the model has no node '{name}'"))?;
        if matching.next().is_some() {
            return Err(format!("motion_matching: the node name '{name}' is ambiguous"));
        }
        return Ok(index);
    }
    for preferred in ["root", "hips"] {
        if model.nodes.iter().filter(|node| node.name == preferred).count() == 1
            && let Some(index) = model.nodes.iter().position(|node| node.name == preferred)
        {
            return Ok(index);
        }
    }
    for node in 0..model.nodes.len() {
        if model.clips.iter().any(|clip| clip.channels.iter().any(|c| c.node == node && c.property == Property::Translation)) {
            return Ok(node);
        }
    }
    model.roots.first().copied().or_else(|| model.nodes.first().map(|_| 0)).ok_or_else(|| "motion_matching: the model has no nodes".into())
}

/// A finite interval in a range, with an error that names the option.
fn interval(what: &str, value: f32, least: f32, most: f32) -> Result<f32, String> {
    if !(value.is_finite() && (least..=most).contains(&value)) {
        return Err(format!("motion_matching: `{what}` must be a finite number of seconds between {least} and {most}"));
    }
    Ok(value)
}

/// Validates the seconds between searches of a spec (the database does not use it, the instance timer does).
pub fn search_interval(value: f32) -> Result<f32, String> {
    interval("search", value, MIN_MOTION_SEARCH, MAX_MOTION_SEARCH)
}

/// Validates the seconds to blend to a matched pose of a spec.
pub fn blend_time(value: f32) -> Result<f32, String> {
    interval("blend", value, MIN_MOTION_BLEND, MAX_MOTION_BLEND)
}

/// The times of the database poses of a clip: `sample` apart, ending at the duration.
fn sample_times(duration: f32, sample: f32) -> impl Iterator<Item = f32> {
    let count = (duration / sample).floor() as usize + 1;
    (0..count).map(move |i| (i as f32 * sample).min(duration))
}

/// Nodes parents-first, so a walk over it fills every parent before its children.
fn topological_order(model: &ModelData) -> Vec<usize> {
    let mut order = Vec::with_capacity(model.nodes.len());
    let mut seen = vec![false; model.nodes.len()];
    for start in 0..model.nodes.len() {
        let mut path = Vec::new();
        let mut current = Some(start);
        while let Some(i) = current {
            if seen[i] {
                break;
            }
            seen[i] = true;
            path.push(i);
            current = model.nodes[i].parent.filter(|p| *p < model.nodes.len());
        }
        while let Some(i) = path.pop() {
            order.push(i);
        }
    }
    order
}

/// Local transforms of every node of a clip at a time, over the bind pose.
fn local_pose(model: &ModelData, clip: &Clip, time: f32) -> Vec<(Vec3, Quat, Vec3)> {
    let mut pose: Vec<(Vec3, Quat, Vec3)> = model.nodes.iter().map(|n| (n.translation, n.rotation, n.scale)).collect();
    for channel in &clip.channels {
        let Some(local) = pose.get_mut(channel.node) else { continue };
        let value = channel.sample(time);
        match channel.property {
            Property::Translation => local.0 = value.truncate(),
            Property::Rotation => local.1 = spark_import::model::unit_quat(Quat::from_vec4(value)),
            Property::Scale => local.2 = value.truncate(),
        }
    }
    pose
}

/// World transforms (in the model's frame) of every node of a clip at a time.
fn world_pose(model: &ModelData, order: &[usize], clip: &Clip, time: f32) -> Vec<Mat4> {
    let locals = local_pose(model, clip, time);
    let mut world = vec![Mat4::IDENTITY; locals.len()];
    for &node in order {
        let (translation, rotation, scale) = locals[node];
        let local = Mat4::from_scale_rotation_translation(scale, rotation, translation);
        world[node] = match model.nodes[node].parent.filter(|p| *p < world.len()) {
            Some(parent) => world[parent] * local,
            None => local,
        };
    }
    world
}

/// The frame of the root at one pose: where it is and which way it looks (horizontal).
#[derive(Clone, Copy)]
struct Frame {
    origin: Vec3,
    right: Vec3,
    forward: Vec3,
}

impl Frame {
    fn at(world: &[Mat4], root: usize) -> Self {
        let matrix = world.get(root).copied().unwrap_or(Mat4::IDENTITY);
        let forward = matrix.transform_vector3(Vec3::NEG_Z);
        let forward = Vec3::new(forward.x, 0.0, forward.z).try_normalize().unwrap_or(Vec3::NEG_Z);
        let right = forward.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
        Self { origin: matrix.w_axis.truncate(), right, forward }
    }

    /// A place relative to the root, in the root's frame.
    fn point(&self, place: Vec3) -> Vec3 {
        let d = place - self.origin;
        Vec3::new(d.dot(self.right), d.dot(Vec3::Y), d.dot(self.forward))
    }

    /// A horizontal direction, in the root's frame.
    fn direction(&self, direction: Vec3) -> Vec3 {
        let d = Vec3::new(direction.x, 0.0, direction.z);
        Vec3::new(d.dot(self.right), 0.0, d.dot(self.forward))
    }
}

/// Places and speeds of the feature bones at a time, relative to the root.
fn bone_pose(model: &ModelData, order: &[usize], clip: &Clip, time: f32, features: &[usize], root: usize) -> (Vec<Vec3>, Vec<Vec3>) {
    let world = world_pose(model, order, clip, time);
    let frame = Frame::at(&world, root);
    let place = |world: &[Mat4], node: usize| frame.point(world.get(node).copied().unwrap_or(Mat4::IDENTITY).w_axis.truncate());
    let places: Vec<Vec3> = features.iter().map(|&node| place(&world, node)).collect();
    let duration = clip.duration;
    let (from, to) = ((time - VELOCITY_STEP).max(0.0), (time + VELOCITY_STEP).min(duration));
    let velocities = if to > from {
        let before = world_pose(model, order, clip, from);
        let after = world_pose(model, order, clip, to);
        let step = to - from;
        features
            .iter()
            .map(|&node| {
                let before = frame.point(before.get(node).copied().unwrap_or(Mat4::IDENTITY).w_axis.truncate());
                let after = frame.point(after.get(node).copied().unwrap_or(Mat4::IDENTITY).w_axis.truncate());
                (after - before) / step
            })
            .collect()
    } else {
        vec![Vec3::ZERO; features.len()]
    };
    (places, velocities)
}

/// The root's future places and directions, relative to now and in the frame facing forward now.
fn root_path(model: &ModelData, order: &[usize], clip: &Clip, time: f32, trajectory: &[f32], root: usize) -> (Vec<Vec3>, Vec<Vec3>) {
    let now = world_pose(model, order, clip, time);
    let frame = Frame::at(&now, root);
    let mut positions = Vec::with_capacity(trajectory.len());
    let mut directions = Vec::with_capacity(trajectory.len());
    for &offset in trajectory {
        let future = world_pose(model, order, clip, (time + offset).min(clip.duration));
        let future_frame = Frame::at(&future, root);
        let place: Vec3 = future_frame.origin;
        positions.push(frame.point(place));
        directions.push(frame.direction(future_frame.forward));
    }
    (positions, directions)
}

/// Turns `from` towards `to` by `k` of the angle between them, like a yaw interpolation.
fn turn_towards(from: Vec3, to: Vec3, k: f32) -> Vec3 {
    let (f, t) = (Vec3::new(from.x, 0.0, from.z), Vec3::new(to.x, 0.0, to.z));
    let (Some(f), Some(t)) = (f.try_normalize(), t.try_normalize()) else { return from };
    let angle = f.cross(t).y.atan2(f.dot(t));
    (Quat::from_rotation_y(angle * k) * f).try_normalize().unwrap_or(t)
}

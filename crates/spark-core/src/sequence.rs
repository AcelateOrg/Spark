//! Sequences: the `sequence` component of an object moves any properties of it and of other objects along curves, plays
//! clips and sounds, sends events and cuts between cameras. Doors, lifts, blinking signs and whole cutscenes.
//!
//! [`update`] runs every frame before the skeletal animation and [`apply_camera`] after the camera rigs. [`evaluate`] puts
//! every object where the sequence has it at a time, without sounds and events: the editor scrubs with it.

use std::collections::BTreeMap;

use spark_reflect::{Reflect, ReflectEnum, Value};

use crate::animation::{self, AnimParams};
use crate::audio::{SoundId, SoundSource, event};
use crate::camera::Camera;
use crate::registry::registry;
use crate::scene::{Object, ObjectId, Scene};
use crate::world::World;

/// Most tracks of one sequence.
pub const MAX_TRACKS: usize = 1024;
/// Most keys (or cues) of one track.
pub const MAX_KEYS: usize = 16384;
/// Name of the property that sets a parameter of the state machine: `param.speed`.
const PARAM: &str = "param.";

/// How a value goes from one key to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum KeyEase {
    /// Rounded through the keys, without going past them.
    #[default]
    #[reflect(name = "smooth")]
    Smooth,
    #[reflect(name = "linear")]
    Linear,
    /// Keeps the value until the next key.
    #[reflect(name = "hold")]
    Hold,
    /// Starts slowly.
    #[reflect(name = "in")]
    In,
    /// Ends slowly.
    #[reflect(name = "out")]
    Out,
    #[reflect(name = "in_out")]
    InOut,
}

#[derive(Clone, Debug, Default, PartialEq, Reflect)]
pub struct SequenceKey {
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub time: f32,
    /// One number per component: 1 for a number (or 0 and 1 for a switch), 3 for a vector or a rotation (degrees),
    /// 4 for a color.
    pub value: Vec<f32>,
    /// The way from this key to the next one.
    pub ease: KeyEase,
}

/// A clip that starts at a time.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct ClipCue {
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub time: f32,
    pub clip: String,
    #[reflect(range = 0.0..=100.0, clamp, unit = "s", step = 0.05)]
    pub fade: f32,
    #[reflect(range = -100.0..=100.0, clamp, step = 0.05)]
    pub speed: f32,
    pub looping: bool,
}

impl Default for ClipCue {
    fn default() -> Self {
        Self { time: 0.0, clip: String::new(), fade: 0.2, speed: 1.0, looping: true }
    }
}

#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SoundCue {
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub time: f32,
    /// Project path of the sound.
    pub path: String,
    #[reflect(range = 0.0..=10.0, clamp, step = 0.05)]
    pub volume: f32,
    /// How far it is heard from the target; 0 = the same everywhere.
    #[reflect(range = 0.0..=100000.0, clamp, unit = "m")]
    pub range: f32,
}

impl Default for SoundCue {
    fn default() -> Self {
        Self { time: 0.0, path: String::new(), volume: 1.0, range: 0.0 }
    }
}

/// Sends `name` with `text` to the scripts (`on(name, ...)`).
#[derive(Clone, Debug, Default, PartialEq, Reflect)]
pub struct EventCue {
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub time: f32,
    pub name: String,
    pub text: String,
}

/// The picture comes from another camera from here on.
#[derive(Clone, Debug, Default, PartialEq, Reflect)]
pub struct CameraCue {
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub time: f32,
    /// Name of the object to look from, with the lens of its camera if it has one; empty = back to the camera of the game.
    pub camera: String,
    /// Moves there from the last camera instead of cutting.
    #[reflect(range = 0.0..=1000.0, clamp, unit = "s", step = 0.05)]
    pub blend: f32,
}

#[derive(Clone, Debug, PartialEq, ReflectEnum)]
pub enum TrackKind {
    /// Any number, vector, color or switch of a component: `transform.position`, `light.intensity`, `material.color`,
    /// `visible`, or `param.speed` for a parameter of the state machine.
    #[reflect(name = "property")]
    Property {
        #[reflect(default = "transform.position".to_string())]
        property: String,
        keys: Vec<SequenceKey>,
    },
    #[reflect(name = "clips")]
    Clips { cues: Vec<ClipCue> },
    #[reflect(name = "sounds")]
    Sounds { cues: Vec<SoundCue> },
    #[reflect(name = "events")]
    Events { cues: Vec<EventCue> },
    #[reflect(name = "cameras")]
    Cameras { cues: Vec<CameraCue> },
}

impl Default for TrackKind {
    fn default() -> Self {
        Self::Property { property: "transform.position".into(), keys: Vec::new() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Reflect)]
pub struct SequenceTrack {
    /// Name of the object it works on: one below the object of the sequence, otherwise any of the scene. Empty = the object
    /// of the sequence.
    pub target: String,
    pub kind: TrackKind,
    /// Left out while playing.
    pub muted: bool,
}

/// The `sequence` component.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct Sequence {
    /// How long it is; absent = up to its last key.
    #[reflect(range = 0.0..=f64::MAX, step = 0.1, unit = "s")]
    pub duration: Option<f32>,
    /// Starts by itself.
    pub autoplay: bool,
    pub looping: bool,
    #[reflect(range = 0.0..=100.0, clamp, step = 0.05)]
    pub speed: f32,
    pub tracks: Vec<SequenceTrack>,
}

impl Default for Sequence {
    fn default() -> Self {
        Self { duration: None, autoplay: false, looping: false, speed: 1.0, tracks: Vec::new() }
    }
}

impl SequenceTrack {
    /// Times of the keys or cues.
    pub fn times(&self) -> Vec<f32> {
        match &self.kind {
            TrackKind::Property { keys, .. } => keys.iter().map(|k| k.time).collect(),
            TrackKind::Clips { cues } => cues.iter().map(|k| k.time).collect(),
            TrackKind::Sounds { cues } => cues.iter().map(|k| k.time).collect(),
            TrackKind::Events { cues } => cues.iter().map(|k| k.time).collect(),
            TrackKind::Cameras { cues } => cues.iter().map(|k| k.time + k.blend).collect(),
        }
    }
}

impl Sequence {
    /// How long it is (s).
    pub fn length(&self) -> f32 {
        self.duration.unwrap_or_else(|| self.tracks.iter().flat_map(|t| t.times()).fold(0.0, f32::max))
    }

    /// Names the first thing that is wrong.
    pub fn check(&self) -> Result<(), (String, &'static str)> {
        if self.tracks.len() > MAX_TRACKS {
            return Err(("tracks".into(), "at most 1024 tracks"));
        }
        for (i, track) in self.tracks.iter().enumerate() {
            let at = format!("tracks[{i}].kind");
            let times = track.times();
            if times.len() > MAX_KEYS {
                return Err((at, "at most 16384 keys"));
            }
            if times.iter().any(|t| !(t.is_finite() && *t >= 0.0)) {
                return Err((at, "times of 0 or more"));
            }
            if let TrackKind::Property { property, keys } = &track.kind {
                if property.is_empty() {
                    return Err((format!("{at}.property"), "the path of a property"));
                }
                if !keys.is_sorted_by(|a, b| a.time <= b.time) {
                    return Err((format!("{at}.keys"), "keys in order of time"));
                }
                let bad =
                    |k: &SequenceKey| k.value.is_empty() || k.value.len() != keys[0].value.len() || !k.value.iter().all(|v| v.is_finite());
                if let Some(k) = keys.iter().position(bad) {
                    return Err((format!("{at}.keys[{k}].value"), "as many finite numbers as in the first key"));
                }
            }
        }
        Ok(())
    }
}

/// The value of a track of keys at a time.
pub fn sample(keys: &[SequenceKey], time: f32) -> Option<Vec<f32>> {
    let next = keys.partition_point(|k| k.time <= time);
    let Some(i) = next.checked_sub(1) else { return keys.first().map(|k| k.value.clone()) };
    let a = &keys[i];
    let Some(b) = keys.get(next) else { return Some(a.value.clone()) };
    let width = b.time - a.time;
    let t = (time - a.time) / width;
    let k = match a.ease {
        KeyEase::Hold => 0.0,
        KeyEase::Linear => t,
        KeyEase::In => t * t * t,
        KeyEase::Out => 1.0 - (1.0 - t).powi(3),
        KeyEase::InOut => t * t * (3.0 - 2.0 * t),
        KeyEase::Smooth => {
            let slope = |j: usize, c: usize| {
                if j == 0 || j + 1 == keys.len() {
                    return 0.0;
                }
                let run = |j: usize| (keys[j + 1].value[c] - keys[j].value[c]) / (keys[j + 1].time - keys[j].time).max(1e-6);
                let (a, b) = (run(j - 1), run(j));
                if a * b <= 0.0 { 0.0 } else { 2.0 * a * b / (a + b) }
            };
            let (t2, t3) = (t * t, t * t * t);
            let value = |c: usize| {
                a.value[c] * (2.0 * t3 - 3.0 * t2 + 1.0)
                    + slope(i, c) * width * (t3 - 2.0 * t2 + t)
                    + b.value[c] * (3.0 * t2 - 2.0 * t3)
                    + slope(next, c) * width * (t3 - t2)
            };
            return Some((0..a.value.len()).map(value).collect());
        }
    };
    Some(a.value.iter().zip(&b.value).map(|(a, b)| a + (b - a) * k).collect())
}

/// A sequence that scripts were told about: an event cue, or its end.
#[derive(Clone, Debug, PartialEq)]
pub struct SequenceEvent {
    pub object: ObjectId,
    /// `None` = it reached its end.
    pub event: Option<(String, String)>,
}

#[derive(Clone, Debug, Default)]
struct Playback {
    time: f32,
    playing: bool,
    /// The time was set, not reached: cues in between do not happen.
    jumped: bool,
    /// Which cue each track is in.
    cues: Vec<Option<usize>>,
    sounds: Vec<SoundId>,
    /// Camera of the game while the sequence shows its own.
    before: Option<Camera>,
    /// Picture the current camera cue blends from.
    from: Option<Camera>,
    warned: bool,
}

/// All sequences of the world.
#[derive(Debug, Default)]
pub struct Sequences {
    active: BTreeMap<ObjectId, Playback>,
    pub events: Vec<SequenceEvent>,
}

impl Sequences {
    pub fn clear(&mut self) {
        self.active.clear();
        self.events.clear();
    }

    pub fn time(&self, id: ObjectId) -> f32 {
        self.active.get(&id).map_or(0.0, |p| p.time)
    }

    pub fn playing(&self, id: ObjectId) -> bool {
        self.active.get(&id).is_some_and(|p| p.playing)
    }

    pub(crate) fn remove_object(&mut self, id: ObjectId) {
        self.active.remove(&id);
    }

    /// Moves what the cameras remember with the origin of the world.
    pub(crate) fn shift(&mut self, by: crate::Vec3) {
        for camera in self.active.values_mut().flat_map(|p| [&mut p.before, &mut p.from]).flatten() {
            camera.position += by;
        }
    }
}

fn sequence(world: &World, id: ObjectId) -> Option<&Sequence> {
    world.scene.get(id)?.sequence.as_ref()
}

/// Plays the sequence of an object from where it is, or from its start when it is at its end. False without one.
pub fn play(world: &mut World, id: ObjectId) -> bool {
    let Some(length) = sequence(world, id).map(Sequence::length) else { return false };
    let p = world.sequences.active.entry(id).or_default();
    if p.time >= length {
        *p = Playback { before: p.before, ..Default::default() };
    }
    p.playing = true;
    for &sound in &p.sounds {
        world.audio.pause(sound, false, 0.05);
    }
    true
}

pub fn pause(world: &mut World, id: ObjectId) {
    let Some(p) = world.sequences.active.get_mut(&id) else { return };
    p.playing = false;
    for &sound in &p.sounds {
        world.audio.pause(sound, true, 0.05);
    }
}

/// Stops, gives the camera back and goes to the start. The objects stay where they are.
pub fn stop(world: &mut World, id: ObjectId) {
    let Some(p) = world.sequences.active.insert(id, Playback::default()) else { return };
    for sound in p.sounds {
        world.audio.stop(sound, 0.1);
    }
    if let Some(camera) = p.before {
        world.scene.camera = camera;
    }
}

/// Moves to a time and shows it at once. Cues in between do not happen.
pub fn seek(world: &mut World, id: ObjectId, time: f32) -> bool {
    let Some(length) = sequence(world, id).map(Sequence::length) else { return false };
    let p = world.sequences.active.entry(id).or_default();
    p.time = if time.is_finite() { time.clamp(0.0, length) } else { 0.0 };
    p.jumped = true;
    for sound in std::mem::take(&mut p.sounds) {
        world.audio.stop(sound, 0.05);
    }
    let at = p.time;
    step(world, id, at, at);
    true
}

/// Advances all sequences.
pub fn update(world: &mut World, dt: f32) {
    let owners: Vec<ObjectId> = world.scene.runtime_objects().filter(|(_, o)| o.sequence.is_some()).map(|(id, _)| id).collect();
    if owners.is_empty() && world.sequences.active.is_empty() {
        return;
    }
    let gone: Vec<ObjectId> =
        world.sequences.active.keys().filter(|id| owners.binary_search(id).is_err() && !owners.contains(id)).copied().collect();
    for id in gone {
        stop(world, id);
        world.sequences.active.remove(&id);
    }
    for id in owners {
        let Some(s) = sequence(world, id) else { continue };
        let (length, speed, looping, autoplay) = (s.length(), s.speed, s.looping, s.autoplay);
        let p = world.sequences.active.entry(id).or_insert_with(|| Playback { playing: autoplay, ..Default::default() });
        if !p.playing || dt <= 0.0 {
            continue;
        }
        let from = p.time;
        let mut to = from + dt * speed;
        if to < length || length <= 0.0 {
            p.time = to.min(length);
            step(world, id, from, to);
            if length > 0.0 {
                continue;
            }
        } else {
            p.time = length;
            step(world, id, from, length);
            if looping {
                to = (to - length).rem_euclid(length);
                if let Some(p) = world.sequences.active.get_mut(&id) {
                    p.time = to;
                    p.cues.clear();
                }
                step(world, id, 0.0, to);
                continue;
            }
        }
        if let Some(p) = world.sequences.active.get_mut(&id) {
            p.playing = false;
            p.sounds.clear();
            if let Some(camera) = p.before.take() {
                world.scene.camera = camera;
            }
        }
        world.sequences.events.push(SequenceEvent { object: id, event: None });
    }
}

/// The object a track works on.
pub fn target(scene: &Scene, owner: ObjectId, name: &str) -> Option<ObjectId> {
    if name.is_empty() {
        return Some(owner);
    }
    let mut stack = vec![owner];
    while let Some(id) = stack.pop() {
        let o = scene.get(id)?;
        if o.name == name {
            return Some(id);
        }
        stack.extend(o.child_ids().iter().rev());
    }
    scene.find(name)
}

/// The numbers of a value a track can move.
pub fn numbers(value: &Value) -> Option<Vec<f32>> {
    Some(match value {
        Value::Bool(b) => vec![f32::from(*b)],
        Value::Int(i) => vec![*i as f32],
        Value::Float(f) => vec![*f as f32],
        Value::Vec2(v) => v.to_vec(),
        Value::Vec3(v) => v.to_vec(),
        Value::Vec4(v) | Value::Color(v) => v.to_vec(),
        _ => return None,
    })
}

/// Reads a property by the name a track uses.
pub fn read(world: &World, id: ObjectId, property: &str) -> Option<Value> {
    let object = world.scene.get(id)?;
    if property == "visible" {
        return Some(Value::Bool(object.visible));
    }
    let (component, path) = property.split_once('.')?;
    (registry().component(component)?.get_path)(object, path).ok()
}

/// The properties of an object a track can move, by the names a track uses.
pub fn properties(world: &World, id: ObjectId) -> Vec<String> {
    fn walk(value: &Value, path: &str, out: &mut Vec<String>) {
        match value {
            Value::Map(fields) | Value::Enum { fields, .. } => {
                for (name, value) in fields {
                    walk(value, &if path.is_empty() { name.clone() } else { format!("{path}.{name}") }, out);
                }
            }
            value if numbers(value).is_some() => out.push(path.to_string()),
            _ => {}
        }
    }
    let mut out = vec!["visible".to_string()];
    let Some(object) = world.scene.get(id) else { return out };
    for component in registry().components.iter().filter(|c| !matches!(c.name, "sequence" | "script")) {
        let Some(value) = (component.get)(object) else { continue };
        let mut paths = Vec::new();
        walk(&value, "", &mut paths);
        paths.retain(|path| (component.get_path)(object, path).is_ok());
        out.extend(paths.into_iter().map(|path| format!("{}.{path}", component.name)));
    }
    out
}

/// The numbers of a track as a value of the same kind as `old`.
pub fn value_like(old: &Value, v: &[f32]) -> Option<Value> {
    Some(match (old, v) {
        (Value::Bool(_), [x]) => Value::Bool(*x >= 0.5),
        (Value::Int(_), [x]) => Value::Int(x.round() as i64),
        (Value::Float(_), [x]) => Value::Float(f64::from(*x)),
        (Value::Vec2(_), &[x, y]) => Value::Vec2([x, y]),
        (Value::Vec3(_), &[x, y, z]) => Value::Vec3([x, y, z]),
        (Value::Vec4(_), &[x, y, z, w]) => Value::Vec4([x, y, z, w]),
        (Value::Color(_), &[r, g, b]) => Value::Color([r, g, b, 1.0]),
        (Value::Color(_), &[r, g, b, a]) => Value::Color([r, g, b, a]),
        _ => return None,
    })
}

/// Writes the numbers of a track to a property. Fails with what is wrong.
pub fn write(world: &mut World, id: ObjectId, property: &str, v: &[f32]) -> Result<(), String> {
    if let Some(name) = property.strip_prefix(PARAM) {
        return animation::set_param(world, id, name, v[0]);
    }
    let Some(object) = world.scene.get_mut(id) else { return Ok(()) };
    if property == "visible" {
        object.visible = v[0] >= 0.5;
        return Ok(());
    }
    let known = property.split_once('.').and_then(|(c, path)| Some((registry().component(c)?, path)));
    let Some((component, path)) = known else { return Err(format!("'{property}' is not a property (like light.intensity)")) };
    let old = (component.get_path)(object, path).map_err(|e| format!("'{property}': {e}"))?;
    let new = value_like(&old, v).ok_or_else(|| format!("'{property}' is a {}, the keys have {} numbers", old.type_name(), v.len()))?;
    if new == old {
        return Ok(());
    }
    (component.set)(object, path, new).map_err(|e| format!("'{property}': {e}"))
}

/// The last cue at or before a time.
fn current<T>(cues: &[T], time: impl Fn(&T) -> f32, at: f32) -> Option<usize> {
    cues.iter()
        .enumerate()
        .filter(|(_, c)| time(c) <= at)
        .max_by(|a, b| time(a.1).total_cmp(&time(b.1)).then(a.0.cmp(&b.0)))
        .map(|(i, _)| i)
}

/// Shows the time `to`; the cues after `from` happen, unless it jumped.
fn step(world: &mut World, owner: ObjectId, from: f32, to: f32) {
    let Some(s) = sequence(world, owner).cloned() else { return };
    let Some(p) = world.sequences.active.get_mut(&owner) else { return };
    let jumped = std::mem::take(&mut p.jumped);
    // The cues at the very start happen in the first frame.
    let passed = |t: f32| !jumped && (t > from || (from == 0.0 && t == 0.0)) && t <= to;
    p.cues.resize(s.tracks.len(), None);
    let mut problem = None;
    for (i, track) in s.tracks.iter().enumerate().filter(|(_, t)| !t.muted) {
        let Some(id) = target(&world.scene, owner, &track.target) else {
            problem = Some(format!("there is no object '{}'", track.target));
            continue;
        };
        match &track.kind {
            TrackKind::Property { property, keys } => {
                if let Some(v) = sample(keys, to)
                    && let Err(e) = write(world, id, property, &v)
                {
                    problem = Some(e);
                }
            }
            TrackKind::Clips { cues } => {
                let now = current(cues, |c| c.time, to);
                let before = world.sequences.active.get(&owner).and_then(|p| p.cues[i]);
                let Some(cue) = now.map(|n| &cues[n]).filter(|_| now != before || jumped) else { continue };
                let fade = if jumped { 0.0 } else { cue.fade };
                let params = AnimParams { looping: cue.looping, speed: cue.speed, fade, restart: true, inertial: false };
                let played = animation::play(world, id, &cue.clip, params);
                let late = (to - cue.time) * cue.speed;
                if let Err(e) = played.and_then(|()| animation::skip(world, id, late)) {
                    problem = Some(e);
                }
                if let Some(p) = world.sequences.active.get_mut(&owner) {
                    p.cues[i] = now;
                }
            }
            TrackKind::Sounds { cues } => {
                for cue in cues.iter().filter(|c| passed(c.time)) {
                    let Some(mut shot) = event::shot(world, &cue.path) else { continue };
                    shot.params.volume *= cue.volume;
                    shot.reach.range = cue.range;
                    let place = (cue.range > 0.0).then_some(SoundSource::Object(id));
                    match event::play(world, shot, place) {
                        Ok(sound) => {
                            if let Some(p) = world.sequences.active.get_mut(&owner) {
                                p.sounds.push(sound);
                            }
                        }
                        Err(e) => problem = Some(e),
                    }
                }
            }
            TrackKind::Events { cues } => {
                for cue in cues.iter().filter(|c| passed(c.time)) {
                    world.sequences.events.push(SequenceEvent { object: owner, event: Some((cue.name.clone(), cue.text.clone())) });
                }
            }
            // The cameras move with the objects, so they come last ([`apply_camera`]).
            TrackKind::Cameras { .. } => {}
        }
    }
    if let (Some(e), Some(p)) = (problem, world.sequences.active.get_mut(&owner))
        && !std::mem::replace(&mut p.warned, true)
    {
        let name = world.scene.get(owner).map_or("", |o| o.name.as_str());
        log::warn!("the sequence of '{name}': {e}");
    }
}

/// What an object sees: through its `camera` component, or through the lens of `game` when it has none.
fn camera_of(scene: &Scene, id: ObjectId, game: &Camera) -> Option<Camera> {
    let lens = scene.get(id)?.camera;
    let (_, rotation, position) = scene.world_parts(id);
    let mut camera = Camera { position, rotation, ..*game };
    if let Some(lens) = lens {
        lens.apply_to(&mut camera);
    }
    Some(camera)
}

fn mix(a: &Camera, b: &Camera, k: f32) -> Camera {
    let k = k * k * (3.0 - 2.0 * k);
    Camera { position: a.position.lerp(b.position, k), rotation: a.rotation.slerp(b.rotation, k), fov: a.fov + (b.fov - a.fov) * k, ..*b }
}

/// Shows the cameras the sequences that play chose. Runs after everything else moved the camera.
pub fn apply_camera(world: &mut World) {
    let owners: Vec<ObjectId> = world.sequences.active.iter().filter(|(_, p)| p.playing || p.before.is_some()).map(|(id, _)| *id).collect();
    for owner in owners {
        show_camera(world, owner);
    }
}

fn show_camera(world: &mut World, owner: ObjectId) {
    let Some(s) = sequence(world, owner) else { return };
    let Some(time) = world.sequences.active.get(&owner).map(|p| p.time) else { return };
    let found = s.tracks.iter().enumerate().filter(|(_, t)| !t.muted).find_map(|(i, t)| match &t.kind {
        TrackKind::Cameras { cues } => {
            let n = current(cues, |c| c.time, time)?;
            Some((i, n, cues[n].clone()))
        }
        _ => None,
    });
    let Some((track, index, cue)) = found else { return };
    let game = world.scene.camera;
    let Some(before) = world.sequences.active.get(&owner).map(|p| p.before.unwrap_or(game)) else { return };
    let named = Some(&cue.camera).filter(|name| !name.is_empty());
    let to = named.and_then(|name| target(&world.scene, owner, name)).and_then(|id| camera_of(&world.scene, id, &before));
    let Some(p) = world.sequences.active.get_mut(&owner) else { return };
    p.cues.resize(p.cues.len().max(track + 1), None);
    if p.cues[track] != Some(index) {
        // Blend from what is on the screen.
        p.from = Some(p.from.filter(|_| p.cues[track].is_some()).unwrap_or(game));
        p.cues[track] = Some(index);
    }
    p.before = Some(before);
    let to = to.unwrap_or(before);
    let k = if cue.blend > 0.0 { ((time - cue.time) / cue.blend).clamp(0.0, 1.0) } else { 1.0 };
    let shown = match p.from {
        Some(from) if k < 1.0 => mix(&from, &to, k),
        _ => {
            // The next cue blends from here.
            p.from = Some(to);
            to
        }
    };
    if cue.camera.is_empty() && k >= 1.0 {
        p.before = None;
        p.from = None;
    }
    world.scene.camera = shown;
}

/// Objects as they were before [`preview`].
pub struct Preview {
    /// The picture of the cameras of the sequence.
    pub camera: Option<Camera>,
    objects: Vec<(ObjectId, Object)>,
    models: Vec<(ObjectId, animation::Instance)>,
}

impl Preview {
    /// Puts everything back.
    pub fn restore(self, world: &mut World) {
        for (id, object) in self.objects.into_iter().rev() {
            if let Some(o) = world.scene.get_mut(id) {
                *o = object;
            }
        }
        for (id, instance) in self.models {
            world.animator.instances.insert(id, instance);
            animation::skin(world, id);
        }
    }
}

/// Puts the objects where the sequence of `owner` has them at a time, without sounds and events, until
/// [`Preview::restore`]. The editor shows a moment with it.
pub fn preview(world: &mut World, owner: ObjectId, time: f32) -> Option<Preview> {
    let s = sequence(world, owner)?.clone();
    let mut saved = Preview { camera: None, objects: Vec::new(), models: Vec::new() };
    let mut keep = |world: &World, id: ObjectId, all: bool| {
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let Some(o) = world.scene.get(id) else { continue };
            if !saved.objects.iter().any(|(i, _)| *i == id) {
                saved.objects.push((id, o.clone()));
            }
            if all {
                stack.extend(o.child_ids());
            }
        }
    };
    for track in s.tracks.iter().filter(|t| !t.muted) {
        let Some(id) = target(&world.scene, owner, &track.target) else { continue };
        match track.kind {
            TrackKind::Property { .. } => keep(world, id, false),
            TrackKind::Clips { .. } => {
                // It stays attached: a new copy of its meshes for every picture would be a waste.
                animation::attach(world, id);
                keep(world, id, true);
                if let Some(instance) = world.animator.instance(id)
                    && !saved.models.iter().any(|(i, _)| *i == id)
                {
                    saved.models.push((id, instance.clone()));
                }
            }
            _ => {}
        }
    }
    saved.camera = evaluate(world, owner, &s, time);
    Some(saved)
}

fn evaluate(world: &mut World, owner: ObjectId, s: &Sequence, time: f32) -> Option<Camera> {
    let mut shown = None;
    let game = world.scene.camera;
    for track in s.tracks.iter().filter(|t| !t.muted) {
        let Some(id) = target(&world.scene, owner, &track.target) else { continue };
        match &track.kind {
            TrackKind::Property { property, keys } => {
                if let Some(v) = sample(keys, time) {
                    // A mistake in a track is shown by the editor next to it.
                    let _ = write(world, id, property, &v);
                }
            }
            TrackKind::Clips { cues } => {
                if let Some(cue) = current(cues, |c| c.time, time).map(|n| &cues[n]) {
                    let params = AnimParams { looping: cue.looping, speed: cue.speed, fade: 0.0, restart: true, inertial: false };
                    if animation::play(world, id, &cue.clip, params).is_ok() {
                        let _ = animation::skip(world, id, (time - cue.time) * cue.speed);
                        let at = animation::time(world, id);
                        let _ = animation::seek(world, id, at);
                    }
                }
            }
            TrackKind::Cameras { cues } => {
                if let Some(n) = current(cues, |c| c.time, time) {
                    let see = |n: usize| target(&world.scene, owner, &cues[n].camera).and_then(|id| camera_of(&world.scene, id, &game));
                    let cue = &cues[n];
                    let to = if cue.camera.is_empty() { None } else { see(n) };
                    let k = if cue.blend > 0.0 { ((time - cue.time) / cue.blend).clamp(0.0, 1.0) } else { 1.0 };
                    shown = match (n.checked_sub(1).and_then(see), to) {
                        (Some(from), Some(to)) if k < 1.0 => Some(mix(&from, &to, k)),
                        (_, to) => to,
                    };
                }
            }
            TrackKind::Sounds { .. } | TrackKind::Events { .. } => {}
        }
    }
    shown
}

//! 2D skeletal animation: bones, keyframe animations and the world-space pose of an object's skeleton.
//!
//! A skeleton is loaded from JSON (`Skeleton2d.load("hero.skeleton.json")`), attached to an object
//! (`obj:attach_skeleton2d(skeleton)`) and played (`obj:play_skeleton2d("walk")`). Every frame the pose is computed
//! from the object's XY position and turn; `obj.bones` exposes it, so sprites and shapes can follow the bones.
//! Bones are in canvas coordinates: virtual pixels, Y down.

use std::collections::BTreeMap;

use glam::Vec2;

use spark_types::ObjectId;

/// Most bones one skeleton can have.
pub const MAX_BONES_2D: usize = 128;
/// Shortest key span used when two keys share a time, so interpolation never divides by zero.
const MIN_KEY_SPAN: f32 = 1e-6;

/// One bone in rest pose. Offsets are in the parent's space, angles radians (Y down).
#[derive(Clone, Debug, PartialEq)]
pub struct Bone2d {
    pub name: String,
    /// Index of the parent bone; `None` for a root. A parent always comes before its children.
    pub parent: Option<usize>,
    pub offset: Vec2,
    pub rotation: f32,
    /// Bone length in pixels (for drawing and placing tips; the pose does not need it).
    pub length: f32,
}

/// One key of an animation: an absolute local offset and/or rotation at `time` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Key2d {
    pub time: f32,
    pub offset: Option<Vec2>,
    pub rotation: Option<f32>,
}

/// The keys of one bone.
#[derive(Clone, Debug, PartialEq)]
pub struct Track2d {
    pub bone: usize,
    /// Sorted by time.
    pub keys: Vec<Key2d>,
}

/// One animation.
#[derive(Clone, Debug, PartialEq)]
pub struct Animation2d {
    pub duration: f32,
    pub looped: bool,
    pub tracks: Vec<Track2d>,
}

/// A loaded skeleton: its bones and animations. Cloning is cheap enough to keep per runtime.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skeleton2d {
    pub bones: Vec<Bone2d>,
    pub animations: BTreeMap<String, Animation2d>,
}

/// A bone in world space after the pose was computed this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct BonePose2d {
    pub name: String,
    pub position: Vec2,
    pub rotation: f32,
    pub length: f32,
}

impl BonePose2d {
    /// The end of the bone (where a sprite or a child joint sits).
    pub fn tip(&self) -> Vec2 {
        self.position + Vec2::from_angle(self.rotation) * self.length
    }
}

impl Skeleton2d {
    /// Builds a skeleton from parsed bones and animations. A parent must come before its children, names must be
    /// unique, and every track must name a bone that exists (an error says which one is wrong).
    pub fn from_parts(bones: Vec<Bone2d>, animations: BTreeMap<String, Animation2d>) -> Result<Self, String> {
        if bones.is_empty() {
            return Err("skeleton: needs at least one bone".into());
        }
        if bones.len() > MAX_BONES_2D {
            return Err(format!("skeleton: over {MAX_BONES_2D} bones"));
        }
        for (i, bone) in bones.iter().enumerate() {
            if bone.name.is_empty() || bones[..i].iter().any(|b| b.name == bone.name) {
                return Err(format!("skeleton: bone {i}: names must be non-empty and unique ('{}')", bone.name));
            }
            if let Some(parent) = bone.parent
                && parent >= i
            {
                return Err(format!("skeleton: bone '{}': its parent must be defined before it", bone.name));
            }
            if !bone.offset.is_finite() || !bone.rotation.is_finite() || !bone.length.is_finite() || bone.length < 0.0 {
                return Err(format!("skeleton: bone '{}': offset, rotation and length must be finite, length >= 0", bone.name));
            }
        }
        for (name, animation) in &animations {
            if !animation.duration.is_finite() || animation.duration <= 0.0 {
                return Err(format!("skeleton: animation '{name}': duration must be > 0"));
            }
            for track in &animation.tracks {
                let Some(bone) = bones.get(track.bone) else {
                    return Err(format!("skeleton: animation '{name}': a track names a bone that does not exist"));
                };
                if track.keys.is_empty() {
                    return Err(format!("skeleton: animation '{name}': track '{}' needs at least one key", bone.name));
                }
                if track.keys.windows(2).any(|k| k[0].time > k[1].time) || track.keys[0].time < 0.0 {
                    return Err(format!("skeleton: animation '{name}': keys of '{}' must be sorted by time >= 0", bone.name));
                }
            }
        }
        Ok(Self { bones, animations })
    }

    /// Local offset and rotation of every bone at `time` seconds of an animation; a bone without a track uses its
    /// rest pose. The result is in bone order.
    pub fn locals(&self, animation: Option<&str>, time: f32) -> Vec<(Vec2, f32)> {
        let mut locals: Vec<(Vec2, f32)> = self.bones.iter().map(|b| (b.offset, b.rotation)).collect();
        let Some(animation) = animation.and_then(|n| self.animations.get(n)) else { return locals };
        for track in &animation.tracks {
            let Some(bone) = self.bones.get(track.bone) else { continue };
            locals[track.bone] = sample_track(track, bone, time);
        }
        locals
    }

    /// World-space bones for an object at `origin` turned by `rotation`, playing `animation` at `time`.
    pub fn pose(&self, origin: Vec2, rotation: f32, animation: Option<&str>, time: f32) -> Vec<BonePose2d> {
        let locals = self.locals(animation, time);
        let mut pose: Vec<BonePose2d> = Vec::with_capacity(self.bones.len());
        for (i, bone) in self.bones.iter().enumerate() {
            let (local_offset, local_rotation) = locals[i];
            let (parent_pos, parent_rot) = match bone.parent.and_then(|p| pose.get(p)) {
                Some(parent) => (parent.position, parent.rotation),
                None => (origin, rotation),
            };
            pose.push(BonePose2d {
                name: bone.name.clone(),
                position: parent_pos + Vec2::from_angle(parent_rot).rotate(local_offset),
                rotation: parent_rot + local_rotation,
                length: bone.length,
            });
        }
        pose
    }
}

/// Interpolates one track at `time`; a key that does not name a field keeps the rest pose for that field.
fn sample_track(track: &Track2d, bone: &Bone2d, time: f32) -> (Vec2, f32) {
    let key_offset = |k: &Key2d| k.offset.unwrap_or(bone.offset);
    let key_rotation = |k: &Key2d| k.rotation.unwrap_or(bone.rotation);
    let first = &track.keys[0];
    if time <= first.time {
        return (key_offset(first), key_rotation(first));
    }
    let last = &track.keys[track.keys.len() - 1];
    if time >= last.time {
        return (key_offset(last), key_rotation(last));
    }
    for pair in track.keys.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if time >= a.time && time <= b.time {
            let span = (b.time - a.time).max(MIN_KEY_SPAN);
            let t = ((time - a.time) / span).clamp(0.0, 1.0);
            return (key_offset(a).lerp(key_offset(b), t), key_rotation(a) + (key_rotation(b) - key_rotation(a)) * t);
        }
    }
    (bone.offset, bone.rotation)
}

/// One object's skeleton while it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct SkeletonRuntime2d {
    /// Index into [`Skeletons2d::catalog`].
    pub skeleton: usize,
    /// Name of the animation being played; `None` = rest pose.
    pub animation: Option<String>,
    /// Seconds into the animation.
    pub time: f32,
    /// Playback rate (1 = real time, negative = backwards).
    pub speed: f32,
    pub paused: bool,
    /// World-space bones computed in the animation phase.
    pub pose: Vec<BonePose2d>,
}

/// The skeletons loaded by the game and the ones attached to objects.
#[derive(Debug, Default)]
pub struct Skeletons2d {
    catalog: Vec<Skeleton2d>,
    pub runtimes: BTreeMap<ObjectId, SkeletonRuntime2d>,
}

impl Skeletons2d {
    pub fn remove_object(&mut self, id: ObjectId) {
        self.runtimes.remove(&id);
    }
    /// Adds a loaded skeleton and returns its handle.
    pub fn add(&mut self, skeleton: Skeleton2d) -> usize {
        self.catalog.push(skeleton);
        self.catalog.len() - 1
    }

    pub fn skeleton(&self, index: usize) -> Option<&Skeleton2d> {
        self.catalog.get(index)
    }

    pub fn runtime(&self, owner: ObjectId) -> Option<&SkeletonRuntime2d> {
        self.runtimes.get(&owner)
    }

    pub fn runtime_mut(&mut self, owner: ObjectId) -> Option<&mut SkeletonRuntime2d> {
        self.runtimes.get_mut(&owner)
    }

    pub fn attach(&mut self, owner: ObjectId, skeleton: usize) -> Result<(), String> {
        if self.catalog.get(skeleton).is_none() {
            return Err("skeleton handle is not loaded".into());
        }
        self.runtimes
            .insert(owner, SkeletonRuntime2d { skeleton, animation: None, time: 0.0, speed: 1.0, paused: false, pose: Vec::new() });
        Ok(())
    }

    pub fn detach(&mut self, owner: ObjectId) -> bool {
        self.runtimes.remove(&owner).is_some()
    }

    /// Plays an animation from the start; an unknown name is an error and changes nothing.
    pub fn play(&mut self, owner: ObjectId, animation: Option<&str>) -> Result<(), String> {
        let runtime = self.runtimes.get(&owner).ok_or("the object has no skeleton")?;
        let skeleton = self.catalog.get(runtime.skeleton).ok_or("skeleton handle is not loaded")?;
        if let Some(name) = animation
            && !skeleton.animations.contains_key(name)
        {
            return Err(format!("no animation '{name}'"));
        }
        let runtime = self.runtimes.get_mut(&owner).ok_or("the object has no skeleton")?;
        runtime.animation = animation.map(str::to_string);
        runtime.time = 0.0;
        Ok(())
    }

    pub fn clear(&mut self) {
        self.runtimes.clear();
        self.catalog.clear();
    }

    pub fn update_runtime(&mut self, owner: ObjectId, origin: Vec2, rotation: f32, dt: f32) {
        let Some(runtime) = self.runtimes.get_mut(&owner) else { return };
        let Some(skeleton) = self.catalog.get(runtime.skeleton) else { return };
        if !runtime.paused {
            runtime.time += dt * runtime.speed;
            if let Some(animation) = runtime.animation.as_ref().and_then(|n| skeleton.animations.get(n))
                && animation.duration > 0.0
            {
                if animation.looped {
                    runtime.time = runtime.time.rem_euclid(animation.duration);
                } else {
                    runtime.time = runtime.time.clamp(0.0, animation.duration);
                }
            }
        }
        runtime.pose = skeleton.pose(origin, rotation, runtime.animation.as_deref(), runtime.time);
    }
}

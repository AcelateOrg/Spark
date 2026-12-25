//! A sound that belongs to an object: the `sound` component.

use std::collections::BTreeMap;

use spark_reflect::Reflect;

use super::{FalloffShape, Reach, SoundId, SoundSource, event};
use crate::scene::ObjectId;
use crate::world::World;

/// The `sound` component. With the name of a sound event the event says how it sounds, and only the volume and the
/// pitch here are applied on top.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SoundEmitter {
    /// A file, or the name of a sound event.
    #[reflect(asset = "sound")]
    pub sound: String,
    /// Starts with the scene.
    pub autoplay: bool,
    pub looping: bool,
    #[reflect(range = 0.0..=100.0, clamp, step = 0.05)]
    pub volume: f32,
    #[reflect(range = 0.01..=100.0, clamp, step = 0.05)]
    pub pitch: f32,
    /// Silent from here on; 0 = heard everywhere.
    #[reflect(range = 0.0..=100000.0, clamp, unit = "m", step = 0.5)]
    pub range: f32,
    /// Full volume up to here.
    #[reflect(range = 0.0..=100000.0, clamp, unit = "m", step = 0.5)]
    pub near: f32,
    pub falloff: FalloffShape,
    /// Mixer bus; empty = none.
    pub bus: String,
    /// Who is heard when there are too many, 0..1.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub priority: f32,
    pub occlusion: bool,
    /// Behind a wall it comes around the corner.
    pub bend: bool,
    pub doppler: bool,
    pub hrtf: bool,
}

impl Default for SoundEmitter {
    fn default() -> Self {
        Self {
            sound: String::new(),
            autoplay: true,
            looping: true,
            volume: 1.0,
            pitch: 1.0,
            range: 20.0,
            near: 1.0,
            falloff: FalloffShape::Smooth,
            bus: String::new(),
            priority: 0.5,
            occlusion: false,
            bend: false,
            doppler: false,
            hrtf: false,
        }
    }
}

#[derive(Debug)]
struct Live {
    spec: SoundEmitter,
    sound: Option<SoundId>,
}

/// What the `sound` components play.
#[derive(Debug, Default)]
pub struct Emitters {
    live: BTreeMap<ObjectId, Live>,
}

/// Seconds a component takes to fall silent.
const STOP_FADE: f32 = 0.05;

/// Plays the sound of an object from the start.
pub fn play(world: &mut World, id: ObjectId) -> Result<(), String> {
    let spec = world.scene.get(id).and_then(|o| o.sound.clone()).ok_or("the object has no sound")?;
    stop(world, id, STOP_FADE);
    let sound = if spec.sound.is_empty() { Ok(None) } else { start(world, id, &spec) };
    let live = Live { spec, sound: sound.as_ref().ok().copied().flatten() };
    world.emitters.live.insert(id, live);
    sound.map(|_| ())
}

fn start(world: &mut World, id: ObjectId, spec: &SoundEmitter) -> Result<Option<SoundId>, String> {
    let Some(mut shot) = event::shot(world, &spec.sound) else { return Ok(None) };
    shot.params.volume *= spec.volume;
    shot.params.pitch *= spec.pitch;
    if shot.event.is_none() {
        let p = &mut shot.params;
        (p.looped, p.priority) = (spec.looping, spec.priority);
        (p.occlusion, p.bend, p.doppler, p.hrtf) = (spec.occlusion || spec.bend, spec.bend, spec.doppler, spec.hrtf);
        p.bus = (!spec.bus.is_empty()).then(|| world.audio.bus(&spec.bus));
        shot.reach = Reach { range: spec.range, near: spec.near, falloff: spec.falloff.into() };
    }
    let place = (shot.reach.range > 0.0).then_some(SoundSource::Object(id));
    event::play(world, shot, place).map(Some)
}

pub fn stop(world: &mut World, id: ObjectId, fade: f32) {
    if let Some(sound) = world.emitters.live.get_mut(&id).and_then(|l| l.sound.take()) {
        world.audio.stop(sound, fade);
    }
}

/// The sound an object plays now.
pub fn playing(world: &World, id: ObjectId) -> Option<SoundId> {
    world.emitters.live.get(&id)?.sound.filter(|&s| world.audio.is_playing(s))
}

/// Starts the sounds of new objects, follows changes and stops what is gone.
pub fn update(world: &mut World) {
    let owners: Vec<ObjectId> = world.scene.runtime_objects().filter(|(_, o)| o.sound.is_some()).map(|(id, _)| id).collect();
    if owners.is_empty() && world.emitters.live.is_empty() {
        return;
    }
    let gone: Vec<ObjectId> =
        world.emitters.live.keys().filter(|&&id| world.scene.get(id).is_none_or(|o| o.sound.is_none())).copied().collect();
    for id in gone {
        stop(world, id, STOP_FADE);
        world.emitters.live.remove(&id);
    }
    for id in owners {
        let Some(spec) = world.scene.get(id).and_then(|o| o.sound.as_ref()) else { continue };
        let wanted = match world.emitters.live.get(&id) {
            None => spec.autoplay,
            Some(live) if live.spec == *spec => continue,
            // Another volume or pitch goes on where it is, everything else begins again.
            Some(live) => {
                let (volume, pitch) = (spec.volume, spec.pitch);
                let same = SoundEmitter { volume, pitch, ..live.spec.clone() } == *spec;
                if let (true, Some(sound)) = (same, live.sound) {
                    let old = (live.spec.volume.max(1e-6), live.spec.pitch);
                    let spec = spec.clone();
                    world.audio.scale(sound, volume / old.0, pitch / old.1);
                    if let Some(live) = world.emitters.live.get_mut(&id) {
                        live.spec = spec;
                    }
                    continue;
                }
                playing(world, id).is_some() || (spec.autoplay && !live.spec.autoplay)
            }
        };
        if wanted {
            if let Err(e) = play(world, id) {
                log::error!("the sound of '{}': {e}", world.scene.get(id).map_or("", |o| o.name.as_str()));
            }
        } else {
            let live = Live { spec: spec.clone(), sound: None };
            stop(world, id, STOP_FADE);
            world.emitters.live.insert(id, live);
        }
    }
}

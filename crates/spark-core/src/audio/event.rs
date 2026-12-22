//! Sounds with a name: several recordings that take turns, a little different every time. They are written in
//! `sounds.toml` or by a script.

use std::collections::BTreeMap;

use spark_reflect::{Reflect, ReflectEnum, Value};

use super::{FalloffShape, PlayParams, Reach, SoundId, SoundSource};
use crate::world::World;

/// File with the sounds of a project.
pub const FILE: &str = "sounds.toml";
const MAX_EVENTS: usize = 4096;
const MAX_FILES: usize = 64;

/// Which recording is next.
#[derive(Clone, Copy, Debug, Default, PartialEq, ReflectEnum)]
pub enum Pick {
    /// All of them in a random order, then again; never the same one twice in a row.
    #[default]
    #[reflect(name = "shuffle")]
    Shuffle,
    #[reflect(name = "random")]
    Random,
    #[reflect(name = "order")]
    Order,
}

/// One recording.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SoundFile {
    pub path: String,
    #[reflect(range = 0.0..=100.0, clamp)]
    pub volume: f32,
    #[reflect(range = 0.01..=100.0, clamp)]
    pub pitch: f32,
    /// How often it comes with `pick = "random"`, against the others.
    #[reflect(range = 0.0..=1000.0, clamp)]
    pub weight: f32,
}

impl Default for SoundFile {
    fn default() -> Self {
        Self { path: String::new(), volume: 1.0, pitch: 1.0, weight: 1.0 }
    }
}

/// A sound with a name.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SoundEvent {
    pub files: Vec<SoundFile>,
    pub pick: Pick,
    /// Volume and pitch are taken from these ranges, anew every time.
    pub volume: [f32; 2],
    pub pitch: [f32; 2],
    /// Mixer bus; empty = none.
    pub bus: String,
    #[reflect(range = 0.01..=100000.0, clamp, unit = "m")]
    pub range: f32,
    #[reflect(range = 0.0..=100000.0, clamp, unit = "m")]
    pub near: f32,
    pub falloff: FalloffShape,
    pub looping: bool,
    #[reflect(range = 0.0..=60.0, clamp, unit = "s")]
    pub fade_in: f32,
    /// Who is heard when there are too many, 0..1.
    #[reflect(range = 0.0..=1.0, clamp)]
    pub priority: f32,
    pub occlusion: bool,
    /// Behind a wall it comes around the corner.
    pub bend: bool,
    pub doppler: bool,
    pub hrtf: bool,
    /// Most of them at once; 0 = any number.
    pub limit: u32,
    /// At the limit the oldest one makes room; false = the new one is not played.
    pub steal: bool,
    /// Seconds before it can be played again.
    #[reflect(range = 0.0..=3600.0, clamp, unit = "s")]
    pub cooldown: f32,
    /// What a player who cannot hear it reads: a text or the key of one. Empty = nothing.
    pub caption: String,
    /// Who says the caption.
    pub speaker: String,
    /// Spoken: played in the language of the game (see [`crate::locale::Locale::asset`]), with the subtitles of the
    /// `.srt` or `.vtt` file next to it.
    pub voice: bool,
}

impl Default for SoundEvent {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            pick: Pick::Shuffle,
            volume: [1.0; 2],
            pitch: [1.0; 2],
            bus: String::new(),
            range: 20.0,
            near: 0.0,
            falloff: FalloffShape::Smooth,
            looping: false,
            fade_in: 0.0,
            priority: 0.5,
            occlusion: false,
            bend: false,
            doppler: false,
            hrtf: false,
            limit: 0,
            steal: true,
            cooldown: 0.0,
            caption: String::new(),
            speaker: String::new(),
            voice: false,
        }
    }
}

#[derive(Debug)]
struct Entry {
    event: SoundEvent,
    /// Recordings of this round that were not played yet.
    left: Vec<usize>,
    last: usize,
    live: Vec<SoundId>,
    ready_at: f64,
}

/// The sounds of a world by name.
#[derive(Debug, Default)]
pub struct SoundEvents {
    list: BTreeMap<String, Entry>,
    dice: u64,
}

/// A sound about to be played.
#[derive(Clone, Debug, Default)]
pub struct Shot {
    pub path: String,
    pub params: PlayParams,
    pub reach: Reach,
    /// The event it came from.
    pub event: Option<String>,
    pub caption: String,
    pub speaker: String,
    pub voice: bool,
}

impl SoundEvent {
    /// From a table: `files` may be one path or a list of paths and tables, `volume` and `pitch` a number or a range.
    pub fn read(table: &Value) -> Result<Self, String> {
        let Value::Map(fields) = table else { return Err("expected a table: { files = {...} }".into()) };
        let mut out = Self::default();
        for (key, value) in fields {
            let value = match (key.as_str(), value) {
                ("files", Value::List(list)) => Value::List(list.iter().map(file).collect()),
                ("files", one) => Value::List(vec![file(one)]),
                ("volume" | "pitch", v) => span(v).ok_or_else(|| format!("{key}: expected a number or {{ min, max }}"))?,
                _ => value.clone(),
            };
            let key = if key == "loop" { "looping" } else { key };
            out.set(key, value).map_err(|e| e.to_string())?;
        }
        if out.files.is_empty() || out.files.len() > MAX_FILES || out.files.iter().any(|f| f.path.is_empty()) {
            return Err(format!("files: expected 1 to {MAX_FILES} paths"));
        }
        Ok(out)
    }
}

fn file(v: &Value) -> Value {
    match v {
        Value::Str(path) => Value::Map(vec![("path".into(), Value::Str(path.clone()))]),
        other => other.clone(),
    }
}

fn span(v: &Value) -> Option<Value> {
    let number = |v: &Value| match v {
        Value::Float(f) => Some(*f as f32),
        Value::Int(i) => Some(*i as f32),
        _ => None,
    };
    let [a, b] = match v {
        Value::List(l) if l.len() == 2 => [number(&l[0])?, number(&l[1])?],
        Value::Vec2(v) => *v,
        v => [number(v)?; 2],
    };
    (a.is_finite() && b.is_finite() && a >= 0.0 && b >= 0.0).then(|| Value::Vec2([a.min(b), a.max(b)]))
}

impl SoundEvents {
    pub fn get(&self, name: &str) -> Option<&SoundEvent> {
        self.list.get(name).map(|e| &e.event)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.list.keys().map(String::as_str)
    }

    pub fn define(&mut self, name: &str, event: SoundEvent) -> Result<(), String> {
        if name.is_empty() || name.len() > 128 {
            return Err("a sound needs a name of at most 128 bytes".into());
        }
        if self.list.len() >= MAX_EVENTS && !self.list.contains_key(name) {
            return Err(format!("more than {MAX_EVENTS} sounds"));
        }
        self.list.insert(name.into(), Entry { event, left: Vec::new(), last: usize::MAX, live: Vec::new(), ready_at: 0.0 });
        Ok(())
    }

    /// Adds what a file says: a table for every sound.
    pub fn read(&mut self, text: &str) -> Result<(), String> {
        for (name, table) in crate::surface::tables(text)? {
            let event = SoundEvent::read(&table).map_err(|e| format!("{name}: {e}"))?;
            self.define(&name, event)?;
        }
        Ok(())
    }

    /// 0..1. It has dice of its own: a sound must not change what `math.random` gives a game.
    fn roll(&mut self) -> f32 {
        self.dice = self.dice.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.dice;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn next_file(&mut self, name: &str) -> Option<usize> {
        let dice = self.roll();
        let e = self.list.get_mut(name)?;
        let count = e.event.files.len();
        let i = match e.event.pick {
            Pick::Order => e.last.wrapping_add(1) % count,
            Pick::Random => {
                let total: f32 = e.event.files.iter().map(|f| f.weight).sum();
                let mut at = dice * total;
                e.event.files.iter().position(|f| {
                    at -= f.weight;
                    at < 0.0
                })?
            }
            Pick::Shuffle => {
                if e.left.is_empty() {
                    e.left = (0..count).collect();
                }
                let choice: Vec<usize> = (0..e.left.len()).filter(|&k| count == 1 || e.left[k] != e.last).collect();
                let k = choice.get((dice * choice.len() as f32) as usize).copied().unwrap_or(0);
                e.left.swap_remove(k)
            }
        };
        e.last = i;
        Some(i)
    }
}

/// What a name or a path sounds like now. `None`: it is not its turn (a cooldown, a limit).
pub fn shot(world: &mut World, name: &str) -> Option<Shot> {
    if !world.audio.events.list.contains_key(name) {
        return Some(Shot { path: name.into(), ..Default::default() });
    }
    let now = world.time.elapsed;
    let audio = &mut world.audio;
    let mut live = std::mem::take(&mut audio.events.list.get_mut(name)?.live);
    live.retain(|&id| audio.is_playing(id));
    let e = &audio.events.list[name];
    let full = e.event.limit > 0 && live.len() >= e.event.limit as usize;
    let refused = now < e.ready_at || (full && !e.event.steal);
    if full && !refused {
        audio.stop(live.remove(0), 0.05);
    }
    audio.events.list.get_mut(name)?.live = live;
    if refused {
        return None;
    }
    let file = audio.events.next_file(name)?;
    let (a, b) = (audio.events.roll(), audio.events.roll());
    let e = audio.events.list.get_mut(name)?;
    e.ready_at = now + f64::from(e.event.cooldown);
    let e = e.event.clone();
    let bus = (!e.bus.is_empty()).then(|| audio.bus(&e.bus));
    let within = |[low, high]: [f32; 2], t: f32| low + (high - low) * t;
    let file = &e.files[file];
    Some(Shot {
        path: file.path.clone(),
        params: PlayParams {
            bus,
            volume: within(e.volume, a) * file.volume,
            pitch: (within(e.pitch, b) * file.pitch).max(0.01),
            looped: e.looping,
            fade_in: e.fade_in,
            hrtf: e.hrtf,
            occlusion: e.occlusion || e.bend,
            bend: e.bend,
            doppler: e.doppler,
            priority: e.priority,
            ..Default::default()
        },
        reach: Reach { range: e.range, near: e.near, falloff: e.falloff.into() },
        event: Some(name.into()),
        caption: e.caption.clone(),
        speaker: e.speaker.clone(),
        voice: e.voice,
    })
}

/// Plays a shot, somewhere or everywhere.
pub fn play(world: &mut World, mut shot: Shot, at: Option<SoundSource>) -> Result<SoundId, String> {
    if shot.voice {
        shot.path = world.locale.asset(&world.assets, &shot.path);
    }
    let path = world.assets.resolve(&shot.path)?;
    if !crate::vfs::is_file(&path) {
        return Err(format!("file not found: '{}' (looked at {})", shot.path, path.display()));
    }
    let range = shot.reach.range;
    let id = match at {
        Some(source) => {
            let place = match source {
                SoundSource::Object(o) if !world.scene.contains(o) => return Err("the object it comes from is gone".into()),
                SoundSource::Object(o) => world.scene.world_position(o),
                SoundSource::Point(p) => p,
            };
            let id = world.audio.play_at(path, shot.params, source, range);
            world.audio.set_reach(id, shot.reach);
            world.audio.note_position(id, place);
            id
        }
        None => {
            // These need a place.
            (shot.params.hrtf, shot.params.occlusion, shot.params.doppler) = (false, false, false);
            world.audio.play(path, shot.params)
        }
    };
    if let Some(e) = shot.event.and_then(|name| world.audio.events.list.get_mut(&name)) {
        e.live.push(id);
    }
    if !shot.caption.is_empty() {
        crate::subtitles::caption(world, shot.caption, shot.speaker, id, at.map(|source| (source, range)));
    } else if shot.voice {
        crate::subtitles::beside(world, &shot.path, shot.speaker, id, at);
    }
    Ok(id)
}

/// Reads the sounds of the project again. No file means none.
pub fn load(world: &mut World) -> Result<(), String> {
    let mut events = SoundEvents::default();
    let path = world.assets.root.join(FILE);
    let read = if crate::vfs::is_file(&path) {
        crate::vfs::read_string(&path).map_err(|e| e.to_string()).and_then(|text| events.read(&text))
    } else {
        Ok(())
    };
    world.audio.events = events;
    read.map_err(|e| format!("{FILE}: {e}"))
}

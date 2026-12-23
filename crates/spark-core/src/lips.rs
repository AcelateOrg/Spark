//! Lips that follow speech: what is heard becomes six mouth shapes, and those move the morph targets of a face or its jaw.
//!
//! A recording is analysed as a whole the first time it is spoken; a live voice as it comes in. The shapes come from the
//! sound itself (loudness, the two lowest resonances of the mouth, hiss), so no text and no language is needed.

use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use glam::{Quat, Vec3};

use crate::audio::SoundId;
use crate::scene::ObjectId;
use crate::world::World;

/// How much of each shape the mouth has, in the order of [`SHAPES`].
pub type Mouth = [f32; 6];
/// Wide open, half open and wide, a smile, round, pursed, teeth together.
pub const SHAPES: [&str; 6] = ["aa", "ee", "ih", "oh", "ou", "ss"];

/// Samples a second everything is analysed at.
const RATE: u32 = 16_000;
/// Samples from one look to the next (20 ms) and of one look.
const HOP: usize = 320;
const WINDOW: usize = 512;
/// Coefficients of the mouth as a tube.
const ORDER: usize = 14;
/// Seconds the lips need: slower than the sound, and a bit ahead of it, as in a real face.
const SMOOTH: f32 = 0.045;
const AHEAD: f64 = 0.04;
/// Recordings whose shapes are kept.
const KEPT: usize = 256;

/// Average samples of any rate down (or lines up) to [`RATE`].
struct Down {
    step: f64,
    at: f64,
    sum: f32,
    count: u32,
}

impl Down {
    fn new(rate: u32) -> Self {
        Self { step: f64::from(rate) / f64::from(RATE), at: 0.0, sum: 0.0, count: 0 }
    }

    fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        for &x in samples {
            (self.sum, self.count) = (self.sum + x, self.count + 1);
            self.at += 1.0;
            while self.at >= self.step {
                self.at -= self.step;
                out.push(if self.count > 0 { self.sum / self.count as f32 } else { x });
                (self.sum, self.count) = (0.0, 0);
            }
        }
    }
}

/// Turns sound into mouth shapes, piece by piece.
pub struct Ear {
    down: Down,
    waiting: Vec<f32>,
    /// Loudest lately: a whisper opens the mouth as well.
    peak: f32,
}

impl Ear {
    pub fn new(rate: u32) -> Self {
        Self { down: Down::new(rate.max(1)), waiting: Vec::new(), peak: 0.02 }
    }

    /// One [`Mouth`] for every 20 ms that are complete.
    pub fn hear(&mut self, samples: &[f32], out: &mut Vec<Mouth>) {
        self.down.push(samples, &mut self.waiting);
        let mut at = 0;
        while at + WINDOW <= self.waiting.len() {
            let look = &self.waiting[at..at + WINDOW];
            let loud = (look.iter().map(|s| s * s).sum::<f32>() / WINDOW as f32).sqrt();
            self.peak = loud.max(self.peak * 0.998).max(0.01);
            out.push(shape(look, loud / self.peak));
            at += HOP;
        }
        self.waiting.drain(..at);
    }
}

/// The shapes of a whole recording, one every 20 ms.
pub fn analyse(samples: &[f32], rate: u32) -> Vec<Mouth> {
    let mut out = Vec::with_capacity(samples.len() / (rate.max(1) as usize / 50).max(1) + 2);
    let mut ear = Ear::new(rate);
    // The first word is measured against the loudest one, not against silence.
    ear.peak = samples.chunks(4096).map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt()).fold(0.01, f32::max) * 0.7;
    ear.hear(samples, &mut out);
    out
}

/// First and second resonance (Hz) of the vowels, for the first five of [`SHAPES`].
const VOWELS: [(f32, f32); 5] = [(850.0, 1350.0), (560.0, 1950.0), (330.0, 2550.0), (560.0, 1000.0), (350.0, 1250.0)];

fn shape(look: &[f32], loud: f32) -> Mouth {
    let mut mouth = Mouth::default();
    // Quieter than a fourteenth of the loudest: closed.
    let open = ((loud - 0.07) / 0.5).clamp(0.0, 1.0).sqrt();
    if open <= 0.0 {
        return mouth;
    }
    // Highs raised as the lips swallow them, edges faded.
    let mut x = [0.0f32; WINDOW];
    let mut last = look[0];
    for (i, (o, &s)) in x.iter_mut().zip(look).enumerate() {
        *o = (s - 0.95 * last) * (0.54 - 0.46 * (TAU * i as f32 / (WINDOW - 1) as f32).cos());
        last = s;
    }
    // Hiss: neighbours differ more than they agree.
    let plain: f32 = look.iter().map(|s| s * s).sum::<f32>().max(1e-9);
    let agree: f32 = look.windows(2).map(|w| w[0] * w[1]).sum::<f32>() / plain;
    let hiss = ((0.35 - agree) / 0.5).clamp(0.0, 1.0);
    mouth[5] = open * hiss;
    let Some((f1, f2)) = resonances(&x) else {
        mouth[1] = open * (1.0 - hiss) * 0.5;
        return mouth;
    };
    let far = |(a, b): (f32, f32)| ((f1 / a).log2() / 0.35).powi(2) + ((f2 / b).log2() / 0.3).powi(2);
    let near = VOWELS.map(|v| (-0.5 * far(v)).exp());
    // Between all of them: a mouth half open.
    let total = near.iter().sum::<f32>().max(0.15);
    for (m, n) in mouth.iter_mut().zip(near) {
        *m = open * (1.0 - hiss) * n / total;
    }
    mouth
}

/// The two lowest peaks of what the mouth lets through (linear prediction).
fn resonances(x: &[f32; WINDOW]) -> Option<(f32, f32)> {
    let mut r = [0.0f32; ORDER + 1];
    for (lag, r) in r.iter_mut().enumerate() {
        *r = x[lag..].iter().zip(x).map(|(a, b)| a * b).sum();
    }
    if r[0] < 1e-9 {
        return None;
    }
    r[0] *= 1.0001;
    let mut a = [0.0f32; ORDER + 1];
    a[0] = 1.0;
    let mut error = r[0];
    for i in 1..=ORDER {
        let k = -(0..i).map(|j| a[j] * r[i - j]).sum::<f32>() / error;
        let old = a;
        for j in 1..=i {
            a[j] = old[j] + k * old[i - j];
        }
        error *= 1.0 - k * k;
        if error <= 0.0 {
            return None;
        }
    }
    // Loudness of the tube every 40 Hz from 200 to 3400.
    const STEP: f32 = 40.0;
    let level = |i: usize| {
        let w = TAU * (200.0 + i as f32 * STEP) / RATE as f32;
        let (mut re, mut im) = (0.0, 0.0);
        for (k, a) in a.iter().enumerate() {
            let (s, c) = (w * k as f32).sin_cos();
            re += a * c;
            im -= a * s;
        }
        1.0 / (re * re + im * im).max(1e-12)
    };
    let curve: [f32; 81] = std::array::from_fn(level);
    let mut peaks = (1..80).filter(|&i| curve[i] > curve[i - 1] && curve[i] >= curve[i + 1]).map(|i| 200.0 + i as f32 * STEP);
    let f1 = peaks.next().filter(|f| *f < 1100.0)?;
    // Two that melted into one.
    let f2 = peaks.next().filter(|f| *f < 3000.0).unwrap_or(f1 * 1.6);
    Some((f1, f2))
}

/// A voice as it comes in; the writer is on the audio thread.
#[derive(Clone)]
pub struct Live(Arc<Mutex<(Ear, Vec<Mouth>)>>);

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Live")
    }
}

impl Live {
    pub fn new(rate: u32) -> Self {
        Self(Arc::new(Mutex::new((Ear::new(rate), Vec::new()))))
    }

    pub fn hear(&self, samples: &[f32]) {
        let mut live = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (ear, out) = &mut *live;
        out.clear();
        ear.hear(samples, out);
    }

    fn now(&self) -> Mouth {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1.last().copied().unwrap_or_default()
    }
}

/// What a mouth speaks.
#[derive(Clone, Debug)]
pub enum Speech {
    /// A sound that plays, and its file.
    Sound(SoundId, PathBuf),
    Live(Live),
    /// The microphone of this player.
    Microphone,
}

/// How a mouth moves.
#[derive(Clone, Debug, PartialEq)]
pub struct Lips {
    /// 1 = as heard.
    pub strength: f32,
    /// Morph targets by shape, instead of the ones found by their names.
    pub targets: BTreeMap<String, String>,
    /// A bone that opens by so many degrees around an axis of its own.
    pub jaw: Option<(String, f32, Vec3)>,
}

impl Default for Lips {
    fn default() -> Self {
        Self { strength: 1.0, targets: BTreeMap::new(), jaw: None }
    }
}

#[derive(Debug)]
struct Speaker {
    speech: Speech,
    /// Seconds since it began, for a run without an output.
    elapsed: f64,
    ended: bool,
    ear: Option<Live>,
    mouth: Mouth,
    strength: f32,
    /// Node, target, shape, share.
    morphs: Vec<(usize, usize, usize, f32)>,
    jaw: Option<(usize, f32, Vec3)>,
}

type Track = Arc<Mutex<Option<Vec<Mouth>>>>;
/// Reads a sound file: samples of one channel and their rate.
pub type Decoder = fn(&Path) -> Option<(Vec<f32>, u32)>;

/// Everybody who speaks.
#[derive(Debug, Default)]
pub struct Speakers {
    all: BTreeMap<ObjectId, Speaker>,
    tracks: BTreeMap<PathBuf, Track>,
    decoder: Option<Decoder>,
}

impl Speakers {
    pub fn set_decoder(&mut self, decoder: Decoder) {
        self.decoder = Some(decoder);
    }

    /// The shapes of a file, as soon as they are known. A game that is seen goes on while they are made.
    fn track(&mut self, path: &Path, wait: bool) -> Option<Track> {
        if let Some(t) = self.tracks.get(path) {
            return Some(t.clone());
        }
        let decoder = self.decoder?;
        if self.tracks.len() >= KEPT {
            self.tracks.pop_first();
        }
        let track = Track::default();
        self.tracks.insert(path.to_path_buf(), track.clone());
        let (path, out) = (path.to_path_buf(), track.clone());
        let work = move || {
            let made = decoder(&path).map(|(samples, rate)| analyse(&samples, rate)).unwrap_or_default();
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(made);
        };
        if wait || cfg!(target_arch = "wasm32") {
            work();
        } else if let Err(e) = std::thread::Builder::new().name("spark-lips".into()).spawn(work) {
            log::warn!("no thread for the lips: {e}");
        }
        Some(track)
    }

    /// Another scene: nobody speaks any more. What is known about the files stays.
    pub fn forget(&mut self) {
        self.all.clear();
    }

    /// The shapes a mouth has now.
    pub fn mouth(&self, id: ObjectId) -> Option<Mouth> {
        self.all.get(&id).map(|s| s.mouth)
    }

    pub fn is_speaking(&self, id: ObjectId) -> bool {
        self.all.get(&id).is_some_and(|s| !s.ended)
    }
}

/// Names of the targets that make a shape, in lower case without `_`, `-`, spaces and dots, and how far they go: VRM and
/// MMD vowels, the visemes of Oculus and Ready Player Me, and the muscles of ARKit.
const KNOWN: [&[(&str, f32)]; 6] = [
    &[("visemeaa", 1.0), ("aa", 1.0), ("a", 1.0), ("moutha", 1.0), ("vrca", 1.0), ("fclmtha", 1.0), ("あ", 1.0), ("jawopen", 0.75)],
    &[
        ("visemee", 1.0),
        ("ee", 1.0),
        ("e", 1.0),
        ("mouthe", 1.0),
        ("fclmthe", 1.0),
        ("え", 1.0),
        ("jawopen", 0.35),
        ("mouthstretchleft", 0.4),
        ("mouthstretchright", 0.4),
    ],
    &[
        ("visemei", 1.0),
        ("visemeih", 1.0),
        ("ih", 1.0),
        ("i", 1.0),
        ("mouthi", 1.0),
        ("fclmthi", 1.0),
        ("い", 1.0),
        ("jawopen", 0.15),
        ("mouthsmileleft", 0.4),
        ("mouthsmileright", 0.4),
    ],
    &[
        ("visemeo", 1.0),
        ("visemeoh", 1.0),
        ("oh", 1.0),
        ("o", 1.0),
        ("moutho", 1.0),
        ("fclmtho", 1.0),
        ("お", 1.0),
        ("jawopen", 0.4),
        ("mouthfunnel", 0.8),
    ],
    &[
        ("visemeu", 1.0),
        ("visemeou", 1.0),
        ("ou", 1.0),
        ("u", 1.0),
        ("mouthu", 1.0),
        ("fclmthu", 1.0),
        ("う", 1.0),
        ("jawopen", 0.15),
        ("mouthpucker", 0.9),
    ],
    &[("visemess", 1.0), ("ss", 1.0), ("jawopen", 0.05), ("mouthstretchleft", 0.3), ("mouthstretchright", 0.3)],
];
/// How far a jaw bone opens for a shape.
const JAW: Mouth = [1.0, 0.5, 0.25, 0.6, 0.25, 0.1];

fn plain(name: &str) -> String {
    // Blender keeps the mesh in front of the key: "Face.M_F00_A".
    let name = name.rsplit_once("blendShape1.").map_or(name, |(_, n)| n);
    name.chars().filter(|c| !matches!(c, '_' | '-' | ' ' | '.')).flat_map(char::to_lowercase).collect()
}

/// Makes the mouth of a model say something; anything it said before ends.
pub fn speak(world: &mut World, id: ObjectId, speech: Speech, lips: &Lips) -> Result<(), String> {
    if !crate::animation::attach(world, id) {
        return Err("the object is not a model".into());
    }
    let inst = world.animator.instance(id).ok_or("the object is not a model")?;
    let model = world.assets.model(inst.model).ok_or("the model was unloaded")?;
    let mut morphs = Vec::new();
    let mut names = Vec::new();
    for (n, node) in model.nodes.iter().enumerate() {
        let Some(part) = node.mesh.and_then(|m| model.meshes.get(m)).and_then(|parts| parts.first()) else { continue };
        for (t, target) in part.morph_targets.iter().enumerate() {
            names.push(target.name.as_str());
            for (s, shape) in SHAPES.iter().enumerate() {
                let share = match lips.targets.get(*shape) {
                    Some(name) => (*name == target.name).then_some(1.0),
                    None if lips.targets.is_empty() => {
                        let name = plain(&target.name);
                        KNOWN[s].iter().find(|(known, _)| *known == name).map(|(_, share)| *share)
                    }
                    None => None,
                };
                morphs.extend(share.map(|share| (n, t, s, share)));
            }
        }
    }
    if let Some((shape, name)) = lips.targets.iter().find(|(_, name)| !names.contains(&name.as_str())) {
        return Err(format!("no morph target '{name}' for {shape} (the model has: {})", names.join(", ")));
    }
    let jaw = match &lips.jaw {
        None => None,
        Some((bone, degrees, axis)) => {
            let node = model.nodes.iter().position(|n| n.name == *bone).ok_or_else(|| format!("no bone '{bone}'"))?;
            Some((node, degrees.to_radians(), axis.normalize_or(Vec3::X)))
        }
    };
    if morphs.is_empty() && jaw.is_none() {
        return Err(match names.is_empty() {
            true => "the model has no morph targets: name the bone of the jaw (jaw = \"...\")".into(),
            false => format!("none of the morph targets has a known name: say which is which with `targets` ({})", names.join(", ")),
        });
    }
    let ear = matches!(speech, Speech::Microphone).then(|| Live::new(crate::audio::microphone::RATE));
    let mouth = world.speakers.mouth(id).unwrap_or_default();
    let strength = lips.strength;
    world.speakers.all.insert(id, Speaker { speech, elapsed: 0.0, ended: false, ear, mouth, strength, morphs, jaw });
    Ok(())
}

/// Closes the mouth.
pub fn hush(world: &mut World, id: ObjectId) {
    if let Some(s) = world.speakers.all.get_mut(&id) {
        s.ended = true;
    }
}

/// Once a frame, before the animation.
pub fn update(world: &mut World, dt: f32) {
    if world.speakers.all.is_empty() {
        return;
    }
    let mut speakers = std::mem::take(&mut world.speakers);
    let seen = world.audio.has_backend();
    let mut all = std::mem::take(&mut speakers.all);
    all.retain(|&id, s| {
        let Some(inst) = world.animator.instances.get_mut(&id) else { return false };
        let mut target = Mouth::default();
        if !s.ended {
            match &s.speech {
                Speech::Live(live) => target = live.now(),
                Speech::Microphone => {
                    if let Some(ear) = s.ear.as_ref().filter(|_| world.audio.hearing.is_open()) {
                        if !world.audio.hearing.fresh().is_empty() {
                            ear.hear(world.audio.hearing.fresh());
                        }
                        target = ear.now();
                    }
                }
                Speech::Sound(sound, path) => {
                    let track = speakers.track(path, !seen);
                    let at = world.audio.progress(*sound).map_or(s.elapsed, |p| p.0);
                    if let Some(track) = &track
                        && let Some(track) = &*track.lock().unwrap_or_else(|e| e.into_inner())
                    {
                        let i = ((at + AHEAD) * f64::from(RATE) / HOP as f64) as usize;
                        target = track.get(i).copied().unwrap_or_default();
                        s.ended |= !seen && i >= track.len();
                    }
                    s.ended |= track.is_none() || (seen && !world.audio.is_playing(*sound));
                    s.elapsed += f64::from(dt);
                }
            }
        }
        let k = 1.0 - (-dt / SMOOTH).exp();
        for (m, t) in s.mouth.iter_mut().zip(target) {
            *m += (t * s.strength - *m) * k;
        }
        let still = s.ended && s.mouth.iter().all(|m| *m < 0.002);
        if still {
            s.mouth = Mouth::default();
        }
        inst.face.morphs = if still {
            Vec::new()
        } else {
            let mut sum: BTreeMap<(usize, usize), f32> = BTreeMap::new();
            for &(node, target, shape, share) in &s.morphs {
                *sum.entry((node, target)).or_default() += s.mouth[shape] * share;
            }
            sum.into_iter().map(|((n, t), w)| (n, t, w.min(s.strength.max(1.0)))).collect()
        };
        inst.face.turn = s.jaw.map(|(node, angle, axis)| {
            let open: f32 = s.mouth.iter().zip(JAW).map(|(m, j)| m * j).sum();
            (node, Quat::from_axis_angle(axis, (angle * open).clamp(-PI, PI)))
        });
        // Posed this frame even with no clip playing.
        inst.skinned_once = false;
        if still {
            inst.face.turn = inst.face.turn.map(|(node, _)| (node, Quat::IDENTITY));
        }
        !still
    });
    // Whoever began to speak meanwhile stays.
    speakers.all = all;
    world.speakers = speakers;
}

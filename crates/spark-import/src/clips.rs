//! What a file next to a model says about its clips: `hero.glb` + `hero.clips.toml`. Long takes are cut into clips
//! with names, and keys that say nothing new are dropped.

use std::path::{Path, PathBuf};

use glam::{Quat, Vec4};

use crate::model::{Channel, Clip, Interpolation, ModelData, MorphChannel, Property, unit_quat};

/// Largest settings file.
const MAX_BYTES: usize = 1 << 20;
const MAX_CLIPS: usize = 4096;
/// A key goes when the curve without it stays this close (metres, or half radians for turns).
const TOLERANCE: f32 = 2e-5;
/// Most keys one longer span replaces. Each is checked again for every span, so this bounds the work.
const SPAN: usize = 128;
/// Curved keys are cut as straight pieces of this length (s).
const CUT_STEP: f32 = 1.0 / 60.0;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    /// Frames per second when `start` and `end` count frames.
    fps: Option<f32>,
    /// Tolerance of the compression; 0 keeps every key.
    tolerance: Option<f32>,
    /// Drops the takes the clips were cut from.
    #[serde(default)]
    only: bool,
    #[serde(default)]
    clip: Vec<Cut>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Cut {
    name: String,
    /// Clip of the file it comes from; absent = the first one.
    from: Option<String>,
    start: Option<f32>,
    end: Option<f32>,
}

/// The settings file of a model.
pub fn settings_path(model: &Path) -> PathBuf {
    model.with_extension("clips.toml")
}

/// Cuts and compresses the clips of a loaded model. A file with mistakes changes nothing and says why.
pub fn refine(model: &mut ModelData, path: &Path) {
    let settings_path = settings_path(path);
    let mut settings = Settings { fps: None, tolerance: None, only: false, clip: Vec::new() };
    let name = settings_path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    if let Ok(bytes) = spark_types::vfs::read_companion(path, &name) {
        // Watched like a texture of the model: a change loads the model again.
        let mut sha = spark_codecs::sha256::Sha256::new();
        sha.update(&bytes);
        model.dependencies.insert(name, sha.finalize());
        match parse(&bytes).and_then(|s| Ok((cut(model, &s)?, s))) {
            Ok((clips, s)) => (model.clips, settings) = (clips, s),
            Err(e) => log::error!("{}: {e}", settings_path.display()),
        }
    }
    let tolerance = settings.tolerance.unwrap_or(TOLERANCE);
    if tolerance > 0.0 {
        for clip in &mut model.clips {
            clip.channels.iter_mut().for_each(|c| thin(c, tolerance));
        }
    }
}

fn parse(bytes: &[u8]) -> Result<Settings, String> {
    if bytes.len() > MAX_BYTES {
        return Err("the file is larger than 1 MiB".into());
    }
    let s: Settings = toml::from_str(std::str::from_utf8(bytes).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if s.fps.is_some_and(|f| !(f > 0.0 && f.is_finite())) || s.tolerance.is_some_and(|t| !(t >= 0.0 && t.is_finite())) {
        return Err("fps must be above 0 and tolerance 0 or more".into());
    }
    if s.clip.len() > MAX_CLIPS {
        return Err(format!("at most {MAX_CLIPS} clips"));
    }
    Ok(s)
}

fn cut(model: &ModelData, settings: &Settings) -> Result<Vec<Clip>, String> {
    let mut clips = model.clips.clone();
    let mut taken = vec![false; model.clips.len()];
    let seconds = |v: f32| v / settings.fps.unwrap_or(1.0);
    for (i, c) in settings.clip.iter().enumerate() {
        let at = format!("clip {} '{}'", i + 1, c.name);
        if c.name.is_empty() {
            return Err(format!("{at}: needs a name"));
        }
        let source = match &c.from {
            Some(from) => model.clips.iter().position(|m| m.name == *from).ok_or_else(|| {
                format!(
                    "{at}: the model has no clip '{from}' (it has: {})",
                    model.clips.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")
                )
            })?,
            None if model.clips.is_empty() => return Err(format!("{at}: the model has no clips")),
            None => 0,
        };
        taken[source] = true;
        let take = &model.clips[source];
        let (start, end) = (seconds(c.start.unwrap_or(0.0)), c.end.map_or(take.duration, seconds).min(take.duration));
        if !(start >= 0.0 && end > start) {
            return Err(format!("{at}: from {start} s to {end} s is no part of '{}' ({} s long)", take.name, take.duration));
        }
        let made = slice(take, &c.name, start, end);
        match clips.iter().position(|m| m.name == c.name) {
            Some(same) if same < model.clips.len() => {
                taken[same] = false;
                clips[same] = made;
            }
            Some(_) => return Err(format!("{at}: another clip has this name")),
            None => clips.push(made),
        }
    }
    if settings.only {
        let mut i = 0;
        clips.retain(|_| {
            i += 1;
            !taken.get(i - 1).copied().unwrap_or(false)
        });
    }
    Ok(clips)
}

/// Times inside a cut, with its ends. Curves become straight pieces.
fn times(keys: &[f32], curved: bool, start: f32, end: f32) -> Vec<f32> {
    let mut out = vec![start];
    if curved && keys.len() > 1 {
        let steps = ((end - start) / CUT_STEP).ceil().max(1.0) as usize;
        out.extend((1..steps).map(|i| start + (end - start) * i as f32 / steps as f32));
    } else {
        out.extend(keys.iter().copied().filter(|&t| t > start && t < end));
    }
    out.push(end);
    out
}

fn straight(interpolation: Interpolation) -> Interpolation {
    if interpolation == Interpolation::Cubic { Interpolation::Linear } else { interpolation }
}

fn slice(take: &Clip, name: &str, start: f32, end: f32) -> Clip {
    let channel = |c: &Channel| {
        let at = times(&c.times, c.interpolation == Interpolation::Cubic, start, end);
        Channel {
            node: c.node,
            property: c.property,
            interpolation: straight(c.interpolation),
            values: at.iter().map(|&t| c.sample(t)).collect(),
            times: at.iter().map(|t| t - start).collect(),
        }
    };
    let morph = |c: &MorphChannel| {
        let at = times(&c.times, c.interpolation == Interpolation::Cubic, start, end);
        MorphChannel {
            node: c.node,
            interpolation: straight(c.interpolation),
            values: at.iter().flat_map(|&t| c.sample(t)).collect(),
            times: at.iter().map(|t| t - start).collect(),
            count: c.count,
        }
    };
    Clip {
        name: name.to_string(),
        duration: end - start,
        channels: take.channels.iter().map(channel).collect(),
        morph_channels: take.morph_channels.iter().map(morph).collect(),
    }
}

/// Drops the keys that lie on the way between their neighbours.
fn thin(c: &mut Channel, tolerance: f32) {
    let n = c.times.len();
    if c.interpolation != Interpolation::Linear || n < 2 || c.values.len() != n || !c.times.is_sorted() {
        return;
    }
    let rotation = c.property == Property::Rotation;
    // The same turn may be written with either sign.
    let near = |a: Vec4, b: Vec4| {
        let b = if rotation && a.dot(b) < 0.0 { -b } else { b };
        (a - b).abs().max_element() <= tolerance
    };
    let fits = |from: usize, to: usize| {
        let (a, b, length) = (c.values[from], c.values[to], c.times[to] - c.times[from]);
        (from + 1..to).all(|i| {
            let k = if length > 0.0 { (c.times[i] - c.times[from]) / length } else { 0.0 };
            let way =
                if rotation { Vec4::from(unit_quat(Quat::from_vec4(a)).slerp(unit_quat(Quat::from_vec4(b)), k)) } else { a.lerp(b, k) };
            near(way, if rotation { unit_quat(Quat::from_vec4(c.values[i])).into() } else { c.values[i] })
        })
    };
    let mut kept = vec![0];
    if !c.values.iter().all(|&v| near(c.values[0], v)) {
        let mut from = 0;
        while from < n - 1 {
            let mut to = from + 1;
            while to + 1 < n && to + 1 - from <= SPAN && fits(from, to + 1) {
                to += 1;
            }
            kept.push(to);
            from = to;
        }
    }
    if kept.len() < n {
        c.times = kept.iter().map(|&i| c.times[i]).collect();
        c.values = kept.iter().map(|&i| c.values[i]).collect();
    }
}

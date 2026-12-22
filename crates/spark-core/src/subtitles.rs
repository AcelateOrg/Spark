//! Subtitles and captions of sounds: lines shown for a while at the bottom of the screen, by a script, from an `.srt`
//! or `.vtt` file, or because a sound with a caption was played.

use glam::Vec2;
use spark_types::Color;

use crate::audio::{SoundId, SoundSource};
use crate::canvas::{Align, TextParams};
use crate::shape::BoxLook;
use crate::world::World;

/// Lines kept at once; the oldest goes first.
const MAX_LINES: usize = 32;
/// Longest a sound keeps its caption up, seconds.
const MAX_CAPTION: f32 = 8.0;

/// How subtitles look. A settings menu changes these.
#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleLook {
    /// Off = nothing is drawn; the lines are still there for a game that draws its own.
    pub enabled: bool,
    /// Captions of sounds as well as speech.
    pub captions: bool,
    /// Text height in virtual pixels.
    pub size: f32,
    /// Opacity of the box behind a line.
    pub background: f32,
    /// Widest line, as a part of the screen.
    pub width: f32,
    /// Distance of the lowest line from the bottom, as a part of the screen.
    pub bottom: f32,
    /// Shows who speaks.
    pub speakers: bool,
    /// Most lines on the screen.
    pub rows: usize,
    pub color: Color,
}

impl Default for SubtitleLook {
    fn default() -> Self {
        Self {
            enabled: true,
            captions: true,
            size: 26.0,
            background: 0.6,
            width: 0.7,
            bottom: 0.08,
            speakers: true,
            rows: 3,
            color: Color::WHITE,
        }
    }
}

/// One line that is up.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub id: u64,
    /// The text, or its key in the texts of the game.
    pub text: String,
    pub speaker: String,
    pub color: Option<Color>,
    /// Seconds it stays.
    pub left: f32,
    /// Where it comes from: an arrow shows the side when it is not in view.
    pub from: Option<SoundSource>,
    /// A sound, not speech.
    pub caption: bool,
}

/// A line of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f32,
    pub end: f32,
    pub speaker: String,
    pub text: String,
}

#[derive(Clone, Debug)]
struct Track {
    id: u64,
    cues: Vec<Cue>,
    next: usize,
    at: f32,
    /// Follows this sound, which may start late or be paused.
    sound: Option<SoundId>,
    line: Line,
}

#[derive(Clone, Debug, Default)]
pub struct Subtitles {
    pub look: SubtitleLook,
    lines: Vec<Line>,
    tracks: Vec<Track>,
    last_id: u64,
}

impl Subtitles {
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Shows a line; its `id` is set here and returned.
    pub fn show(&mut self, mut line: Line) -> u64 {
        self.last_id += 1;
        line.id = self.last_id;
        if self.lines.len() >= MAX_LINES {
            self.lines.remove(0);
        }
        self.lines.push(line);
        self.last_id
    }

    /// Plays the lines of a file, by game time or along with a sound. `line` gives what all of them share.
    pub fn play(&mut self, cues: Vec<Cue>, sound: Option<SoundId>, line: Line) -> u64 {
        self.last_id += 1;
        self.tracks.push(Track { id: self.last_id, cues, next: 0, at: 0.0, sound, line });
        self.last_id
    }

    /// Ends a line or a file. False when it was over.
    pub fn stop(&mut self, id: u64) -> bool {
        let before = self.lines.len() + self.tracks.len();
        self.lines.retain(|l| l.id != id);
        self.tracks.retain(|t| t.id != id);
        self.lines.len() + self.tracks.len() != before
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.tracks.clear();
    }

    pub fn is_playing(&self, id: u64) -> bool {
        self.lines.iter().any(|l| l.id == id) || self.tracks.iter().any(|t| t.id == id)
    }
}

impl Default for Line {
    fn default() -> Self {
        Self { id: 0, text: String::new(), speaker: String::new(), color: None, left: 0.0, from: None, caption: false }
    }
}

/// How long a text takes to read: about 15 letters a second, a second and a half at least.
pub fn reading_time(text: &str) -> f32 {
    (text.chars().count() as f32 / 15.0).max(1.5)
}

/// The caption of a sound that was just played, unless it is out of earshot.
pub(crate) fn caption(world: &mut World, text: String, speaker: String, id: SoundId, from: Option<(SoundSource, f32)>) {
    let from = match from {
        Some((source, range)) => {
            let Some(at) = place(world, source) else { return };
            if at.distance(world.scene.camera.position) > range {
                return;
            }
            Some(source)
        }
        None => None,
    };
    // One caption for a burst of the same sound.
    if let Some(line) = world.subtitles.lines.iter_mut().find(|l| l.text == text && l.speaker == speaker) {
        line.left = line.left.max(reading_time(&text));
        line.from = from;
        return;
    }
    // As long as the sound lasts, when it is known.
    let sound = world.audio.progress(id).map_or(0.0, |(_, length)| length as f32);
    let left = reading_time(&world.locale.text(&text)).max(sound.min(MAX_CAPTION));
    let caption = speaker.is_empty();
    world.subtitles.show(Line { text, speaker, left, from, caption, ..Default::default() });
}

/// Plays the subtitle file with the name of a recording, in the language of the game, if there is one.
pub(crate) fn beside(world: &mut World, recording: &str, speaker: String, id: SoundId, from: Option<SoundSource>) {
    let stem = recording.rsplit_once('.').map_or(recording, |(stem, _)| stem);
    for extension in ["srt", "vtt"] {
        let file = world.locale.asset(&world.assets, &format!("{stem}.{extension}"));
        let Ok(full) = world.assets.resolve(&file) else { continue };
        if !crate::vfs::is_file(&full) {
            continue;
        }
        match crate::vfs::read_string(&full).map_err(|e| e.to_string()).and_then(|text| parse(&text)) {
            Ok(cues) => {
                world.subtitles.play(cues, Some(id), Line { speaker, from, ..Default::default() });
            }
            Err(e) => log::warn!("{file}: {e}"),
        }
        return;
    }
}

fn place(world: &World, source: SoundSource) -> Option<glam::Vec3> {
    match source {
        SoundSource::Object(o) => world.scene.contains(o).then(|| world.scene.world_position(o)),
        SoundSource::Point(p) => Some(p),
    }
}

/// Moves lines and files on by `dt` seconds of game time.
pub fn update(world: &mut World, dt: f32) {
    let subtitles = &mut world.subtitles;
    if subtitles.lines.is_empty() && subtitles.tracks.is_empty() {
        return;
    }
    subtitles.lines.retain_mut(|l| {
        l.left -= dt;
        l.left > 0.0
    });
    let mut tracks = std::mem::take(&mut subtitles.tracks);
    tracks.retain_mut(|t| {
        match t.sound {
            Some(id) if !world.audio.is_playing(id) => return false,
            Some(id) => t.at = world.audio.progress(id).map_or(t.at + dt, |(at, _)| at as f32),
            None => t.at += dt,
        }
        while let Some(cue) = t.cues.get(t.next).filter(|c| c.start <= t.at) {
            t.next += 1;
            let left = cue.end - t.at;
            if left > 0.0 {
                let speaker = if cue.speaker.is_empty() { t.line.speaker.clone() } else { cue.speaker.clone() };
                world.subtitles.show(Line { text: cue.text.clone(), speaker, left, ..t.line.clone() });
            }
        }
        t.next < t.cues.len()
    });
    world.subtitles.tracks.extend(tracks);
}

/// Draws the newest lines over the interface.
pub fn draw(world: &mut World) {
    let look = world.subtitles.look.clone();
    if !look.enabled || world.subtitles.lines.is_empty() {
        return;
    }
    let screen = world.canvas.size();
    let lines: Vec<Line> =
        world.subtitles.lines.iter().rev().filter(|l| look.captions || !l.caption).take(look.rows.max(1)).cloned().collect();
    let before = world.canvas.set_on_top(true);
    let layer = world.canvas.layer();
    world.canvas.set_layer(crate::canvas::Layer::Ui);
    let transform = world.canvas.transform();
    world.canvas.set_transform(glam::Affine2::IDENTITY);
    let clip = world.canvas.set_clip(None);
    let mut bottom = screen.y * (1.0 - look.bottom);
    for line in lines {
        let mut text = world.locale.text(&line.text);
        if look.speakers && !line.speaker.is_empty() {
            text = format!("{}: {text}", world.locale.text(&line.speaker));
        }
        let params = TextParams {
            size: look.size,
            color: line.color.unwrap_or(look.color),
            align: Align { x: 0.5, y: 1.0 },
            width: Some(screen.x * look.width),
            ..Default::default()
        };
        let size = world.canvas.measure_text(&text, &params);
        let pad = Vec2::new(look.size * 0.5, look.size * 0.2);
        let center = screen.x * 0.5;
        if look.background > 0.0 {
            let shade = Color::rgba(0.0, 0.0, 0.0, look.background.min(1.0));
            let corner = Vec2::new(center - size.x * 0.5, bottom - size.y) - pad;
            world.canvas.shaped_rect(corner, size + pad * 2.0, shade, Align::TOP_LEFT, &BoxLook::rounded(look.size * 0.25), None);
        }
        world.canvas.text(&text, Vec2::new(center, bottom), &params);
        if let Some(side) = line.from.and_then(|from| side_of(world, from)) {
            let half = look.size * 0.3;
            let at = Vec2::new(center + side * (size.x * 0.5 + pad.x + look.size), bottom - size.y * 0.5);
            let tip = [at + Vec2::new(side * half, 0.0), at + Vec2::new(-side * half, -half), at + Vec2::new(-side * half, half)];
            world.canvas.triangles(&tip, params.color);
        }
        bottom -= size.y + pad.y * 2.0 + look.size * 0.25;
    }
    world.canvas.set_clip(clip);
    world.canvas.set_transform(transform);
    world.canvas.set_layer(layer);
    world.canvas.set_on_top(before);
}

/// Which side a sound out of view is on: -1 left, 1 right.
fn side_of(world: &World, from: SoundSource) -> Option<f32> {
    let camera = &world.scene.camera;
    let to = (place(world, from)? - camera.position).normalize_or_zero();
    let forward = camera.forward();
    // About the width of a view: what is on the screen needs no arrow.
    if to.dot(forward) > 0.7 {
        return None;
    }
    Some(if to.dot(camera.right()) >= 0.0 { 1.0 } else { -1.0 })
}

/// Reads an `.srt` or `.vtt` file: blocks of `00:01:02,500 --> 00:01:04,000` and lines of text. `<v Anna>` names who
/// speaks; other tags are dropped.
pub fn parse(text: &str) -> Result<Vec<Cue>, String> {
    let mut cues = Vec::new();
    let mut lines = text.trim_start_matches('\u{feff}').lines().enumerate().peekable();
    while let Some((n, line)) = lines.next() {
        let Some((start, end)) = line.split_once("-->") else { continue };
        let bad = || format!("line {}: expected '00:01:02,500 --> 00:01:04,000', got '{}'", n + 1, line.trim());
        let start = time(start).ok_or_else(bad)?;
        // WebVTT writes settings after the time.
        let end = end.split_whitespace().next().and_then(time).ok_or_else(bad)?;
        if end <= start {
            return Err(format!("line {}: the cue ends before it starts", n + 1));
        }
        let mut speaker = String::new();
        let mut words = Vec::new();
        while let Some((_, line)) = lines.next_if(|(_, l)| !l.trim().is_empty()) {
            words.push(untag(line.trim(), &mut speaker));
        }
        cues.push(Cue { start, end, speaker, text: words.join("\n") });
    }
    if cues.is_empty() {
        return Err("no cues ('00:01:02,500 --> 00:01:04,000' and a line of text)".into());
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(cues)
}

/// `hh:mm:ss,mmm` or `mm:ss.mmm` in seconds.
fn time(text: &str) -> Option<f32> {
    let text = text.trim().replace(',', ".");
    let mut seconds = 0.0f64;
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for part in parts {
        let value: f64 = part.parse().ok().filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
        seconds = seconds * 60.0 + value;
    }
    Some(seconds as f32)
}

fn untag(line: &str, speaker: &mut String) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find('<') {
        let Some(end) = rest[at..].find('>') else { break };
        out.push_str(&rest[..at]);
        let tag = &rest[at + 1..at + end];
        if let Some((_, name)) = tag.split_once(' ').filter(|(t, _)| *t == "v" || t.starts_with("v.")) {
            *speaker = name.trim().to_string();
        }
        rest = &rest[at + end + 1..];
    }
    out + rest
}

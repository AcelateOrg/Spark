//! Music that follows the game: sections of layers that play in step, changed on a beat, on a bar or at the end.
//!
//! Everything is timed with the clock of the output device: the layers of a section start with the same sample, and a
//! change is at most a few milliseconds off the bar line. Without a device the time of the game is the clock.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::{Audio, AudioCommand, BusId, PlayParams, SoundId};

/// Seconds from an order to the first moment it can be on time.
const LEAD: f64 = 0.06;
/// A change is handed to the device this long before it happens; until then it can be called off.
const HAND_OVER: f64 = 0.15;
/// Beats reported in one frame at most.
const MAX_BEATS: i64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MusicId(pub u64);

/// One recording of a section.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    pub path: PathBuf,
    pub volume: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub name: String,
    /// They begin together and should be equally long.
    pub layers: Vec<Layer>,
    /// Beats per minute, and beats per bar.
    pub tempo: f32,
    pub beats: u32,
    /// Length; `None` = the longest layer.
    pub bars: Option<u32>,
    /// Plays again when it ends.
    pub looped: bool,
    /// What follows it otherwise.
    pub next: Option<String>,
}

/// When a change happens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum When {
    Now,
    Beat,
    #[default]
    Bar,
    End,
}

/// A beat that passed. Bars and beats count from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beat {
    pub music: MusicId,
    pub bar: u32,
    pub beat: u32,
}

#[derive(Clone, Debug)]
struct Change {
    to: usize,
    at: f64,
    fade: f32,
    stinger: Option<PathBuf>,
}

#[derive(Debug)]
pub(super) struct Music {
    id: MusicId,
    sections: Vec<Section>,
    current: usize,
    /// One per layer, while a device plays them.
    sounds: Vec<SoundId>,
    /// Volumes the game gave to layers, for every section that has one of the name.
    levels: BTreeMap<String, f32>,
    volume: f32,
    bus: Option<BusId>,
    started: f64,
    length: f64,
    change: Option<Change>,
    paused: Option<f64>,
    beat: i64,
    playing: bool,
}

impl Section {
    fn beat(&self) -> f64 {
        60.0 / f64::from(self.tempo)
    }

    fn bar(&self) -> f64 {
        self.beat() * f64::from(self.beats)
    }
}

impl Music {
    fn level(&self, layer: &Layer) -> f32 {
        self.volume * layer.volume * self.levels.get(&layer.name).copied().unwrap_or(1.0)
    }

    /// The next moment of a kind that is still ahead.
    fn moment(&self, when: When, now: f64) -> f64 {
        let section = &self.sections[self.current];
        let step = match when {
            When::Now => return now + LEAD,
            When::Beat => section.beat(),
            When::Bar => section.bar(),
            When::End if self.length > 0.0 => self.length,
            When::End => section.bar(),
        };
        self.started + ((now + LEAD - self.started) / step).ceil().max(0.0) * step
    }
}

impl Audio {
    /// Seconds on the clock everything in step refers to.
    pub fn clock(&self) -> f64 {
        self.backend.as_ref().and_then(|b| b.clock()).unwrap_or(self.silent_clock)
    }

    pub fn music(&mut self, sections: Vec<Section>, bus: Option<BusId>, volume: f32, fade: f32) -> Result<MusicId, String> {
        if sections.is_empty() || sections.iter().any(|s| s.layers.is_empty()) {
            return Err("music needs sections, and each of them a layer".into());
        }
        for s in &sections {
            if !(1.0..=1000.0).contains(&s.tempo) || !(1..=64).contains(&s.beats) || s.bars == Some(0) {
                return Err(format!("music section '{}': needs a tempo of 1 to 1000, 1 to 64 beats a bar and at least one bar", s.name));
            }
            if let Some(next) = s.next.as_ref().filter(|n| !sections.iter().any(|s| s.name == **n)) {
                return Err(format!("music section '{}': there is no section '{next}' to follow it", s.name));
            }
        }
        self.next_id += 1;
        let id = MusicId(self.next_id);
        let mut music = Music {
            id,
            sections,
            current: 0,
            sounds: Vec::new(),
            levels: BTreeMap::new(),
            volume,
            bus,
            started: 0.0,
            length: 0.0,
            change: None,
            paused: None,
            beat: -1,
            playing: true,
        };
        let at = self.clock() + LEAD;
        self.start_section(&mut music, 0, at, fade);
        self.musics.push(music);
        Ok(id)
    }

    fn start_section(&mut self, music: &mut Music, section: usize, at: f64, fade: f32) {
        music.current = section;
        music.started = at;
        music.beat = -1;
        let s = &music.sections[section];
        let file = |l: &Layer| self.track_length.and_then(|length| length(&l.path)).unwrap_or(0.0);
        music.length = match s.bars {
            Some(bars) => s.bar() * f64::from(bars),
            None => s.layers.iter().map(file).fold(0.0, f64::max),
        };
        music.sounds.clear();
        if self.backend.is_none() {
            return;
        }
        let mut commands = Vec::new();
        for layer in &s.layers {
            self.next_id += 1;
            let id = SoundId(self.next_id);
            let params = PlayParams {
                bus: music.bus,
                volume: music.level(layer),
                looped: s.looped,
                loop_end: s.bars.map(|_| music.length),
                fade_in: fade,
                ..Default::default()
            };
            commands.push(AudioCommand::Play { id, path: layer.path.clone(), params });
            music.sounds.push(id);
        }
        self.commands.push(AudioCommand::Sync { at, commands });
    }

    fn end_section(&mut self, music: &mut Music, at: f64, fade: f32) {
        let commands: Vec<_> = music.sounds.drain(..).map(|id| AudioCommand::Stop { id, fade }).collect();
        if !commands.is_empty() {
            self.commands.push(AudioCommand::Sync { at, commands });
        }
    }

    fn music_mut(&mut self, id: MusicId) -> Option<&mut Music> {
        self.musics.iter_mut().find(|m| m.id == id)
    }

    /// Goes to a section. Asking again before it happens replaces the order.
    pub fn music_go(&mut self, id: MusicId, section: &str, when: When, fade: f32, stinger: Option<PathBuf>) -> Result<(), String> {
        let now = self.clock();
        let m = self.music_mut(id).ok_or(GONE)?;
        let to = m.sections.iter().position(|s| s.name == section).ok_or_else(|| {
            let names: Vec<_> = m.sections.iter().map(|s| s.name.as_str()).collect();
            format!("music: no section '{section}' (there are: {})", names.join(", "))
        })?;
        let at = if m.playing { m.moment(when, m.paused.unwrap_or(now)) } else { now + LEAD };
        m.playing = true;
        m.change = Some(Change { to, at, fade, stinger });
        Ok(())
    }

    /// Volume of the layers with a name, in this and all later sections.
    pub fn music_layer(&mut self, id: MusicId, layer: &str, volume: f32, fade: f32) -> Result<(), String> {
        let m = self.music_mut(id).ok_or(GONE)?;
        if !m.sections.iter().flat_map(|s| &s.layers).any(|l| l.name == layer) {
            let names: std::collections::BTreeSet<_> = m.sections.iter().flat_map(|s| &s.layers).map(|l| l.name.as_str()).collect();
            return Err(format!("music: no layer '{layer}' (there are: {})", Vec::from_iter(names).join(", ")));
        }
        m.levels.insert(layer.into(), volume);
        self.send_layers(id, fade);
        Ok(())
    }

    pub fn music_volume(&mut self, id: MusicId, volume: f32, fade: f32) -> bool {
        let Some(m) = self.music_mut(id) else { return false };
        m.volume = volume;
        self.send_layers(id, fade);
        true
    }

    fn send_layers(&mut self, id: MusicId, fade: f32) {
        let Some(m) = self.musics.iter().find(|m| m.id == id) else { return };
        let layers = &m.sections[m.current].layers;
        let commands = m.sounds.iter().zip(layers).map(|(&id, l)| AudioCommand::SetVolume { id, volume: m.level(l), fade });
        self.commands.extend(commands);
    }

    pub fn pause_music(&mut self, id: MusicId, paused: bool, fade: f32) -> bool {
        let at = self.clock() + LEAD;
        let Some(m) = self.music_mut(id) else { return false };
        match (paused, m.paused) {
            // It goes on until it has faded out.
            (true, None) => m.paused = Some(at + f64::from(fade)),
            (false, Some(since)) => {
                m.paused = None;
                let gap = (at - since).max(0.0);
                m.started += gap;
                if let Some(change) = &mut m.change {
                    change.at += gap;
                }
            }
            _ => return true,
        }
        let commands = m.sounds.iter().map(|&id| AudioCommand::Pause { id, paused, fade }).collect();
        self.commands.push(AudioCommand::Sync { at, commands });
        true
    }

    pub fn stop_music(&mut self, id: MusicId, fade: f32) -> bool {
        let Some(i) = self.musics.iter().position(|m| m.id == id) else { return false };
        let mut m = self.musics.remove(i);
        let commands = m.sounds.drain(..).map(|id| AudioCommand::Stop { id, fade });
        self.commands.extend(commands);
        true
    }

    /// Name of the section, bar and beat (from 1), and whether it plays.
    pub fn music_status(&self, id: MusicId) -> Option<(&str, u32, u32, bool)> {
        let m = self.musics.iter().find(|m| m.id == id)?;
        let s = &m.sections[m.current];
        let beat = m.beat.max(0) as u32;
        Some((&s.name, beat / s.beats + 1, beat % s.beats + 1, m.playing && m.paused.is_none()))
    }

    /// Beats that passed since the last call.
    pub fn take_beats(&mut self) -> Vec<Beat> {
        std::mem::take(&mut self.beats)
    }

    pub(super) fn update_music(&mut self, silent_dt: f32) {
        self.silent_clock += f64::from(silent_dt);
        let now = self.clock();
        let mut musics = std::mem::take(&mut self.musics);
        for m in musics.iter_mut().filter(|m| m.playing && m.paused.is_none()) {
            let s = &m.sections[m.current];
            if m.change.is_none() && m.length > 0.0 && !s.looped && now > m.started + m.length - HAND_OVER {
                let to = s.next.as_ref().and_then(|n| m.sections.iter().position(|s| s.name == *n));
                match to {
                    Some(to) => m.change = Some(Change { to, at: m.started + m.length, fade: 0.0, stinger: None }),
                    None if now >= m.started + m.length => {
                        m.playing = false;
                        m.sounds.clear();
                        continue;
                    }
                    None => {}
                }
            }
            let beat = ((now - m.started) / s.beat()).floor() as i64;
            for b in (m.beat + 1).max(beat - MAX_BEATS + 1)..=beat {
                let b = b as u32;
                self.beats.push(Beat { music: m.id, bar: b / s.beats + 1, beat: b % s.beats + 1 });
            }
            m.beat = m.beat.max(beat);
            if let Some(change) = m.change.take_if(|c| now + HAND_OVER >= c.at) {
                // Too late only when the game stood still: then as soon as it can be done.
                let at = change.at.max(now + LEAD * 0.5);
                self.end_section(m, at, change.fade);
                self.start_section(m, change.to, at, change.fade);
                if let Some(path) = change.stinger.filter(|_| self.backend.is_some()) {
                    self.next_id += 1;
                    let params = PlayParams { bus: m.bus, volume: m.volume, ..Default::default() };
                    let play = AudioCommand::Play { id: SoundId(self.next_id), path, params };
                    self.commands.push(AudioCommand::Sync { at, commands: vec![play] });
                }
            }
        }
        self.beats.truncate(4096);
        self.musics = musics;
    }

    /// The device is another one: its clock began anew and nothing sounds. Sections begin again.
    pub(super) fn restart_music(&mut self) {
        let mut musics = std::mem::take(&mut self.musics);
        let at = self.clock() + LEAD;
        for m in &mut musics {
            m.change = None;
            if m.playing {
                self.start_section(m, m.current, at, 0.3);
                if m.paused.is_some() {
                    m.paused = Some(at);
                    let commands = m.sounds.iter().map(|&id| AudioCommand::Pause { id, paused: true, fade: 0.0 }).collect();
                    self.commands.push(AudioCommand::Sync { at, commands });
                }
            }
        }
        self.musics = musics;
    }
}

const GONE: &str = "music: it was stopped";

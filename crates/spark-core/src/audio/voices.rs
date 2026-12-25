//! Who is heard when too much sounds at once: the important, the loud and the new. A loop that loses its voice, or that
//! nobody can hear, goes on silently and comes back at the place it would have reached.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::{Audio, AudioCommand, BusId, PlayParams, SoundId};

/// Voices of a game that does not say otherwise.
pub const DEFAULT_VOICES: usize = 128;
pub const MAX_VOICES: usize = 512;
/// A sound that has to go is faded out this fast (s).
const STEAL_FADE: f32 = 0.03;
/// Seconds a loop has to be out of reach before it stops to be played.
const UNHEARD: f32 = 1.0;
/// Quieter than this nobody hears it.
const AUDIBLE: f32 = 1e-3;

#[derive(Debug)]
pub(super) struct Voice {
    pub id: SoundId,
    /// Nothing for sounds from memory: they can't be started again.
    path: Option<PathBuf>,
    pub params: PlayParams,
    /// Volume at the ears, before the bus.
    pub gain: f32,
    pub paused: bool,
    spatial: bool,
    /// Seconds of the file, when known.
    length: f64,
    /// Where a silent loop would be now, in seconds of the file.
    resting: Option<f64>,
    unheard: f32,
}

#[derive(Debug, Default)]
pub(super) struct Voices {
    list: Vec<Voice>,
    limit: Option<usize>,
    by_bus: HashMap<BusId, usize>,
}

impl Voice {
    pub fn moved(&mut self, to: f32) {
        if let Some(at) = &mut self.resting {
            *at = f64::from(to);
        }
    }

    fn loudness(&self) -> f32 {
        // Whoever sounds already has a small advantage, or two equal ones would take turns every frame.
        (self.gain * 100.0).round() + if self.resting.is_none() { 5.0 } else { 0.0 }
    }
}

impl Voices {
    pub fn path(&self, id: SoundId) -> Option<&PathBuf> {
        self.list.iter().find(|v| v.id == id)?.path.as_ref()
    }

    pub fn add(&mut self, id: SoundId, path: Option<PathBuf>, params: PlayParams) {
        let gain = params.volume;
        self.list.push(Voice { id, path, params, gain, paused: false, spatial: false, length: 0.0, resting: None, unheard: 0.0 });
    }

    pub fn get(&mut self, id: SoundId) -> Option<&mut Voice> {
        // The numbers grow, and so does the list.
        let i = self.list.binary_search_by_key(&id, |v| v.id).ok()?;
        self.list.get_mut(i)
    }

    pub fn rests(&self, id: SoundId) -> bool {
        self.list.binary_search_by_key(&id, |v| v.id).is_ok_and(|i| self.list[i].resting.is_some())
    }

    pub fn forget(&mut self, gone: impl Fn(&Voice) -> bool) {
        self.list.retain(|v| !gone(v));
    }

    pub fn no_limits(&mut self) {
        self.limit = None;
        self.by_bus.clear();
    }

    /// Whether a bus can be heard now.
    pub fn sounds_on(&self, bus: BusId) -> bool {
        self.list.iter().any(|v| v.params.bus == Some(bus) && !v.paused && v.resting.is_none() && v.gain > AUDIBLE)
    }
}

impl Audio {
    /// Most sounds at once; playlists and music do not count.
    pub fn max_voices(&self) -> usize {
        self.voices.limit.unwrap_or(DEFAULT_VOICES)
    }

    pub fn set_max_voices(&mut self, limit: usize) {
        self.voices.limit = Some(limit.clamp(1, MAX_VOICES));
    }

    /// Most sounds at once on a bus (`None` = no limit of its own).
    pub fn set_bus_voices(&mut self, bus: BusId, limit: Option<usize>) {
        match limit {
            Some(n) => self.voices.by_bus.insert(bus, n.max(1)),
            None => self.voices.by_bus.remove(&bus),
        };
    }

    pub fn bus_voices(&self, bus: BusId) -> Option<usize> {
        self.voices.by_bus.get(&bus).copied()
    }

    /// Sounds that are heard and loops that go on in silence.
    pub fn voice_count(&self) -> (usize, usize) {
        let resting = self.voices.list.iter().filter(|v| v.resting.is_some()).count();
        (self.voices.list.len() - resting, resting)
    }

    pub(super) fn update_voices(&mut self, dt: f32) {
        let Some(backend) = &self.backend else {
            self.voices.list.clear();
            return;
        };
        if self.voices.list.is_empty() || !backend.is_device_ready() {
            return;
        }
        let queued: HashSet<SoundId> = self
            .commands
            .iter()
            .filter_map(|c| match c {
                AudioCommand::Play { id, .. } | AudioCommand::PlayBytes { id, .. } | AudioCommand::PlayFeed { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        let mut voices = std::mem::take(&mut self.voices);
        voices.list.retain(|v| v.resting.is_some() || queued.contains(&v.id) || backend.is_playing(v.id));
        let heard: HashMap<SoundId, f32> = self.spatial.iter().map(|s| (s.id, s.sent.0)).collect();
        for v in &mut voices.list {
            v.spatial = false;
            v.gain = v.params.volume;
            if let Some(gain) = heard.get(&v.id) {
                (v.gain, v.spatial) = (*gain, true);
            }
            let still = v.spatial && v.gain <= AUDIBLE && v.params.looped;
            v.unheard = if still { v.unheard + dt } else { 0.0 };
            if let Some(at) = &mut v.resting
                && !v.paused
                && !v.params.bus.is_some_and(|b| self.buses[b.0 as usize].paused)
            {
                *at += f64::from(dt * v.params.pitch);
            }
        }
        // The best first: important, then loud, then new.
        let mut order: Vec<usize> = (0..voices.list.len()).filter(|&i| !voices.list[i].paused).collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (&voices.list[a], &voices.list[b]);
            b.params.priority.total_cmp(&a.params.priority).then(b.loudness().total_cmp(&a.loudness())).then(b.id.cmp(&a.id))
        });
        let limit = voices.limit.unwrap_or(DEFAULT_VOICES);
        let (mut all, mut on_bus) = (0, HashMap::<BusId, usize>::new());
        let mut gone = HashSet::new();
        for i in order {
            let v = &mut voices.list[i];
            let bus_limit = v.params.bus.and_then(|b| voices.by_bus.get(&b).map(|n| (b, *n)));
            let place = v.params.priority.is_infinite()
                || (v.unheard < UNHEARD
                    && (v.resting.is_none() || v.gain > AUDIBLE || !v.spatial)
                    && all < limit
                    && bus_limit.is_none_or(|(b, n)| on_bus.get(&b).copied().unwrap_or(0) < n));
            if place {
                if !v.params.priority.is_infinite() {
                    all += 1;
                    if let Some((b, _)) = bus_limit {
                        *on_bus.entry(b).or_default() += 1;
                    }
                }
                if v.resting.is_some() {
                    self.wake_voice(v);
                }
            } else if v.resting.is_none() {
                self.silence_voice(v, queued.contains(&v.id));
                if v.resting.is_none() {
                    gone.insert(v.id);
                }
            }
        }
        voices.list.retain(|v| !gone.contains(&v.id));
        self.voices = voices;
    }

    fn silence_voice(&mut self, v: &mut Voice, queued: bool) {
        let progress = self.backend.as_ref().and_then(|b| b.progress(v.id));
        if v.params.looped
            && let Some(path) = &v.path
        {
            v.length = progress.map(|p| p.1).or_else(|| self.track_length.and_then(|length| length(path))).unwrap_or(0.0);
            v.resting = Some(progress.filter(|_| !queued).map_or(0.0, |p| p.0));
        }
        if queued {
            self.commands.retain(|c| !matches!(c, AudioCommand::Play { id, .. } | AudioCommand::PlayBytes { id, .. } | AudioCommand::PlayFeed { id, .. } if *id == v.id));
        } else {
            self.commands.push(AudioCommand::Stop { id: v.id, fade: STEAL_FADE });
        }
    }

    fn wake_voice(&mut self, v: &mut Voice) {
        let (Some(at), Some(path)) = (v.resting.take(), v.path.clone()) else { return };
        let mut params = v.params;
        params.volume = v.gain;
        params.fade_in = params.fade_in.min(0.1);
        if let Some(s) = self.spatial.iter_mut().find(|s| s.id == v.id) {
            params.pan = if s.hrtf { 0.0 } else { s.sent.1 };
            params.pitch = s.pitch;
            // Its new track knows nothing of the walls.
            s.sent_open = None;
        }
        let at = if v.length > 0.0 { at.rem_euclid(v.length) } else { 0.0 };
        self.commands.push(AudioCommand::Play { id: v.id, path, params });
        self.commands.push(AudioCommand::Seek { id: v.id, position: at as f32 });
        v.unheard = 0.0;
    }
}

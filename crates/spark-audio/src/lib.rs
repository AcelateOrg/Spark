//! Spark Engine - Audio: kira backend for spark_core::audio.
//!
//! Supports wav, ogg, mp3 and flac. Sound files are decoded once and cached per path.
//!
//! The output device is opened through a [DeviceHost]: [CpalHost] on a real machine. When the OS reports
//! that the stream died (a headset unplugged, a driver reset, the default output device changed) the kira
//! manager is dropped - every sound, binaural track and bus handle dies with it - and the host is asked
//! for the default device again with a bounded backoff, so one unplug does not end the session's audio.
//! [SilentDevice] is the fake device that lets that recovery run in a test on a machine with no speaker.
//!
//! ```ignore
//! if let Some(audio) = spark_audio::KiraBackend::new() {
//!     world.audio_mut().set_backend(Box::new(audio));
//! }
//! ```
#![forbid(unsafe_code)]

#[cfg_attr(target_arch = "wasm32", path = "capture_web.rs")]
mod capture;
mod delay;
mod device;
mod effects;
mod feed;
mod hrtf;
mod resample;
pub mod tap;

pub use device::{
    CpalHost, DeviceHost, DeviceProbe, GAVE_UP_PROBE_MS, MAX_BACKOFF_MS, MAX_RECOVERY_ATTEMPTS, NoDevice, RECOVERY_BACKOFF_MS,
    SilentBackend, SilentControl, SilentDevice, SilentSettings,
};

use spark_core::clock::Instant;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kira::clock::{ClockHandle, ClockSpeed, ClockTime};
use kira::effect::compressor::{CompressorBuilder, CompressorHandle};
use kira::effect::eq_filter::{EqFilterBuilder, EqFilterHandle, EqFilterKind};
use kira::effect::filter::{FilterBuilder, FilterHandle};
use kira::effect::reverb::{ReverbBuilder, ReverbHandle};
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::FromFileError;
use kira::sound::PlaybackState;
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle};
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
use kira::track::{TrackBuilder, TrackHandle};
use kira::{AudioManager, Decibels, Mix, Panning, PlaybackRate, StartTime, Tween};
use spark_core::audio::{BackendReport, DeviceEvent, DeviceStatus, MAX_GAP_MS};
use spark_core::{AudioBackend, AudioCommand, BusEffects, BusId, PlayParams, SoundId};

/// Distinct decoded sound files kept in memory before the cache is flushed.
const MAX_CACHED_SOUNDS: usize = 256;

/// Files larger than this (as stored, usually compressed) are streamed: decoded bit by bit on the audio thread while
/// they play, instead of whole on the frame thread (music, ambience). Smaller ones are decoded once and cached.
const STREAM_BYTES: u64 = 512 * 1024;

/// Whether a sound file of len bytes is streamed.
fn streams(len: u64) -> bool {
    len > STREAM_BYTES
}

/// Prepares a world for sound, before any device is opened and also when none will be: a playlist keeps time by the
/// length of its tracks.
pub fn install(world: &mut spark_core::World) {
    world.audio_mut().set_track_length(track_length);
    world.speakers.set_decoder(samples_of);
    world.audio_mut().hearing.set_device(Box::new(capture::Capture::default()));
}

/// A sound file as one channel.
fn samples_of(path: &Path) -> Option<(Vec<f32>, u32)> {
    let bytes = spark_core::vfs::read(path).ok()?;
    let sound = StaticSoundData::from_cursor(std::io::Cursor::new(bytes)).ok()?;
    Some((sound.frames.iter().map(|f| (f.left + f.right) * 0.5).collect(), sound.sample_rate))
}

/// Seconds of a sound file (`None` when it cannot be read as one).
fn track_length(path: &Path) -> Option<f64> {
    let bytes = spark_core::vfs::read(path).map(std::io::Cursor::new);
    #[cfg(not(target_arch = "wasm32"))]
    let length = bytes.and_then(|b| StreamingSoundData::from_cursor(b).map(|s| s.duration()).map_err(|e| e.to_string()));
    #[cfg(target_arch = "wasm32")]
    let length = bytes.and_then(|b| StaticSoundData::from_cursor(b).map(|s| s.duration()).map_err(|e| e.to_string()));
    length.inspect_err(|e| log::error!("can't load sound {}: {e}", path.display())).ok().map(|d| d.as_secs_f64())
}

/// Low-pass cutoff of a fully walled sound: what is left of a shot or a voice through a wall.
const OCCLUDED_CUTOFF_HZ: f32 = 600.0;

/// Low-pass cutoff of a clear sound: above the audible band, so the filter is out of the mix.
const CLEAR_CUTOFF_HZ: f32 = 20_000.0;

/// An open factor this close to 1 makes the filter fully dry, so a clear sound is not coloured at all.
const FILTER_DRY_OPEN: f32 = 0.999;

/// A `SetOcclusion` step is tweened by this long, so a frame step between two cutoffs is not a click.
const OCCLUSION_TWEEN_SECONDS: f32 = 0.05;

/// Cutoff for a partially blocked sound (1 = clear, 0 = behind a wall). Exponential, so the fade is even.
fn occlusion_cutoff(open: f32) -> f32 {
    let t = open.clamp(0.0, 1.0);
    OCCLUDED_CUTOFF_HZ * (CLEAR_CUTOFF_HZ / OCCLUDED_CUTOFF_HZ).powf(t)
}

/// A playing sound, decoded whole or streamed.
enum Handle {
    Feed(feed::FeedHandle),
    Static(StaticSoundHandle),
    #[cfg(not(target_arch = "wasm32"))]
    Streaming(StreamingSoundHandle<FromFileError>),
}

impl Handle {
    fn position(&self) -> f64 {
        match self {
            Self::Feed(h) => h.position(),
            Self::Static(h) => h.position(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.position(),
        }
    }
    fn state(&self) -> PlaybackState {
        match self {
            Self::Feed(h) => h.state(),
            Self::Static(h) => h.state(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.state(),
        }
    }
    fn stop(&mut self, t: Tween) {
        match self {
            Self::Feed(h) => h.stop(seconds(&t)),
            Self::Static(h) => h.stop(t),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.stop(t),
        }
    }
    fn pause(&mut self, t: Tween) {
        match self {
            Self::Feed(h) => h.hold(true, seconds(&t)),
            Self::Static(h) => h.pause(t),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.pause(t),
        }
    }
    fn resume(&mut self, t: Tween) {
        match self {
            Self::Feed(h) => h.hold(false, seconds(&t)),
            Self::Static(h) => h.resume_at(t.start_time, Tween { start_time: StartTime::Immediate, ..t }),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.resume_at(t.start_time, Tween { start_time: StartTime::Immediate, ..t }),
        }
    }
    fn set_volume(&mut self, v: Decibels, t: Tween) {
        match self {
            Self::Feed(h) => h.set_volume(v.as_amplitude(), seconds(&t)),
            Self::Static(h) => h.set_volume(v, t),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.set_volume(v, t),
        }
    }
    fn set_playback_rate(&mut self, r: PlaybackRate, t: Tween) {
        match self {
            Self::Feed(h) => h.set_pitch(r.0 as f32, seconds(&t)),
            Self::Static(h) => h.set_playback_rate(r, t),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.set_playback_rate(r, t),
        }
    }
    fn set_panning(&mut self, p: Panning, t: Tween) {
        match self {
            Self::Feed(h) => h.set_pan(p.0),
            Self::Static(h) => h.set_panning(p, t),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.set_panning(p, t),
        }
    }
    fn seek_to(&mut self, position: f64) {
        match self {
            Self::Feed(_) => {}
            Self::Static(h) => h.seek_to(position),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.seek_to(position),
        }
    }
}

fn seconds(t: &Tween) -> f32 {
    t.duration.as_secs_f32()
}

/// Linear volume (0..) to decibels.
fn db(volume: f32) -> Decibels {
    if volume <= 0.001 { Decibels::SILENCE } else { Decibels((20.0 * volume.log10()).max(-60.0)) }
}

/// Longest fade (one hour): Duration::from_secs_f32 panics on huge and infinite values.
const MAX_FADE: f32 = 3600.0;

fn tween(seconds: f32) -> Tween {
    tween_at(seconds, StartTime::Immediate)
}

fn tween_at(seconds: f32, start_time: StartTime) -> Tween {
    // NaN and negative values are no fade, anything huge is the longest one.
    let s = if seconds > 0.0 { seconds.min(MAX_FADE) } else { 0.0 };
    Tween { duration: Duration::from_secs_f32(s), start_time, ..Default::default() }
}

/// Where a loop of a sound turns back.
fn loop_of(p: &PlayParams, duration: f64) -> Option<kira::sound::Region> {
    let end = p.loop_end.filter(|end| *end > 0.0 && *end < duration);
    p.looped.then(|| kira::sound::Region {
        start: 0.0.into(),
        end: end.map_or(kira::sound::EndPosition::EndOfAudio, |e| kira::sound::EndPosition::Custom(e.into())),
    })
}

/// A bus: its track and the handles of its effects.
struct Bus {
    track: TrackHandle,
    lowpass: FilterHandle,
    reverb: ReverbHandle,
    /// The listener's reverb zones, after the bus's own reverb.
    zone_reverb: ReverbHandle,
    compressor: CompressorHandle,
    eq_low: EqFilterHandle,
    eq_mid: EqFilterHandle,
    eq_high: EqFilterHandle,
    delay: delay::DelayHandle,
    distortion: effects::EffectHandle<2>,
    pitch: effects::EffectHandle<2>,
    chorus: effects::EffectHandle<3>,
    phaser: effects::EffectHandle<3>,
    limiter: effects::EffectHandle<2>,
}

/// A sound that needs its own sub-track for a per-sound effect (binaural and/or occlusion).
struct CustomTrack {
    track: TrackHandle,
    hrtf: Option<hrtf::HrtfHandle>,
    filter: Option<FilterHandle>,
}

/// Where sounds without a bus play, so the listener's zone reverb reaches them too.
struct WorldTrack {
    track: TrackHandle,
    reverb: ReverbHandle,
}

/// The reverb the listener's zones ask for, kept so a bus or world track created later starts in the same room.
#[derive(Clone, Copy, Debug)]
struct ZoneReverb {
    mix: f32,
    feedback: f32,
    damping: f32,
}

impl Default for ZoneReverb {
    fn default() -> Self {
        Self { mix: 0.0, feedback: 0.9, damping: 0.1 }
    }
}

/// A desktop player that started without a speaker waits for its first output off the frame
/// thread. Until delivery the world has no backend: sound.enabled() remains false.
#[cfg(not(target_arch = "wasm32"))]
pub struct PendingOutput {
    ready: std::sync::mpsc::Receiver<Box<dyn AudioBackend>>,
    // The last sender disconnects on shutdown, waking the sleeping worker without a join.
    _stop: std::sync::mpsc::Sender<()>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingOutput {
    /// Start after the initial open failed. That failure has already been logged.
    pub fn watch_default() -> std::io::Result<Self> {
        use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
        let (send, ready) = mpsc::sync_channel::<Box<dyn AudioBackend>>(1);
        let (stop, quit) = mpsc::channel();
        std::thread::Builder::new().name("spark-audio-discovery".into()).spawn(move || {
            let mut host = CpalHost;
            let wait = Duration::from_millis(GAVE_UP_PROBE_MS);
            while let Err(RecvTimeoutError::Timeout) = quit.recv_timeout(wait) {
                let Ok(manager) = host.open() else { continue };
                if matches!(quit.try_recv(), Err(TryRecvError::Empty)) {
                    let _ = send.try_send(Box::new(KiraBackend::from_manager(host, manager)));
                }
                break;
            }
        })?;
        Ok(Self { ready, _stop: stop })
    }

    /// True when the player can drop the watcher. Never replace a backend installed by the game.
    pub fn try_install(&self, audio: &mut spark_core::audio::Audio) -> bool {
        if audio.has_backend() {
            return true;
        }
        match self.ready.try_recv() {
            Ok(backend) => audio.set_backend(backend),
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
        true
    }
}

/// Plays sounds through the default output device, and reopens it when it disappears.
///
/// H is the [DeviceHost] that opens the device: [CpalHost] on a real machine, [SilentDevice] (or a test's
/// own host) where there is no speaker.
pub struct KiraBackend<H: DeviceHost = CpalHost> {
    /// Opens, and reopens, the output device.
    host: H,
    /// The open device. None while the device is gone: its kira handles died with the old manager.
    manager: Option<AudioManager<H::Backend>>,
    /// The world already polled the device for this batch; direct apply callers still poll once.
    prepared: bool,
    /// Name of the device last opened, for the lifecycle log lines. A report names a device only while
    /// one is open, so this is not what a lost backend reports.
    device: String,
    status: DeviceStatus,
    event: DeviceEvent,
    /// Device losses this backend recovered from.
    recoveries: u32,
    /// Silent milliseconds of the last loss, capped at [MAX_GAP_MS].
    last_gap_ms: u32,
    /// Bumped on every open after a loss: the world re-sends the mixer and resumes the playlists on a change.
    epoch: u64,
    /// Reopen attempts spent in the current loss episode.
    attempts: u32,
    /// When the current loss began, while it lasts (the gap is measured from here).
    lost_at: Option<Instant>,
    /// Earliest instant of the next reopen attempt.
    retry_at: Option<Instant>,
    /// Decoded sounds by path, with the file's modification time when decoded.
    cache: HashMap<PathBuf, (Option<spark_core::clock::SystemTime>, Option<StaticSoundData>)>,
    sounds: HashMap<SoundId, (Handle, Option<BusId>)>,
    /// Per-sound sub-tracks: binaural and/or occluded sounds.
    custom: HashMap<SoundId, CustomTrack>,
    durations: HashMap<SoundId, f64>,
    /// One kira sub-track per bus, created on first use.
    buses: HashMap<BusId, Bus>,
    /// The sub-track sounds without a bus play on (it carries the listener's zone reverb).
    world: Option<WorldTrack>,
    /// The reverb zones last received from the world, applied to new tracks too.
    zone_reverb: ZoneReverb,
    /// Counts the seconds of the open device.
    clock: Option<ClockHandle>,
    /// When the sounds of the command at hand start.
    at: StartTime,
    /// Sounds that a halt has paused, see [`AudioBackend::set_halted`].
    halted: Vec<SoundId>,
}

impl KiraBackend<CpalHost> {
    /// Opens the default audio device. None (with a warning) if there is no usable device.
    pub fn new() -> Option<Self> {
        Self::open().ok()
    }

    /// Opens the default audio device, or says (coded) why this machine has none.
    pub fn open() -> Result<Self, NoDevice> {
        Self::open_on(CpalHost)
    }
}

impl<H: DeviceHost> KiraBackend<H> {
    /// Opens a device through host: the real one, or a test's fake.
    pub fn open_on(mut host: H) -> Result<Self, NoDevice> {
        let manager = host.open().inspect_err(|no_device| {
            log::warn!("audio unavailable: code={} detail={}", no_device.code, no_device.detail);
        })?;
        Ok(Self::from_manager(host, manager))
    }

    fn from_manager(host: H, manager: AudioManager<H::Backend>) -> Self {
        let mut backend = Self {
            host,
            manager: None,
            prepared: false,
            device: String::new(),
            status: DeviceStatus::Unavailable,
            event: DeviceEvent::NoDevice,
            recoveries: 0,
            last_gap_ms: 0,
            epoch: 0,
            attempts: 0,
            lost_at: None,
            retry_at: None,
            cache: HashMap::new(),
            sounds: HashMap::new(),
            custom: HashMap::new(),
            durations: HashMap::new(),
            buses: HashMap::new(),
            world: None,
            zone_reverb: ZoneReverb::default(),
            clock: None,
            at: StartTime::Immediate,
            halted: Vec::new(),
        };
        backend.adopt(manager, false);
        backend
    }

    /// Takes a freshly opened manager: the device name, the status, and - after a loss - the epoch, the
    /// recovery count and the measured gap.
    fn adopt(&mut self, manager: AudioManager<H::Backend>, reopened: bool) {
        let mut manager = manager;
        // An open stream can have no OS description. Never attribute it to the previous device.
        self.device = manager.backend_mut().device_name();
        self.clock = manager.add_clock(ClockSpeed::SecondsPerTick(1.0)).ok();
        if let Some(clock) = &mut self.clock {
            clock.start();
        }
        self.manager = Some(manager);
        self.attempts = 0;
        self.retry_at = None;
        if reopened {
            self.epoch = self.epoch.wrapping_add(1);
            self.recoveries = self.recoveries.saturating_add(1);
            let gap = self.lost_at.take().map_or(0, |lost| device::gap_ms(lost.elapsed()));
            self.last_gap_ms = gap;
            self.status = DeviceStatus::Recovered;
            self.event = DeviceEvent::Reopened;
            let code = DeviceEvent::Reopened.code();
            log::info!("audio device reopened: code={code} device={} gap_ms={gap} recoveries={}", self.device, self.recoveries);
        } else {
            self.status = DeviceStatus::Active;
            self.event = DeviceEvent::Opened;
            let code = DeviceEvent::Opened.code();
            log::info!("audio device opened: code={code} device={}", self.device);
        }
    }

    /// The output stream died: drop the manager, which takes every kira handle with it, and start a loss
    /// episode. The decoded cache is memory, not stream state, and survives.
    fn lose_stream(&mut self, error: &str) {
        self.manager = None;
        self.clock = None;
        self.sounds.clear();
        self.custom.clear();
        self.buses.clear();
        self.world = None;
        self.durations.clear();
        self.status = DeviceStatus::Lost;
        self.event = DeviceEvent::StreamError;
        self.lost_at = Some(Instant::now());
        self.attempts = 0;
        self.retry_at = None;
        let code = DeviceEvent::StreamError.code();
        log::warn!("audio device lost: code={code} device={} error={error}", self.device);
    }

    /// Watches the output stream and runs the reopen policy. Runs on every apply, including one with no
    /// commands: the world flushes audio every frame, and that is the only heartbeat a lost device is
    /// noticed on.
    fn poll_device(&mut self) {
        let stream_error = self.manager.as_mut().and_then(|manager| manager.backend_mut().stream_error());
        if let Some(error) = stream_error {
            self.lose_stream(&error);
        }
        if self.manager.is_none() {
            self.reopen();
        }
    }

    /// One reopen attempt, when the episode has attempts left and the backoff is over.
    fn reopen(&mut self) {
        if self.lost_at.is_none() {
            return;
        }
        if let Some(at) = self.retry_at
            && Instant::now() < at
        {
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        match self.host.open() {
            Ok(manager) => self.adopt(manager, true),
            Err(no_device) => {
                let code = DeviceEvent::ReopenFailed.code();
                if device::attempts_left(self.attempts) {
                    let wait = device::backoff_ms(self.attempts);
                    self.retry_at = Some(Instant::now() + Duration::from_millis(wait));
                    self.status = DeviceStatus::Lost;
                    self.event = DeviceEvent::ReopenFailed;
                    log::warn!(
                        "audio device reopen failed: code={code} device={} attempt={}/{} retry_ms={wait} error_code={} error={}",
                        self.device,
                        self.attempts,
                        MAX_RECOVERY_ATTEMPTS,
                        no_device.code,
                        no_device.detail
                    );
                } else {
                    // The fast attempts are spent: report it once, then keep a slow probe going.
                    self.retry_at = Some(Instant::now() + Duration::from_millis(device::GAVE_UP_PROBE_MS));
                    if self.event == DeviceEvent::GaveUp {
                        return;
                    }
                    self.status = DeviceStatus::Unavailable;
                    self.event = DeviceEvent::GaveUp;
                    let gave_up = DeviceEvent::GaveUp.code();
                    log::error!(
                        "audio device unavailable: code={gave_up} device={} attempts={} error_code={} error={}",
                        self.device,
                        self.attempts,
                        no_device.code,
                        no_device.detail
                    );
                }
            }
        }
    }

    /// Handles whose kira stream is still running, as a report counts them.
    fn active_streams(&self) -> u32 {
        let playing = self.sounds.values().filter(|(handle, _)| handle.state() != PlaybackState::Stopped).count();
        u32::try_from(playing).unwrap_or(u32::MAX)
    }

    /// Distinct decoded files held in memory, as a report counts them.
    fn cache_entries(&self) -> u32 {
        let decoded = self.cache.values().filter(|(_, data)| data.is_some()).count();
        u32::try_from(decoded).unwrap_or(u32::MAX)
    }

    fn load(&mut self, path: &Path) -> Option<StaticSoundData> {
        // A changed file (edited while the game runs) is decoded again; packed games have no mtime.
        let mtime = spark_core::vfs::modified(path);
        if let Some((t, data)) = self.cache.get(path)
            && *t == mtime
        {
            return data.clone();
        }
        if self.cache.len() >= MAX_CACHED_SOUNDS {
            // Bound memory: flush the whole cache (rare; playing sounds keep their own data).
            self.cache.clear();
        }
        let data = match spark_core::vfs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|b| StaticSoundData::from_cursor(std::io::Cursor::new(b)).map_err(|e| e.to_string()))
        {
            Ok(data) => Some(data),
            Err(e) => {
                log::error!("can't load sound {}: {e}", path.display());
                None
            }
        };
        self.cache.insert(path.to_path_buf(), (mtime, data.clone()));
        data
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// A long file as a stream (its bytes are read now; decoding happens on the audio thread while it plays).
    fn stream(path: &Path) -> Option<StreamingSoundData<FromFileError>> {
        match spark_core::vfs::read(path).and_then(|b| StreamingSoundData::from_cursor(std::io::Cursor::new(b)).map_err(|e| e.to_string()))
        {
            Ok(s) => Some(s),
            Err(e) => {
                log::error!("can't load sound {}: {e}", path.display());
                None
            }
        }
    }

    /// Plays a decoded sound: on its own track when it has effects, else on its bus or the world track.
    fn play_static(&mut self, data: StaticSoundData, p: &PlayParams, custom: &mut Option<CustomTrack>) -> Result<Handle, String> {
        if let Some(c) = custom.as_mut() {
            return c.track.play(data).map(Handle::Static).map_err(|e| e.to_string());
        }
        match p.bus {
            Some(bus) => match self.track(bus) {
                Some(bus) => bus.track.play(data).map(Handle::Static).map_err(|e| e.to_string()),
                None => Err(NO_DEVICE.to_string()),
            },
            None => match self.world_track() {
                Some(world) => world.track.play(data).map(Handle::Static).map_err(|e| e.to_string()),
                None => Err(NO_DEVICE.to_string()),
            },
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Plays a stream: on its own track when it has effects, else on its bus or the world track.
    fn play_streaming(
        &mut self,
        data: StreamingSoundData<FromFileError>,
        p: &PlayParams,
        custom: &mut Option<CustomTrack>,
    ) -> Result<Handle, String> {
        if let Some(c) = custom.as_mut() {
            return c.track.play(data).map(Handle::Streaming).map_err(|e| e.to_string());
        }
        match p.bus {
            Some(bus) => match self.track(bus) {
                Some(bus) => bus.track.play(data).map(Handle::Streaming).map_err(|e| e.to_string()),
                None => Err(NO_DEVICE.to_string()),
            },
            None => match self.world_track() {
                Some(world) => world.track.play(data).map(Handle::Streaming).map_err(|e| e.to_string()),
                None => Err(NO_DEVICE.to_string()),
            },
        }
    }

    /// The sub-track an effected sound plays on (binaural, occlusion or both), under its bus or the world track.
    fn custom_track(&mut self, p: &PlayParams) -> Result<CustomTrack, String> {
        let mut builder = TrackBuilder::new().sub_track_capacity(0).sound_capacity(1);
        let hrtf = p.hrtf.then(|| builder.add_effect(hrtf::HrtfBuilder));
        let filter = p.occlusion.then(|| {
            // A clear sound starts with the filter out of the mix; the first SetOcclusion narrows it.
            builder.add_effect(FilterBuilder::new().cutoff(f64::from(CLEAR_CUTOFF_HZ)).mix(Mix::DRY))
        });
        let created = match p.bus {
            Some(bus) => match self.track(bus) {
                Some(bus) => bus.track.add_sub_track(builder).map_err(|e| e.to_string()),
                None => Err(NO_DEVICE.to_string()),
            },
            None => match self.world_track() {
                Some(world) => world.track.add_sub_track(builder).map_err(|e| e.to_string()),
                None => Err(NO_DEVICE.to_string()),
            },
        };
        created.map(|track| CustomTrack { track, hrtf, filter })
    }

    /// Plays a long file as a stream; `None` when it cannot load. The web build of kira has no streaming sounds,
    /// so there `play` decodes every file whole instead.
    #[cfg(not(target_arch = "wasm32"))]
    fn play_stream(
        &mut self,
        path: &Path,
        p: &PlayParams,
        rate: PlaybackRate,
        pan: Panning,
        custom: &mut Option<CustomTrack>,
    ) -> Option<(Result<Handle, String>, f64)> {
        let data = Self::stream(path)?;
        let duration = data.duration().as_secs_f64();
        let mut data = data.volume(db(p.volume)).playback_rate(rate).panning(pan).start_time(self.at).loop_region(loop_of(p, duration));
        if p.fade_in > 0.0 {
            data = data.fade_in_tween(tween_at(p.fade_in, self.at));
        }
        Some((self.play_streaming(data, p, custom), duration))
    }

    /// The web build never streams (`long` is false there): this keeps `play` one function on every target.
    #[cfg(target_arch = "wasm32")]
    fn play_stream(
        &mut self,
        _path: &Path,
        _p: &PlayParams,
        _rate: PlaybackRate,
        _pan: Panning,
        _custom: &mut Option<CustomTrack>,
    ) -> Option<(Result<Handle, String>, f64)> {
        None
    }

    fn play(&mut self, id: SoundId, path: &Path, p: PlayParams) {
        if self.manager.is_none() {
            return;
        }
        let rate = PlaybackRate(p.pitch.max(0.01) as f64);
        let pan = Panning(p.pan.clamp(-1.0, 1.0));
        let mut custom = if p.hrtf || p.occlusion {
            match self.custom_track(&p) {
                Ok(track) => Some(track),
                Err(e) => {
                    log::error!("can't create audio track for {}: {e}", path.display());
                    return;
                }
            }
        } else {
            None
        };
        // The web build of kira has no streaming sounds: a long file is decoded whole there.
        let long = !cfg!(target_arch = "wasm32") && spark_core::vfs::size(path).is_some_and(streams);
        let duration;
        let played = if long {
            let Some((played, d)) = self.play_stream(path, &p, rate, pan, &mut custom) else { return };
            duration = d;
            played
        } else {
            let Some(data) = self.load(path) else { return };
            duration = data.duration().as_secs_f64();
            let mut data =
                data.volume(db(p.volume)).playback_rate(rate).panning(pan).start_time(self.at).loop_region(loop_of(&p, duration));
            if p.fade_in > 0.0 {
                data = data.fade_in_tween(tween_at(p.fade_in, self.at));
            }
            self.play_static(data, &p, &mut custom)
        };
        match played {
            Ok(handle) => {
                self.sounds.insert(id, (handle, p.bus));
                if let Some(track) = custom {
                    self.custom.insert(id, track);
                }
                self.durations.insert(id, duration);
            }
            Err(e) => log::error!("can't play sound {}: {e}", path.display()),
        }
    }

    /// The sub-track sounds without a bus play on; created on first use with the listener's current reverb.
    fn world_track(&mut self) -> Option<&mut WorldTrack> {
        if self.world.is_none() {
            let zone = self.zone_reverb;
            let mut builder = TrackBuilder::new();
            let reverb = builder
                .add_effect(ReverbBuilder::new().feedback(f64::from(zone.feedback)).damping(f64::from(zone.damping)).mix(Mix(zone.mix)));
            let created = self.manager.as_mut()?.add_sub_track(builder);
            match created {
                Ok(track) => self.world = Some(WorldTrack { track, reverb }),
                Err(e) => {
                    log::error!("can't create the world audio track: {e}");
                    return None;
                }
            }
        }
        self.world.as_mut()
    }

    /// Plays a decoded in-memory sound (a video soundtrack, which has no file to stream from).
    fn play_bytes(&mut self, id: SoundId, bytes: Vec<u8>, p: PlayParams) {
        if self.manager.is_none() {
            return;
        }
        let data = match StaticSoundData::from_cursor(std::io::Cursor::new(bytes)) {
            Ok(data) => data,
            Err(e) => {
                log::error!("can't decode in-memory sound (a video soundtrack): {e}");
                return;
            }
        };
        let duration = data.duration().as_secs_f64();
        let rate = PlaybackRate(p.pitch.max(0.01) as f64);
        let pan = Panning(p.pan.clamp(-1.0, 1.0));
        let mut custom = if p.hrtf || p.occlusion {
            match self.custom_track(&p) {
                Ok(track) => Some(track),
                Err(e) => {
                    log::error!("can't create an audio track for an in-memory sound: {e}");
                    return;
                }
            }
        } else {
            None
        };
        let mut data = data.volume(db(p.volume)).playback_rate(rate).panning(pan).loop_region(loop_of(&p, duration));
        if p.fade_in > 0.0 {
            data = data.fade_in_tween(tween(p.fade_in));
        }
        match self.play_static(data, &p, &mut custom) {
            Ok(handle) => {
                self.sounds.insert(id, (handle, p.bus));
                if let Some(track) = custom {
                    self.custom.insert(id, track);
                }
                self.durations.insert(id, duration);
            }
            Err(e) => log::error!("can't play in-memory sound: {e}"),
        }
    }

    fn play_feed(&mut self, id: SoundId, feed: &spark_core::audio::Feed, p: PlayParams) {
        let Some(source) = feed.take().filter(|_| self.manager.is_some()) else { return };
        let data = feed::FeedData { source, params: p };
        let played = if p.hrtf || p.occlusion {
            self.custom_track(&p).and_then(|mut custom| {
                let handle = custom.track.play(data).map_err(|e| e.to_string());
                self.custom.insert(id, custom);
                handle
            })
        } else {
            let track = match p.bus {
                Some(bus) => self.track(bus).map(|b| &mut b.track),
                None => self.world_track().map(|w| &mut w.track),
            };
            track.ok_or_else(|| NO_DEVICE.to_string()).and_then(|t| t.play(data).map_err(|e| e.to_string()))
        };
        match played {
            Ok(handle) => {
                self.sounds.insert(id, (Handle::Feed(handle), p.bus));
            }
            Err(e) => log::error!("can't play a made sound: {e}"),
        }
    }

    fn track(&mut self, bus: BusId) -> Option<&mut Bus> {
        if !self.buses.contains_key(&bus) {
            let off = BusEffects::default();
            let zone = self.zone_reverb;
            let mut builder = TrackBuilder::new();
            let lowpass = builder.add_effect(FilterBuilder::new().cutoff(f64::from(off.lowpass)).mix(Mix::DRY));
            let eq_low =
                builder.add_effect(EqFilterBuilder::new(EqFilterKind::LowShelf, f64::from(off.eq_low_frequency), Decibels(0.0), 0.707));
            let eq_mid = builder.add_effect(EqFilterBuilder::new(EqFilterKind::Bell, f64::from(off.eq_mid_frequency), Decibels(0.0), 1.0));
            let eq_high =
                builder.add_effect(EqFilterBuilder::new(EqFilterKind::HighShelf, f64::from(off.eq_high_frequency), Decibels(0.0), 0.707));
            let compressor = builder.add_effect(CompressorBuilder::new().threshold(f64::from(off.compressor_threshold)).ratio(1.0));
            use effects::{Build, Chorus, Distortion, Limiter, Phaser, PitchShift};
            let distortion = builder.add_effect(Build::<Distortion, 2>::new([0.0, 1.0]));
            let pitch = builder.add_effect(Build::<PitchShift, 2>::new([0.0, 1.0]));
            let chorus = builder.add_effect(Build::<Chorus, 3>::new([0.0, off.chorus_rate, off.chorus_depth]));
            let phaser = builder.add_effect(Build::<Phaser, 3>::new([0.0, off.phaser_rate, off.phaser_feedback]));
            let delay = builder.add_effect(delay::DelayBuilder);
            let reverb = builder.add_effect(ReverbBuilder::new().feedback(f64::from(off.room)).mix(Mix::DRY));
            let zone_reverb = builder
                .add_effect(ReverbBuilder::new().feedback(f64::from(zone.feedback)).damping(f64::from(zone.damping)).mix(Mix(zone.mix)));
            let limiter = builder.add_effect(Build::<Limiter, 2>::new([0.0, 1.0]));
            let created = self.manager.as_mut()?.add_sub_track(builder);
            match created {
                Ok(track) => {
                    let made = Bus {
                        track,
                        lowpass,
                        reverb,
                        zone_reverb,
                        compressor,
                        eq_low,
                        eq_mid,
                        eq_high,
                        delay,
                        distortion,
                        pitch,
                        chorus,
                        phaser,
                        limiter,
                    };
                    self.buses.insert(bus, made);
                }
                Err(e) => {
                    log::error!("can't create audio bus: {e}");
                    return None;
                }
            }
        }
        self.buses.get_mut(&bus)
    }

    fn run(&mut self, command: AudioCommand) {
        match command {
            AudioCommand::Sync { at, commands } => {
                self.at = match &self.clock {
                    Some(clock) => StartTime::ClockTime(ClockTime::from_ticks_f64(clock, at.max(0.0))),
                    None => StartTime::Immediate,
                };
                for command in commands {
                    self.run(command);
                }
                self.at = StartTime::Immediate;
            }
            AudioCommand::Play { id, path, params } => self.play(id, &path, params),
            AudioCommand::PlayFeed { id, feed, params } => self.play_feed(id, &feed, params),
            AudioCommand::PlayBytes { id, bytes, params } => self.play_bytes(id, bytes, params),
            AudioCommand::Stop { id, fade } => {
                if let Some((h, _)) = self.sounds.get_mut(&id) {
                    h.stop(tween_at(fade, self.at));
                }
            }
            AudioCommand::Pause { id, paused, fade } => {
                if let Some((h, _)) = self.sounds.get_mut(&id) {
                    if paused {
                        h.pause(tween_at(fade, self.at));
                    } else {
                        h.resume(tween_at(fade, self.at));
                    }
                }
            }
            AudioCommand::SetVolume { id, volume, fade } => {
                if let Some((h, _)) = self.sounds.get_mut(&id) {
                    h.set_volume(db(volume), tween_at(fade, self.at));
                }
            }
            AudioCommand::SetPitch { id, pitch, fade } => {
                if let Some((h, _)) = self.sounds.get_mut(&id) {
                    h.set_playback_rate(PlaybackRate(pitch.max(0.01) as f64), tween(fade));
                }
            }
            AudioCommand::SetPan { id, pan } => {
                if let Some((h, _)) = self.sounds.get_mut(&id) {
                    h.set_panning(Panning(pan.clamp(-1.0, 1.0)), tween(0.0));
                }
            }
            AudioCommand::Seek { id, position } => {
                if let Some((h, _)) = self.sounds.get_mut(&id) {
                    h.seek_to(f64::from(position.max(0.0)));
                }
            }
            AudioCommand::SetDirection { id, direction } => {
                if let Some(effect) = self.custom.get(&id).and_then(|custom| custom.hrtf.as_ref()) {
                    effect.set(direction.x, direction.y, direction.z);
                }
            }
            AudioCommand::Reverb { mix, feedback, damping, fade } => {
                self.set_zone_reverb(ZoneReverb { mix, feedback, damping }, fade);
            }
            AudioCommand::SetOcclusion { id, open, fade } => self.set_occlusion(id, open, fade),
            AudioCommand::StopAll { fade } => {
                for (h, _) in self.sounds.values_mut() {
                    h.stop(tween(fade));
                }
            }
            AudioCommand::BusVolume { bus, volume, fade } => {
                if let Some(t) = self.track(bus) {
                    t.track.set_volume(db(volume), tween(fade));
                }
            }
            AudioCommand::BusEffects { bus, effects, fade } => {
                if let Some(b) = self.track(bus) {
                    b.lowpass.set_cutoff(f64::from(effects.lowpass), tween(fade));
                    // The filter lets nothing through unchanged: without a cutoff it is out of the mix.
                    b.lowpass.set_mix(if effects.lowpass >= 20_000.0 { Mix::DRY } else { Mix::WET }, tween(fade));
                    b.reverb.set_feedback(f64::from(effects.room) * 0.95, tween(fade));
                    b.reverb.set_mix(Mix(effects.reverb), tween(fade));
                    b.compressor.set_threshold(f64::from(effects.compressor_threshold), tween(fade));
                    b.compressor.set_ratio(f64::from(effects.compressor_ratio), tween(fade));
                    b.compressor.set_attack_duration(Duration::from_secs_f32(effects.compressor_attack), tween(fade));
                    b.compressor.set_release_duration(Duration::from_secs_f32(effects.compressor_release), tween(fade));
                    b.compressor.set_makeup_gain(Decibels(effects.compressor_makeup), tween(fade));
                    b.eq_low.set_frequency(f64::from(effects.eq_low_frequency), tween(fade));
                    b.eq_mid.set_frequency(f64::from(effects.eq_mid_frequency), tween(fade));
                    b.eq_high.set_frequency(f64::from(effects.eq_high_frequency), tween(fade));
                    b.eq_low.set_gain(Decibels(effects.eq_low), tween(fade));
                    b.eq_mid.set_gain(Decibels(effects.eq_mid), tween(fade));
                    b.eq_high.set_gain(Decibels(effects.eq_high), tween(fade));
                    b.eq_mid.set_q(f64::from(effects.eq_mid_q), tween(fade));
                    b.delay.set(effects.delay_time, effects.delay_feedback, effects.delay_mix, fade);
                    let on = |v: bool| if v { 1.0 } else { 0.0 };
                    let factor = |db: f32| 10f32.powf(db / 20.0);
                    b.distortion.set([effects.distortion_mix, factor(effects.distortion_drive)], fade);
                    b.pitch.set([on(effects.pitch_shift != 0.0), 2f32.powf(effects.pitch_shift / 12.0)], fade);
                    b.chorus.set([effects.chorus_mix, effects.chorus_rate, effects.chorus_depth], fade);
                    b.phaser.set([effects.phaser_mix, effects.phaser_rate, effects.phaser_feedback], fade);
                    b.limiter.set([on(effects.limiter < 0.0), factor(effects.limiter)], fade);
                }
            }
            AudioCommand::StopBus { bus, fade } => {
                for (h, b) in self.sounds.values_mut() {
                    if *b == Some(bus) {
                        h.stop(tween(fade));
                    }
                }
            }
            AudioCommand::PauseBus { bus, paused, fade } => {
                if let Some(t) = self.track(bus) {
                    if paused { t.track.pause(tween(fade)) } else { t.track.resume(tween(fade)) }
                }
            }
            AudioCommand::ClearCache => self.cache.clear(),
            AudioCommand::MasterVolume { volume } => {
                if let Some(manager) = self.manager.as_mut() {
                    manager.main_track().set_volume(db(volume), tween(0.0));
                }
            }
        }
    }

    /// Reverb zones changed: apply them to the world track and every bus (and remember them for later tracks).
    fn set_zone_reverb(&mut self, zone: ZoneReverb, fade: f32) {
        self.zone_reverb = zone;
        let t = tween(fade);
        if let Some(world) = self.world.as_mut() {
            world.reverb.set_feedback(f64::from(zone.feedback), t);
            world.reverb.set_damping(f64::from(zone.damping), t);
            world.reverb.set_mix(Mix(zone.mix), t);
        }
        for bus in self.buses.values_mut() {
            bus.zone_reverb.set_feedback(f64::from(zone.feedback), t);
            bus.zone_reverb.set_damping(f64::from(zone.damping), t);
            bus.zone_reverb.set_mix(Mix(zone.mix), t);
        }
    }

    /// A blocked sound loses its highs as well as its volume; the filter is only on sounds that asked for it.
    fn set_occlusion(&mut self, id: SoundId, open: f32, fade: f32) {
        let Some(custom) = self.custom.get_mut(&id) else { return };
        let Some(filter) = custom.filter.as_mut() else { return };
        let t = tween(fade.min(OCCLUSION_TWEEN_SECONDS));
        filter.set_cutoff(f64::from(occlusion_cutoff(open)), t);
        // At full clarity the filter is dry, so it does not colour an open sound at all.
        filter.set_mix(if open >= FILTER_DRY_OPEN { Mix::DRY } else { Mix::WET }, t);
    }
}

/// What a command that needs an open device is told when there is none.
const NO_DEVICE: &str = "no audio device";

impl<H: DeviceHost> AudioBackend for KiraBackend<H>
where
    H::Backend: Send,
{
    fn prepare_device(&mut self) {
        self.poll_device();
        self.prepared = true;
    }

    fn apply(&mut self, commands: Vec<AudioCommand>) {
        // Poll exactly once. Switching again after the world prepared its mix would let new
        // sounds start on the default settings of a device it has never seen.
        if !std::mem::take(&mut self.prepared) {
            self.poll_device();
        }
        self.sounds.retain(|_, (h, _)| h.state() != PlaybackState::Stopped);
        self.custom.retain(|id, _| self.sounds.contains_key(id));
        // Keep a bounded history to distinguish completed tracks from tracks
        // that failed to start, even after another command pruned the handle.
        while self.durations.len() > 8192 {
            let oldest = self.durations.keys().filter(|id| !self.sounds.contains_key(id)).min().copied();
            let Some(oldest) = oldest else { break };
            self.durations.remove(&oldest);
        }
        if self.manager.is_none() {
            // No device: a command has nothing to act on, and per-sound errors would flood the log for the
            // whole gap (one line per episode is logged by the lifecycle). The world re-sends the mixer and
            // resumes its playlists when the epoch changes, so nothing the game asked for is lost.
            if commands.iter().any(|command| matches!(command, AudioCommand::ClearCache)) {
                self.cache.clear();
            }
            return;
        }
        for command in commands {
            self.run(command);
        }
    }

    fn is_playing(&self, id: SoundId) -> bool {
        self.sounds.get(&id).is_some_and(|(h, _)| !matches!(h.state(), PlaybackState::Stopped | PlaybackState::Stopping))
    }

    fn is_active(&self, id: SoundId) -> bool {
        self.sounds.get(&id).is_some_and(|(h, _)| h.state() != PlaybackState::Stopped)
    }

    fn progress(&self, id: SoundId) -> Option<(f64, f64)> {
        let duration = *self.durations.get(&id)?;
        Some((self.sounds.get(&id).map_or(duration, |sound| sound.0.position()), duration))
    }

    fn clock(&self) -> Option<f64> {
        let now = self.clock.as_ref()?.time();
        Some(now.ticks as f64 + now.fraction)
    }

    fn report(&self) -> Option<BackendReport> {
        Some(BackendReport {
            // A report names a device only while one is open; the last name is for the log lines.
            device: if self.manager.is_some() { self.device.clone() } else { String::new() },
            status: self.status,
            event: self.event,
            recoveries: self.recoveries,
            last_gap_ms: self.last_gap_ms.min(MAX_GAP_MS),
            active_streams: self.active_streams(),
            cache_entries: self.cache_entries(),
        })
    }

    fn device_epoch(&self) -> u64 {
        self.epoch
    }

    fn set_halted(&mut self, halted: bool) {
        // Long enough not to click.
        let fade = tween(0.02);
        if halted {
            for (id, (handle, _)) in &mut self.sounds {
                // What the game itself has paused stays paused afterwards.
                if matches!(handle.state(), PlaybackState::Playing | PlaybackState::Resuming | PlaybackState::WaitingToResume) {
                    handle.pause(fade);
                    self.halted.push(*id);
                }
            }
        } else {
            for id in self.halted.drain(..) {
                if let Some((handle, _)) = self.sounds.get_mut(&id) {
                    handle.resume(fade);
                }
            }
        }
        if let Some(clock) = &mut self.clock {
            if halted { clock.pause() } else { clock.start() }
        }
    }

    fn is_device_ready(&self) -> bool {
        self.manager.is_some()
    }
}

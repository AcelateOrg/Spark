//! Where the output device comes from, and how a machine with no speaker can still prove that a lost
//! device is reopened.
//!
//! A [DeviceHost] hands the backend a kira [AudioManager] for the default output device: [CpalHost]
//! on a real machine. [SilentDevice] is a fake device with a real kira backend but no hardware, which a
//! test unplugs and plugs back in, so device-loss recovery runs where there is no sound card.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kira::backend::{Backend, Renderer};
use kira::{AudioManager, AudioManagerSettings};

use spark_core::audio::MAX_GAP_MS;

/// Fast reopen attempts one loss episode gets before the backend reports it gave up. After that it is
/// `unavailable` but still probes once every [GAVE_UP_PROBE_MS], so a device that returns later (a headset
/// plugged back in after a minute) is picked up instead of leaving the game silent for the rest of the session.
pub const MAX_RECOVERY_ATTEMPTS: u32 = 20;

/// Wait between two probes once the fast attempts are spent, in milliseconds.
pub const GAVE_UP_PROBE_MS: u64 = 5_000;

/// Wait before the next reopen attempt after a failed one, in milliseconds.
///
/// The first attempt after a loss is immediate; every later one waits, and the wait doubles per failed
/// attempt up to [MAX_BACKOFF_MS].
pub const RECOVERY_BACKOFF_MS: u64 = 50;

/// Longest wait between two reopen attempts, in milliseconds: the doubling stops here.
pub const MAX_BACKOFF_MS: u64 = 1_000;

/// Why a [DeviceHost] could not give the backend an output device.
///
/// `code` is one of the coded slugs `"no-default-device"`, `"device-open-failed"` or `"stream-error"`:
/// it names the failure in the log line and in the mixer dump, and it is not a message a tool parses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoDevice {
    /// Coded slug of the failure (`"no-default-device"`, `"device-open-failed"`, `"stream-error"`).
    pub code: &'static str,
    /// Human-readable detail for the log (a driver message, not a stable identifier).
    pub detail: String,
}

impl NoDevice {
    /// A coded failure with its detail.
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }
}

impl std::fmt::Display for NoDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

/// A kira backend that can say which device it opened and whether its stream is still alive.
pub trait DeviceProbe: Backend {
    /// Name of the device behind this backend, as the OS reports it (`""` when it cannot say).
    fn device_name(&mut self) -> String;

    /// The stream error the OS reported since the last call, if any. Drains the queue: an error is not
    /// reported twice, and a frame with a healthy stream does no work.
    fn stream_error(&mut self) -> Option<String>;
}

/// Opens (and reopens) the output device.
///
/// The backend asks the host for a manager when it starts and every time a lost device is retried, so a
/// host that never has a device (a headless build, a CI machine, a test) fails with a [NoDevice]
/// instead of panicking.
pub trait DeviceHost: Send + 'static {
    /// The kira backend this host opens.
    type Backend: DeviceProbe;

    /// Opens the default output device.
    fn open(&mut self) -> Result<AudioManager<Self::Backend>, NoDevice>;
}

/// Everything that is heard goes through here.
fn main_track() -> kira::track::MainTrackBuilder {
    let mut track = kira::track::MainTrackBuilder::new();
    track.add_effect(crate::tap::TapBuilder);
    track
}

/// The default output device of this machine, through cpal.
pub struct CpalHost;

impl DeviceHost for CpalHost {
    type Backend = kira::backend::cpal::CpalBackend;

    fn open(&mut self) -> Result<AudioManager<Self::Backend>, NoDevice> {
        let settings = AudioManagerSettings { main_track_builder: main_track(), ..Default::default() };
        AudioManager::<Self::Backend>::new(settings).map_err(cpal_no_device)
    }
}

/// The coded slug of a cpal backend failure: a machine without a sound card is not the same state as a
/// device that exists and refuses to open, and a report says which one it is.
fn cpal_no_device(error: kira::backend::cpal::Error) -> NoDevice {
    let code = match error {
        kira::backend::cpal::Error::NoDefaultOutputDevice => "no-default-device",
        _ => "device-open-failed",
    };
    NoDevice::new(code, error.to_string())
}

/// In a browser the output is the page's Web Audio context: there is no device list to name, and cpal reports no
/// stream errors there.
#[cfg(target_arch = "wasm32")]
impl DeviceProbe for kira::backend::cpal::CpalBackend {
    fn device_name(&mut self) -> String {
        "browser".into()
    }

    fn stream_error(&mut self) -> Option<String> {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DeviceProbe for kira::backend::cpal::CpalBackend {
    fn device_name(&mut self) -> String {
        use kira::backend::cpal::cpal::traits::{DeviceTrait, HostTrait};
        // cpal is a system call: the backend asks once per open and keeps the name, never per frame.
        // cpal 0.18 has no Device::name(): the name is a field of the device description.
        let host = kira::backend::cpal::cpal::default_host();
        match host.default_output_device().and_then(|device| device.description().ok()) {
            Some(description) => description.name().to_string(),
            None => String::new(),
        }
    }

    fn stream_error(&mut self) -> Option<String> {
        use kira::backend::cpal::cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        let mut reported = None;
        while let Some(error) = self.pop_error() {
            // The stream goes on after these: a late buffer is one click, and a reopened device would stop every sound.
            if matches!(error.kind(), Xrun | DeviceChanged | RealtimeDenied) {
                log::debug!("audio stream: {error}");
                continue;
            }
            reported = Some(error.to_string());
        }
        reported
    }
}

/// Sample rate of a silent device: the sounds are never mixed, but kira wants a rate to plan with.
const SILENT_SAMPLE_RATE: u32 = 44_100;

/// The stream error a silent device reports while it is unplugged.
const SILENT_LOST: &str = "silent-device-lost";

/// State shared by a [SilentDevice], its [SilentControl] and its kira backend.
struct SilentState {
    name: Mutex<String>,
    lost: AtomicBool,
    opens: AtomicU32,
}

impl SilentState {
    fn new(name: &str) -> Self {
        Self { name: Mutex::new(name.to_string()), lost: AtomicBool::new(false), opens: AtomicU32::new(0) }
    }

    fn name(&self) -> String {
        match self.name.lock() {
            Ok(name) => name.clone(),
            Err(_) => String::new(),
        }
    }
}

/// The injection point for device-loss tests: a device that opens like a real one, plays nothing, and
/// can be unplugged and plugged back in from the test.
///
/// It is always compiled, not a `cfg(test)` helper, so an integration test of another crate (and a machine
/// with no sound card) can drive the whole recovery path:
///
/// ```ignore
/// let device = spark_audio::SilentDevice::new("Speakers");
/// let control = device.control();
/// let backend = spark_audio::KiraBackend::open_on(device).expect("a silent device opens");
/// control.lose();                       // the stream reports an error; a reopen fails
/// // ... frames run here, audio reports DeviceStatus::Lost ...
/// control.restore("USB Headset");       // a (different) device comes back
/// // ... frames run here, audio reports DeviceStatus::Recovered, device_epoch() == 1 ...
/// ```
///
/// While it is lost, [DeviceHost::open] fails with `code = "no-default-device"` like a machine with
/// nothing plugged in, and only a successful open counts in [SilentControl::opens].
pub struct SilentDevice {
    state: Arc<SilentState>,
}

impl SilentDevice {
    /// A device under `name` that is plugged in and opens on the first attempt.
    pub fn new(name: &str) -> Self {
        Self { state: Arc::new(SilentState::new(name)) }
    }

    /// The handle a test unplugs and replugs this device with.
    pub fn control(&self) -> SilentControl {
        SilentControl { state: Arc::clone(&self.state) }
    }
}

/// Unplugs and replugs a [SilentDevice]: the test's hand on the fake hardware.
#[derive(Clone)]
pub struct SilentControl {
    state: Arc<SilentState>,
}

impl SilentControl {
    /// The device disappears: the open stream reports an error and a reopen fails until
    /// [SilentControl::restore] plugs a device back in.
    pub fn lose(&self) {
        self.state.lost.store(true, Ordering::SeqCst);
    }

    /// A device is plugged back in under `name`: the next reopen attempt succeeds, and that attempt is
    /// what makes the backend count a recovery and bump its epoch.
    pub fn restore(&self, name: &str) {
        if let Ok(mut current) = self.state.name.lock() {
            *current = name.to_string();
        }
        self.state.lost.store(false, Ordering::SeqCst);
    }

    /// How many times a device was opened successfully (a failed attempt is not an open).
    pub fn opens(&self) -> u32 {
        self.state.opens.load(Ordering::SeqCst)
    }

    /// The name the device would report now.
    pub fn name(&self) -> String {
        self.state.name()
    }
}

impl DeviceHost for SilentDevice {
    type Backend = SilentBackend;

    fn open(&mut self) -> Result<AudioManager<Self::Backend>, NoDevice> {
        if self.state.lost.load(Ordering::SeqCst) {
            // Nothing is plugged in: the same coded state a machine with no sound card reports.
            return Err(NoDevice::new("no-default-device", "the silent device is unplugged"));
        }
        let settings = AudioManagerSettings::<SilentBackend> {
            backend_settings: SilentSettings { state: Arc::clone(&self.state) },
            main_track_builder: main_track(),
            ..Default::default()
        };
        let manager = AudioManager::<Self::Backend>::new(settings)
            .map_err(|()| NoDevice::new("device-open-failed", "the silent backend refused to start"))?;
        self.state.opens.fetch_add(1, Ordering::SeqCst);
        Ok(manager)
    }
}

/// Settings of a [SilentBackend]: the fake device state it reports on.
pub struct SilentSettings {
    state: Arc<SilentState>,
}

impl Default for SilentSettings {
    fn default() -> Self {
        Self { state: Arc::new(SilentState::new("")) }
    }
}

/// The kira backend of a [SilentDevice]: it stores the renderer of the stream and never mixes a frame,
/// so a test needs no audio thread and no hardware. Modelled on kira's own mock backend.
pub struct SilentBackend {
    state: Arc<SilentState>,
    /// The renderer of the open stream: kept alive, because dropping it ends the stream, and never
    /// processed, because a silent device plays nothing.
    renderer: Option<Mutex<Renderer>>,
}

impl Backend for SilentBackend {
    type Settings = SilentSettings;
    type Error = ();

    fn setup(settings: Self::Settings, _internal_buffer_size: usize) -> Result<(Self, u32), Self::Error> {
        Ok((Self { state: settings.state, renderer: None }, SILENT_SAMPLE_RATE))
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), Self::Error> {
        self.renderer = Some(Mutex::new(renderer));
        Ok(())
    }
}

impl DeviceProbe for SilentBackend {
    fn device_name(&mut self) -> String {
        self.state.name()
    }

    fn stream_error(&mut self) -> Option<String> {
        if self.state.lost.load(Ordering::SeqCst) { Some(SILENT_LOST.to_string()) } else { None }
    }
}

/// Wait before reopen attempt number `attempt` (1-based), after an earlier attempt failed.
pub(crate) fn backoff_ms(attempt: u32) -> u64 {
    // One doubling per failed attempt; the shift is bounded so a huge counter cannot overflow.
    let doublings = attempt.saturating_sub(1).min(16);
    RECOVERY_BACKOFF_MS.saturating_mul(1_u64 << doublings).min(MAX_BACKOFF_MS)
}

/// Whether a loss episode that already spent `attempts` has another attempt left.
pub(crate) fn attempts_left(attempts: u32) -> bool {
    attempts < MAX_RECOVERY_ATTEMPTS
}

/// Silent milliseconds of a loss, capped at the limit a report states.
pub(crate) fn gap_ms(elapsed: Duration) -> u32 {
    u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX).min(MAX_GAP_MS)
}

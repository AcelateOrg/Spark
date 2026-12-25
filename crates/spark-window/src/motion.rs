//! Motion sensors of PlayStation pads, read next to gilrs, which does not know about them.
//!
//! A thread owns the devices: opening and listing them takes too long for a frame. It only starts when a game asks for
//! motion. Spark only reads. Reading the calibration makes a pad on Bluetooth send its full reports.

use hidapi::{BusType, HidApi, HidDevice};
use spark_core::Vec3;
use spark_core::pad_motion::{Motion, Tracker};
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub(crate) const SONY: u16 = 0x054c;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    DualShock4,
    DualSense,
}

fn kind(product: u16) -> Option<Kind> {
    match product {
        0x05c4 | 0x09cc | 0x0ba0 => Some(Kind::DualShock4),
        0x0ce6 | 0x0df2 => Some(Kind::DualSense),
        _ => None,
    }
}

/// What the thread found out about one device.
struct Slot {
    path: CString,
    product: u16,
    tracker: Tracker,
}

struct Shared {
    slots: Mutex<Vec<Slot>>,
    /// Pads came or went.
    look: AtomicBool,
    stop: AtomicBool,
}

pub(crate) struct Sensors(Arc<Shared>);

impl Sensors {
    pub fn start() -> Option<Self> {
        let shared = Arc::new(Shared { slots: Mutex::default(), look: AtomicBool::new(true), stop: AtomicBool::new(false) });
        let theirs = shared.clone();
        std::thread::Builder::new()
            .name("gamepad motion".into())
            .spawn(move || run(&theirs))
            .map_err(|e| log::warn!("gamepad motion: {e}"))
            .ok()?;
        Some(Self(shared))
    }

    /// Pads were connected or disconnected.
    pub fn look_again(&self) {
        self.0.look.store(true, Ordering::Relaxed);
    }

    /// New motion as (product, number among the pads of this product, motion).
    pub fn take(&self) -> Vec<(u16, usize, Motion)> {
        let mut slots = self.0.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        for i in 0..slots.len() {
            let product = slots[i].product;
            let nth = slots[..i].iter().filter(|s| s.product == product).count();
            if let Some(motion) = slots[i].tracker.take() {
                out.push((product, nth, motion));
            }
        }
        out
    }
}

impl Drop for Sensors {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

struct Pad {
    path: CString,
    device: HidDevice,
    kind: Kind,
    scale: Calibration,
    clock: Option<u32>,
}

fn run(shared: &Shared) {
    let mut api = match HidApi::new() {
        Ok(api) => api,
        Err(e) => return log::warn!("gamepad motion: {e}"),
    };
    let mut pads: Vec<Pad> = Vec::new();
    // A pad on Bluetooth is listed a moment after it connects, so there is always a second look.
    let mut second = None;
    let mut buffer = [0u8; 128];
    while !shared.stop.load(Ordering::Relaxed) {
        let again = second.is_some_and(|at| Instant::now() >= at);
        if shared.look.swap(false, Ordering::Relaxed) {
            second = Some(Instant::now() + Duration::from_secs(1));
            find(&mut api, &mut pads, shared);
        } else if again {
            second = None;
            find(&mut api, &mut pads, shared);
        }
        pads.retain_mut(|pad| {
            loop {
                match pad.device.read(&mut buffer) {
                    Ok(0) => return true,
                    Ok(n) => pad.report(&buffer[..n], shared),
                    Err(_) => {
                        shared.slots.lock().unwrap_or_else(PoisonError::into_inner).retain(|s| s.path != pad.path);
                        return false;
                    }
                }
            }
        });
        std::thread::sleep(Duration::from_millis(if pads.is_empty() { 100 } else { 3 }));
    }
}

fn find(api: &mut HidApi, pads: &mut Vec<Pad>, shared: &Shared) {
    if let Err(e) = api.reset_devices().and_then(|()| api.add_devices(SONY, 0)) {
        return log::debug!("gamepad motion: {e}");
    }
    for info in api.device_list() {
        // Generic desktop: a joystick or a gamepad. Linux without a readable description says 0.
        let is_pad = matches!((info.usage_page(), info.usage()), (1, 4 | 5) | (0, _));
        let Some(kind) = kind(info.product_id()).filter(|_| is_pad && info.vendor_id() == SONY) else { continue };
        if pads.iter().any(|p| p.path.as_c_str() == info.path()) {
            continue;
        }
        let device = match info.open_device(api) {
            Ok(device) => device,
            Err(e) => {
                log::warn!("gamepad motion: cannot open the pad: {e}");
                continue;
            }
        };
        if device.set_blocking_mode(false).is_err() {
            continue;
        }
        let bluetooth = matches!(info.bus_type(), BusType::Bluetooth);
        let scale = Calibration::read(&device, kind, bluetooth);
        let path = info.path().to_owned();
        let slot = Slot { path: path.clone(), product: info.product_id(), tracker: Tracker::default() };
        shared.slots.lock().unwrap_or_else(PoisonError::into_inner).push(slot);
        pads.push(Pad { path, device, kind, scale, clock: None });
    }
}

impl Pad {
    fn report(&mut self, bytes: &[u8], shared: &Shared) {
        let Some(raw) = Raw::read(self.kind, bytes) else { return };
        let last = self.clock.replace(raw.clock);
        let Some(last) = last else { return };
        let dt = match self.kind {
            // Both clocks run over: a third of a microsecond in 32 bits, 16/3 microseconds in 16 bits.
            Kind::DualSense => raw.clock.wrapping_sub(last) as f32 / 3.0e6,
            Kind::DualShock4 => f32::from((raw.clock as u16).wrapping_sub(last as u16)) * 16.0 / 3.0e6,
        };
        let (gyro, acceleration) = self.scale.apply(&raw);
        let mut slots = shared.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.iter_mut().find(|s| s.path == self.path) {
            slot.tracker.sample(gyro, acceleration, dt);
        }
    }
}

fn word(bytes: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([bytes[at], bytes[at + 1]])
}

struct Raw {
    gyro: [i16; 3],
    acceleration: [i16; 3],
    clock: u32,
}

impl Raw {
    /// The sensors inside an input report; `None` for the short reports of Bluetooth, which have none.
    fn read(kind: Kind, bytes: &[u8]) -> Option<Self> {
        // Where the part that USB and Bluetooth share begins.
        let start = match (kind, bytes.first()?) {
            (_, 0x01) if bytes.len() >= 64 => 1,
            (Kind::DualSense, 0x31) => 2,
            (Kind::DualShock4, 0x11) => 3,
            _ => return None,
        };
        let body = bytes.get(start..start + 32)?;
        let three = |at| [word(body, at), word(body, at + 2), word(body, at + 4)];
        Some(match kind {
            Kind::DualSense => {
                Self { gyro: three(15), acceleration: three(21), clock: u32::from_le_bytes([body[27], body[28], body[29], body[30]]) }
            }
            Kind::DualShock4 => Self { gyro: three(12), acceleration: three(18), clock: u32::from(word(body, 9) as u16) },
        })
    }
}

/// How the numbers of this very pad become radians per second and g.
#[derive(Clone, Copy, Debug)]
struct Calibration {
    gyro: Vec3,
    zero: Vec3,
    acceleration: Vec3,
}

impl Default for Calibration {
    /// Of a pad without a (sane) calibration, as clones are: 2000 degrees per second and 4 g fill the range.
    fn default() -> Self {
        let gyro = 2000f32.to_radians() / f32::from(i16::MAX);
        Self { gyro: Vec3::splat(gyro), zero: Vec3::ZERO, acceleration: Vec3::splat(1.0 / 8192.0) }
    }
}

impl Calibration {
    fn read(device: &HidDevice, kind: Kind, bluetooth: bool) -> Self {
        let mut bytes = [0u8; 64];
        bytes[0] = if kind == Kind::DualShock4 && !bluetooth { 0x02 } else { 0x05 };
        match device.get_feature_report(&mut bytes) {
            Ok(n) if n >= 35 => Self::parse(&bytes, kind == Kind::DualShock4 && bluetooth),
            _ => Self::default(),
        }
    }

    /// `apart`: the three upper values come first, then the three lower ones, instead of in pairs.
    fn parse(bytes: &[u8; 64], apart: bool) -> Self {
        let at = |i| f32::from(word(bytes, i));
        let mut out = Self::default();
        let speed = at(19) + at(21);
        for axis in 0..3 {
            let (plus, minus) = if apart { (7 + axis * 2, 13 + axis * 2) } else { (7 + axis * 4, 9 + axis * 4) };
            let rest = at(1 + axis * 2);
            let range = (at(plus) - rest).abs() + (at(minus) - rest).abs();
            if range > 0.0 && speed > 0.0 {
                out.gyro[axis] = (speed / range).to_radians();
            }
            let (plus, minus) = (at(23 + axis * 4), at(25 + axis * 4));
            if plus > minus {
                out.zero[axis] = f32::midpoint(plus, minus);
                out.acceleration[axis] = 2.0 / (plus - minus);
            }
        }
        out
    }

    fn apply(&self, raw: &Raw) -> (Vec3, Vec3) {
        let float = |v: [i16; 3]| Vec3::from_array(v.map(f32::from));
        (float(raw.gyro) * self.gyro, (float(raw.acceleration) - self.zero) * self.acceleration)
    }
}

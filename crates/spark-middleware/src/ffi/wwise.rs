//! The bridge to Wwise, `sdk/spark_wwise.h`.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const ABI: u32 = 1;

/// `spark_wwise_settings`.
#[repr(C)]
struct RawSettings {
    size: u32,
    voices: u32,
    banks: *const c_char,
    language: *const c_char,
}

/// `spark_wwise_place`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawPlace {
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
}

/// `spark_wwise_note`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct RawNote {
    pub kind: u32,
    pub playing: u32,
    pub bar: i32,
    pub beat: i32,
    pub tempo: f32,
    name: [u8; 64],
}

const _: () = assert!(size_of::<RawPlace>() == 36);
const _: () = assert!(size_of::<RawNote>() == 84);

impl RawNote {
    pub(crate) fn name(&self) -> String {
        let end = self.name.iter().position(|b| *b == 0).unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..end]).into_owned()
    }
}

functions! {
    Bridge, "C" {
        version = "spark_wwise_version": () -> *const c_char;
        start = "spark_wwise_start": (*const RawSettings) -> i32;
        end = "spark_wwise_stop": ();
        update = "spark_wwise_update": () -> i32;
        suspend = "spark_wwise_suspend": (i32) -> i32;
        volume = "spark_wwise_volume": (f32) -> i32;
        load_bank = "spark_wwise_load_bank": (*const c_void, u32, *mut u32) -> i32;
        unload_bank = "spark_wwise_unload_bank": (u32) -> i32;
        add = "spark_wwise_add": (u64, *const c_char) -> i32;
        remove = "spark_wwise_remove": (u64) -> i32;
        place = "spark_wwise_place_object": (u64, *const RawPlace) -> i32;
        listeners = "spark_wwise_listeners": (*const u64, u32) -> i32;
        post = "spark_wwise_post": (*const c_char, u64, *mut u32) -> i32;
        stop = "spark_wwise_stop_playing": (u32, i32);
        pause = "spark_wwise_pause": (u32, i32);
        seek = "spark_wwise_seek": (*const c_char, u64, u32, i32) -> i32;
        position = "spark_wwise_position": (u32, *mut i32) -> i32;
        parameter = "spark_wwise_parameter": (*const c_char, f32, u64, u32) -> i32;
        switch = "spark_wwise_switch": (*const c_char, *const c_char, u64) -> i32;
        state = "spark_wwise_state": (*const c_char, *const c_char) -> i32;
        next = "spark_wwise_next": (*mut RawNote) -> i32;
    }
}

functions! {
    /// Asked before the rest is looked up.
    Probe, "C" {
        abi = "spark_wwise_abi": () -> u32;
    }
}

/// An `AKRESULT` that is not `AK_Success`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Failure(pub i32);

pub(crate) type Answer<T = ()> = Result<T, Failure>;

fn done(result: i32) -> Answer {
    if result == 0 { Ok(()) } else { Err(Failure(result)) }
}

/// There is one Wwise in a program.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The running sound engine. Dropping it ends the engine.
pub(crate) struct Wwise {
    f: Bridge,
}

impl Wwise {
    pub(crate) fn start(path: &Path, voices: u32, banks: Option<&CStr>) -> Result<Self, String> {
        let library = load(path)?;
        let probe = Probe::find(library)?;
        // SAFETY: the function takes nothing and gives a number in every version of the bridge.
        let abi = unsafe { (probe.abi)() };
        if abi != ABI {
            return Err(format!("the Wwise bridge speaks version {abi} of its interface, Spark needs {ABI}: build it again"));
        }
        let f = Bridge::find(library)?;
        if TAKEN.swap(true, Ordering::SeqCst) {
            return Err("Wwise runs already, in another game of this program: it can be there only once".into());
        }
        let settings = RawSettings {
            size: size_of::<RawSettings>() as u32,
            voices,
            banks: banks.map_or(std::ptr::null(), CStr::as_ptr),
            language: std::ptr::null(),
        };
        // SAFETY: the settings and the texts in them live during the call.
        let started = done(unsafe { (f.start)(&settings) });
        if let Err(e) = started {
            TAKEN.store(false, Ordering::SeqCst);
            return Err(format!("Wwise does not start (AKRESULT {})", e.0));
        }
        Ok(Self { f })
    }

    pub(crate) fn version(&self) -> String {
        // SAFETY: the bridge gives a text of its own that never changes.
        unsafe { copied((self.f.version)()) }
    }

    pub(crate) fn update(&self) -> Answer {
        // SAFETY: the engine runs, as in every function below: `self` is there only from its start to its end.
        done(unsafe { (self.f.update)() })
    }

    pub(crate) fn suspend(&self, on: bool) -> Answer {
        // SAFETY: the engine runs.
        done(unsafe { (self.f.suspend)(i32::from(on)) })
    }

    pub(crate) fn volume(&self, volume: f32) -> Answer {
        // SAFETY: the engine runs.
        done(unsafe { (self.f.volume)(volume) })
    }

    pub(crate) fn load_bank(&self, bytes: &[u8]) -> Answer<u32> {
        let size = u32::try_from(bytes.len()).map_err(|_| Failure(52))?;
        let mut bank = 0;
        // SAFETY: the bytes are copied during the call.
        done(unsafe { (self.f.load_bank)(bytes.as_ptr().cast(), size, &mut bank) })?;
        Ok(bank)
    }

    pub(crate) fn unload_bank(&self, bank: u32) -> Answer {
        // SAFETY: a number that Wwise looks up, like every bank, object and playing event here.
        done(unsafe { (self.f.unload_bank)(bank) })
    }

    pub(crate) fn add(&self, object: u64, name: &CStr) -> Answer {
        // SAFETY: the name ends with a zero.
        done(unsafe { (self.f.add)(object, name.as_ptr()) })
    }

    pub(crate) fn remove(&self, object: u64) -> Answer {
        // SAFETY: a number.
        done(unsafe { (self.f.remove)(object) })
    }

    pub(crate) fn place(&self, object: u64, place: &RawPlace) -> Answer {
        // SAFETY: a number; the place is read during the call.
        done(unsafe { (self.f.place)(object, place) })
    }

    pub(crate) fn listeners(&self, objects: &[u64]) -> Answer {
        // SAFETY: the list and its length belong together.
        done(unsafe { (self.f.listeners)(objects.as_ptr(), objects.len() as u32) })
    }

    pub(crate) fn post(&self, event: &CStr, object: u64) -> Answer<u32> {
        let mut playing = 0;
        // SAFETY: the name ends with a zero; the place for the answer is ours.
        done(unsafe { (self.f.post)(event.as_ptr(), object, &mut playing) })?;
        Ok(playing)
    }

    pub(crate) fn stop(&self, playing: u32, milliseconds: i32) {
        // SAFETY: a number.
        unsafe { (self.f.stop)(playing, milliseconds) }
    }

    pub(crate) fn pause(&self, playing: u32, on: bool) {
        // SAFETY: a number.
        unsafe { (self.f.pause)(playing, i32::from(on)) }
    }

    pub(crate) fn seek(&self, event: &CStr, object: u64, playing: u32, milliseconds: i32) -> Answer {
        // SAFETY: the name ends with a zero.
        done(unsafe { (self.f.seek)(event.as_ptr(), object, playing, milliseconds) })
    }

    pub(crate) fn position(&self, playing: u32) -> Answer<i32> {
        let mut milliseconds = 0;
        // SAFETY: the place for the answer is ours.
        done(unsafe { (self.f.position)(playing, &mut milliseconds) })?;
        Ok(milliseconds)
    }

    pub(crate) fn parameter(&self, name: &CStr, value: f32, object: u64, playing: u32) -> Answer {
        // SAFETY: the name ends with a zero.
        done(unsafe { (self.f.parameter)(name.as_ptr(), value, object, playing) })
    }

    pub(crate) fn switch(&self, group: &CStr, name: &CStr, object: u64) -> Answer {
        // SAFETY: both names end with a zero.
        done(unsafe { (self.f.switch)(group.as_ptr(), name.as_ptr(), object) })
    }

    pub(crate) fn state(&self, group: &CStr, name: &CStr) -> Answer {
        // SAFETY: both names end with a zero.
        done(unsafe { (self.f.state)(group.as_ptr(), name.as_ptr()) })
    }

    pub(crate) fn next(&self) -> Option<RawNote> {
        let mut note = RawNote { kind: 0, playing: 0, bar: 0, beat: 0, tempo: 0.0, name: [0; 64] };
        // SAFETY: the bridge fills a note of the size of ours, which its version vouches for.
        (unsafe { (self.f.next)(&mut note) } != 0).then_some(note)
    }
}

impl Drop for Wwise {
    fn drop(&mut self) {
        // SAFETY: started by `start` and ended only here.
        unsafe { (self.f.end)() };
        TAKEN.store(false, Ordering::SeqCst);
    }
}

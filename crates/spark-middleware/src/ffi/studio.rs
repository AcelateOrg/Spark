//! FMOD Studio.

use super::*;

/// `FMOD_VECTOR`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Vector {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// `FMOD_3D_ATTRIBUTES`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Attributes {
    pub position: Vector,
    pub velocity: Vector,
    pub forward: Vector,
    pub up: Vector,
}

/// `FMOD_STUDIO_TIMELINE_MARKER_PROPERTIES`.
#[repr(C)]
struct MarkerProperties {
    name: *const c_char,
    position: i32,
}

/// `FMOD_STUDIO_TIMELINE_BEAT_PROPERTIES`.
#[repr(C)]
struct BeatProperties {
    bar: i32,
    beat: i32,
    position: i32,
    tempo: f32,
    upper: i32,
    lower: i32,
}

const _: () = assert!(size_of::<Attributes>() == 48);
const _: () = assert!(size_of::<BeatProperties>() == 24);
const _: () = assert!(size_of::<MarkerProperties>() == size_of::<usize>() * 2);

type Raw = *mut c_void;
type Callback = unsafe extern "system" fn(u32, Raw, *mut c_void) -> i32;

/// `FMOD_STUDIO_EVENT_CALLBACK_TIMELINE_MARKER` and `..._BEAT`.
const MARKER: u32 = 0x800;
const BEAT: u32 = 0x1000;
/// `FMOD_STUDIO_INIT_LIVEUPDATE`.
const LIVE_UPDATE: u32 = 1;
/// `FMOD_INIT_3D_RIGHTHANDED`.
const RIGHT_HANDED: u32 = 4;
/// `FMOD_OUTPUTTYPE_NOSOUND`.
const NO_SOUND: i32 = 2;
/// `FMOD_STUDIO_PLAYBACK_STOPPED`.
const STOPPED: i32 = 2;
/// `FMOD_ERR_HEADER_MISMATCH`.
const MISMATCH: i32 = 20;

functions! {
    /// `fmod_studio.h`. `F_CALL` is `__stdcall` on Windows: "system".
    Studio, "system" {
        create = "FMOD_Studio_System_Create": (*mut Raw, u32) -> i32;
        initialize = "FMOD_Studio_System_Initialize": (Raw, i32, u32, u32, *mut c_void) -> i32;
        release = "FMOD_Studio_System_Release": (Raw) -> i32;
        update = "FMOD_Studio_System_Update": (Raw) -> i32;
        core = "FMOD_Studio_System_GetCoreSystem": (Raw, *mut Raw) -> i32;
        get_event = "FMOD_Studio_System_GetEvent": (Raw, *const c_char, *mut Raw) -> i32;
        get_bus = "FMOD_Studio_System_GetBus": (Raw, *const c_char, *mut Raw) -> i32;
        get_vca = "FMOD_Studio_System_GetVCA": (Raw, *const c_char, *mut Raw) -> i32;
        set_parameter = "FMOD_Studio_System_SetParameterByName": (Raw, *const c_char, f32, i32) -> i32;
        set_label = "FMOD_Studio_System_SetParameterByNameWithLabel": (Raw, *const c_char, *const c_char, i32) -> i32;
        set_listeners = "FMOD_Studio_System_SetNumListeners": (Raw, i32) -> i32;
        place_listener = "FMOD_Studio_System_SetListenerAttributes": (Raw, i32, *const Attributes, *const Vector) -> i32;
        load_bank = "FMOD_Studio_System_LoadBankMemory": (Raw, *const c_char, i32, i32, u32, *mut Raw) -> i32;
        unload_bank = "FMOD_Studio_Bank_Unload": (Raw) -> i32;
        create_instance = "FMOD_Studio_EventDescription_CreateInstance": (Raw, *mut Raw) -> i32;
        start = "FMOD_Studio_EventInstance_Start": (Raw) -> i32;
        stop = "FMOD_Studio_EventInstance_Stop": (Raw, i32) -> i32;
        release_instance = "FMOD_Studio_EventInstance_Release": (Raw) -> i32;
        state = "FMOD_Studio_EventInstance_GetPlaybackState": (Raw, *mut i32) -> i32;
        pause = "FMOD_Studio_EventInstance_SetPaused": (Raw, i32) -> i32;
        volume = "FMOD_Studio_EventInstance_SetVolume": (Raw, f32) -> i32;
        pitch = "FMOD_Studio_EventInstance_SetPitch": (Raw, f32) -> i32;
        place = "FMOD_Studio_EventInstance_Set3DAttributes": (Raw, *mut Attributes) -> i32;
        seek = "FMOD_Studio_EventInstance_SetTimelinePosition": (Raw, i32) -> i32;
        time = "FMOD_Studio_EventInstance_GetTimelinePosition": (Raw, *mut i32) -> i32;
        instance_parameter = "FMOD_Studio_EventInstance_SetParameterByName": (Raw, *const c_char, f32, i32) -> i32;
        instance_label = "FMOD_Studio_EventInstance_SetParameterByNameWithLabel": (Raw, *const c_char, *const c_char, i32) -> i32;
        callback = "FMOD_Studio_EventInstance_SetCallback": (Raw, Option<Callback>, u32) -> i32;
        bus_volume = "FMOD_Studio_Bus_SetVolume": (Raw, f32) -> i32;
        bus_pause = "FMOD_Studio_Bus_SetPaused": (Raw, i32) -> i32;
        bus_mute = "FMOD_Studio_Bus_SetMute": (Raw, i32) -> i32;
        bus_stop = "FMOD_Studio_Bus_StopAllEvents": (Raw, i32) -> i32;
        vca_volume = "FMOD_Studio_VCA_SetVolume": (Raw, f32) -> i32;
    }
}

functions! {
    /// `fmod.h`.
    Core, "system" {
        output = "FMOD_System_SetOutput": (Raw, i32) -> i32;
        suspend = "FMOD_System_MixerSuspend": (Raw) -> i32;
        resume = "FMOD_System_MixerResume": (Raw) -> i32;
        master = "FMOD_System_GetMasterChannelGroup": (Raw, *mut Raw) -> i32;
        group_volume = "FMOD_ChannelGroup_SetVolume": (Raw, f32) -> i32;
    }
}

/// What the callback heard, from the thread of FMOD.
pub(crate) enum Heard {
    Marker { name: String, position: i32 },
    Beat { bar: i32, beat: i32, tempo: f32 },
}

/// By instance. The only way out of a callback: it gets no pointer of ours.
static HEARD: Mutex<Vec<(usize, Heard)>> = Mutex::new(Vec::new());
const MAX_HEARD: usize = 4096;

unsafe extern "system" fn heard(kind: u32, instance: Raw, properties: *mut c_void) -> i32 {
    if properties.is_null() {
        return 0;
    }
    let what = match kind {
        MARKER => {
            // SAFETY: with this kind FMOD passes the properties of a marker, valid during the call.
            let (name, position) = unsafe {
                let p = &*properties.cast::<MarkerProperties>();
                (copied(p.name), p.position)
            };
            Heard::Marker { name, position }
        }
        BEAT => {
            // SAFETY: with this kind FMOD passes the properties of a beat, valid during the call.
            let p = unsafe { &*properties.cast::<BeatProperties>() };
            Heard::Beat { bar: p.bar, beat: p.beat, tempo: p.tempo }
        }
        _ => return 0,
    };
    let mut list = HEARD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if list.len() < MAX_HEARD {
        list.push((instance as usize, what));
    }
    0
}

pub(crate) fn take_heard() -> Vec<(usize, Heard)> {
    std::mem::take(&mut HEARD.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

macro_rules! handles {
    ($($(#[$note:meta])* $name:ident;)*) => { $(
        $(#[$note])*
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(crate) struct $name(Raw);
        // SAFETY: a name for something inside FMOD, whose Studio API may be called from every thread.
        unsafe impl Send for $name {}
    )* };
}

handles! {
    /// `FMOD_STUDIO_BANK`.
    Bank;
    /// `FMOD_STUDIO_EVENTINSTANCE`.
    Instance;
    /// `FMOD_STUDIO_BUS`.
    Bus;
    /// `FMOD_STUDIO_VCA`.
    Vca;
}

impl Instance {
    /// What [`take_heard`] calls it.
    pub(crate) fn number(self) -> usize {
        self.0 as usize
    }
}

/// `FMOD_RESULT`, when it is not `FMOD_OK`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Failure(pub i32);

pub(crate) type Answer<T = ()> = Result<T, Failure>;

fn done(result: i32) -> Answer {
    if result == 0 { Ok(()) } else { Err(Failure(result)) }
}

/// A started Studio system. Dropping it releases everything in it.
pub(crate) struct System {
    f: Studio,
    c: Core,
    system: Raw,
    core: Raw,
    /// The `FMOD_VERSION` the library accepted.
    pub version: u32,
}

// SAFETY: see `handles`; the pointers are only names, and the functions may be called from every thread.
unsafe impl Send for System {}

/// The functions of both libraries.
#[derive(Clone, Copy)]
pub(crate) struct Libraries {
    f: Studio,
    c: Core,
}

impl Libraries {
    /// `fmod` first: `fmodstudio` needs it and finds the loaded one.
    pub(crate) fn load(fmod: &Path, studio: &Path) -> Result<Self, String> {
        let name = |p: &Path, e: String| format!("'{}': {e}", p.file_name().unwrap_or_default().to_string_lossy());
        let c = Core::find(load(fmod)?).map_err(|e| name(fmod, e))?;
        let f = Studio::find(load(studio)?).map_err(|e| name(studio, e))?;
        Ok(Self { f, c })
    }

    /// Creates a system for a `FMOD_VERSION`. `None`: the libraries are of another version.
    pub(crate) fn create(&self, version: u32) -> Answer<Option<System>> {
        let mut system = std::ptr::null_mut();
        // SAFETY: the place for the handle is ours. A wrong version is answered, not used.
        match unsafe { (self.f.create)(&mut system, version) } {
            0 if !system.is_null() => {}
            0 => return Err(Failure(28)),
            MISMATCH => return Ok(None),
            e => return Err(Failure(e)),
        }
        let mut core = std::ptr::null_mut();
        // SAFETY: the system was just made.
        let got = done(unsafe { (self.f.core)(system, &mut core) });
        let made = System { f: self.f, c: self.c, system, core, version };
        got?;
        if core.is_null() { Err(Failure(28)) } else { Ok(Some(made)) }
    }
}

impl System {
    pub(crate) fn initialize(&self, channels: i32, live_update: bool, silent: bool) -> Answer {
        if silent {
            // SAFETY: the system is alive and not initialized yet, as this call wants it.
            done(unsafe { (self.c.output)(self.core, NO_SOUND) })?;
        }
        let studio = if live_update { LIVE_UPDATE } else { 0 };
        // SAFETY: the system is alive; no output needs extra data.
        done(unsafe { (self.f.initialize)(self.system, channels, studio, RIGHT_HANDED, std::ptr::null_mut()) })
    }

    pub(crate) fn update(&self) -> Answer {
        // SAFETY: the system is alive.
        done(unsafe { (self.f.update)(self.system) })
    }

    pub(crate) fn suspend(&self, on: bool) -> Answer {
        // SAFETY: the core belongs to the living system.
        done(unsafe { if on { (self.c.suspend)(self.core) } else { (self.c.resume)(self.core) } })
    }

    pub(crate) fn master_volume(&self, volume: f32) -> Answer {
        let mut group = std::ptr::null_mut();
        // SAFETY: the core belongs to the living system; it owns its master group.
        unsafe {
            done((self.c.master)(self.core, &mut group))?;
            done((self.c.group_volume)(group, volume))
        }
    }

    pub(crate) fn load_bank(&self, bytes: &[u8]) -> Answer<Bank> {
        let size = i32::try_from(bytes.len()).map_err(|_| Failure(38))?;
        let mut bank = std::ptr::null_mut();
        // SAFETY: mode 0 (`FMOD_STUDIO_LOAD_MEMORY`) copies the bytes during the call.
        done(unsafe { (self.f.load_bank)(self.system, bytes.as_ptr().cast(), size, 0, 0, &mut bank) })?;
        Ok(Bank(bank))
    }

    pub(crate) fn unload_bank(&self, bank: Bank) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.unload_bank)(bank.0) })
    }

    pub(crate) fn instance(&self, event: &CStr) -> Answer<Instance> {
        let (mut description, mut instance) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: the system is alive, the path ends with a zero, the description was just found.
        unsafe {
            done((self.f.get_event)(self.system, event.as_ptr(), &mut description))?;
            done((self.f.create_instance)(description, &mut instance))?;
            // Without it only the notes about markers and beats are missing.
            let _ = (self.f.callback)(instance, Some(heard), MARKER | BEAT);
        }
        Ok(Instance(instance))
    }

    pub(crate) fn start(&self, i: Instance) -> Answer {
        // SAFETY: a checked handle, here and in the functions below.
        done(unsafe { (self.f.start)(i.0) })
    }

    pub(crate) fn stop(&self, i: Instance, now: bool) -> Answer {
        // SAFETY: a checked handle. `FMOD_STUDIO_STOP_IMMEDIATE` is 1.
        done(unsafe { (self.f.stop)(i.0, i32::from(now)) })
    }

    pub(crate) fn release(&self, i: Instance) -> Answer {
        // SAFETY: a checked handle. No callback comes for it later that could tell it from another one.
        unsafe {
            let _ = (self.f.callback)(i.0, None, 0);
            done((self.f.release_instance)(i.0))
        }
    }

    pub(crate) fn stopped(&self, i: Instance) -> Answer<bool> {
        let mut state = 0;
        // SAFETY: a checked handle, and our own place for the answer.
        done(unsafe { (self.f.state)(i.0, &mut state) })?;
        Ok(state == STOPPED)
    }

    pub(crate) fn set_paused(&self, i: Instance, on: bool) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.pause)(i.0, i32::from(on)) })
    }

    pub(crate) fn set_volume(&self, i: Instance, volume: f32) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.volume)(i.0, volume) })
    }

    pub(crate) fn set_pitch(&self, i: Instance, pitch: f32) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.pitch)(i.0, pitch) })
    }

    pub(crate) fn place(&self, i: Instance, mut at: Attributes) -> Answer {
        // SAFETY: a checked handle; the attributes are read during the call.
        done(unsafe { (self.f.place)(i.0, &mut at) })
    }

    pub(crate) fn seek(&self, i: Instance, milliseconds: i32) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.seek)(i.0, milliseconds) })
    }

    pub(crate) fn time(&self, i: Instance) -> Answer<i32> {
        let mut milliseconds = 0;
        // SAFETY: a checked handle, and our own place for the answer.
        done(unsafe { (self.f.time)(i.0, &mut milliseconds) })?;
        Ok(milliseconds)
    }

    /// Without an instance it is a parameter of the whole system.
    pub(crate) fn set_number(&self, i: Option<Instance>, name: &CStr, value: f32) -> Answer {
        // SAFETY: a checked handle or the living system; the name ends with a zero.
        done(unsafe {
            match i {
                Some(i) => (self.f.instance_parameter)(i.0, name.as_ptr(), value, 0),
                None => (self.f.set_parameter)(self.system, name.as_ptr(), value, 0),
            }
        })
    }

    pub(crate) fn set_label(&self, i: Option<Instance>, name: &CStr, label: &CStr) -> Answer {
        // SAFETY: a checked handle or the living system; both texts end with a zero.
        done(unsafe {
            match i {
                Some(i) => (self.f.instance_label)(i.0, name.as_ptr(), label.as_ptr(), 0),
                None => (self.f.set_label)(self.system, name.as_ptr(), label.as_ptr(), 0),
            }
        })
    }

    pub(crate) fn listeners(&self, places: &[Attributes]) -> Answer {
        // SAFETY: the system is alive; the attributes are read during the call. A null attenuation point means the
        // listener itself.
        unsafe {
            done((self.f.set_listeners)(self.system, places.len() as i32))?;
            for (i, at) in places.iter().enumerate() {
                done((self.f.place_listener)(self.system, i as i32, at, std::ptr::null()))?;
            }
        }
        Ok(())
    }

    pub(crate) fn find_bus(&self, path: &CStr) -> Answer<Bus> {
        let mut bus = std::ptr::null_mut();
        // SAFETY: the system is alive, the path ends with a zero.
        done(unsafe { (self.f.get_bus)(self.system, path.as_ptr(), &mut bus) })?;
        Ok(Bus(bus))
    }

    pub(crate) fn find_vca(&self, path: &CStr) -> Answer<Vca> {
        let mut vca = std::ptr::null_mut();
        // SAFETY: the system is alive, the path ends with a zero.
        done(unsafe { (self.f.get_vca)(self.system, path.as_ptr(), &mut vca) })?;
        Ok(Vca(vca))
    }

    pub(crate) fn bus_volume(&self, bus: Bus, volume: f32) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.bus_volume)(bus.0, volume) })
    }

    pub(crate) fn bus_paused(&self, bus: Bus, on: bool) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.bus_pause)(bus.0, i32::from(on)) })
    }

    pub(crate) fn bus_muted(&self, bus: Bus, on: bool) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.bus_mute)(bus.0, i32::from(on)) })
    }

    pub(crate) fn bus_stop(&self, bus: Bus, now: bool) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.bus_stop)(bus.0, i32::from(now)) })
    }

    pub(crate) fn vca_volume(&self, vca: Vca, volume: f32) -> Answer {
        // SAFETY: a checked handle.
        done(unsafe { (self.f.vca_volume)(vca.0, volume) })
    }
}

impl Drop for System {
    fn drop(&mut self) {
        // SAFETY: made by `create` and released only here. It waits for the threads of FMOD, so no callback comes later.
        unsafe { (self.f.release)(self.system) };
        take_heard();
    }
}

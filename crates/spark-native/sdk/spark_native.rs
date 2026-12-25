//! Native modules of a Spark game in Rust: the safe side of `spark_native.h` (interface version 1).
//!
//! ```ignore
//! mod spark_native;
//! use spark_native::{Call, Module};
//!
//! fn add(call: &mut Call) -> Result<(), String> {
//!     let sum = call.number(0) + call.number(1);
//!     call.give(sum);
//!     Ok(())
//! }
//!
//! spark_native::module!(|m: &mut Module| {
//!     m.add("add", "nn", add);
//! });
//! ```
//!
//! Functions run on the thread of the game and finish before the script goes on. A panic or an `Err` is an error in the
//! script. The second argument of `add` says what a function takes: b boolean, n number, v vector, s text, d buffer,
//! o object, f function, ? anything; those after `|` may be missing.
#![allow(dead_code)]

use std::ffi::{CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicPtr, Ordering};

#[repr(C)]
#[derive(Clone, Copy)]
struct Bytes {
    data: *mut u8,
    size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union Data {
    boolean: u32,
    number: f64,
    vector: [f32; 3],
    bytes: Bytes,
    object: u64,
    function: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RawValue {
    kind: u32,
    reserved: u32,
    data: Data,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transform {
    /// Relative to the parent of the object.
    pub position: [f32; 3],
    /// Quaternion x, y, z, w.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    pub object: Object,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Object(u64);

/// A function of the script, valid during the call it came with.
#[derive(Clone, Copy, Debug)]
pub struct Function(u32);

type RawFunction = unsafe extern "C" fn(*mut c_void, *const RawValue, u32, *mut c_void);

#[repr(C)]
pub struct Host {
    version: u32,
    size: u32,
    add: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, RawFunction, *mut c_void),
    log: unsafe extern "C" fn(i32, *const c_char),
    give: unsafe extern "C" fn(*mut c_void, *const RawValue),
    give_number: unsafe extern "C" fn(*mut c_void, f64),
    give_text: unsafe extern "C" fn(*mut c_void, *const c_char, usize),
    give_buffer: unsafe extern "C" fn(*mut c_void, usize) -> *mut u8,
    fail: unsafe extern "C" fn(*mut c_void, *const c_char),
    invoke: unsafe extern "C" fn(*mut c_void, u32, *const RawValue, u32, *mut RawValue) -> i32,
    get_transform: unsafe extern "C" fn(*mut c_void, u64, *mut Transform) -> i32,
    set_transform: unsafe extern "C" fn(*mut c_void, u64, *const Transform) -> i32,
    raycast: unsafe extern "C" fn(*mut c_void, *const f32, *const f32, f32, *mut Hit) -> i32,
    time: unsafe extern "C" fn(*mut c_void) -> f64,
}

static HOST: AtomicPtr<Host> = AtomicPtr::new(std::ptr::null_mut());

fn host() -> &'static Host {
    // SAFETY: set before the first function can be called, and the engine keeps it for the whole run.
    unsafe { &*HOST.load(Ordering::Acquire) }
}

fn text(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

pub enum Level {
    Info,
    Warning,
    Error,
}

/// A line in the log of the game, from any thread.
pub fn log(level: Level, message: &str) {
    // SAFETY: the text lives until the call returns.
    unsafe { (host().log)(level as i32, text(message).as_ptr()) }
}

#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Nil,
    Bool(bool),
    Number(f64),
    Vector([f32; 3]),
    Text(&'a str),
    Buffer(&'a [u8]),
    Object(Object),
    Function(Function),
}

macro_rules! from {
    ($($from:ty => $kind:ident),*) => { $(impl From<$from> for Value<'_> { fn from(v: $from) -> Self { Value::$kind(v.into()) } })* };
}
from!(bool => Bool, f64 => Number, f32 => Number, i32 => Number, u32 => Number, [f32; 3] => Vector, Object => Object);

impl<'a> From<&'a str> for Value<'a> {
    fn from(v: &'a str) -> Self {
        Value::Text(v)
    }
}

impl<'a> From<&'a [u8]> for Value<'a> {
    fn from(v: &'a [u8]) -> Self {
        Value::Buffer(v)
    }
}

impl Value<'_> {
    fn raw(&self) -> RawValue {
        let bytes = |b: &[u8]| Data { bytes: Bytes { data: b.as_ptr().cast_mut(), size: b.len() } };
        let (kind, data) = match self {
            Value::Nil => (0, Data { object: 0 }),
            Value::Bool(v) => (1, Data { boolean: u32::from(*v) }),
            Value::Number(v) => (2, Data { number: *v }),
            Value::Vector(v) => (3, Data { vector: *v }),
            Value::Text(v) => (4, bytes(v.as_bytes())),
            Value::Buffer(v) => (5, bytes(v)),
            Value::Object(v) => (6, Data { object: v.0 }),
            Value::Function(v) => (7, Data { function: v.0 }),
        };
        RawValue { kind, reserved: 0, data }
    }
}

/// SAFETY: `raw` comes from the engine and is valid for `'a`.
unsafe fn value<'a>(raw: &RawValue) -> Value<'a> {
    unsafe {
        let bytes = || if raw.data.bytes.size == 0 { &[][..] } else { std::slice::from_raw_parts(raw.data.bytes.data, raw.data.bytes.size) };
        match raw.kind {
            1 => Value::Bool(raw.data.boolean != 0),
            2 => Value::Number(raw.data.number),
            3 => Value::Vector(raw.data.vector),
            4 => Value::Text(std::str::from_utf8(bytes()).unwrap_or("")),
            5 => Value::Buffer(bytes()),
            6 => Value::Object(Object(raw.data.object)),
            7 => Value::Function(Function(raw.data.function)),
            _ => Value::Nil,
        }
    }
}

/// One call from a script: its arguments, its results and the engine.
pub struct Call<'a> {
    raw: *mut c_void,
    args: &'a [RawValue],
}

impl Call<'_> {
    pub fn len(&self) -> usize {
        self.args.len()
    }

    pub fn is_empty(&self) -> bool {
        self.args.is_empty()
    }

    /// Argument `i`, from 0; `Nil` when it is missing.
    pub fn arg(&self, i: usize) -> Value<'_> {
        // SAFETY: arguments live as long as the call, and `buffer_mut` needs `&mut self`.
        self.args.get(i).map_or(Value::Nil, |raw| unsafe { value(raw) })
    }

    /// The number at `i`, 0 when it is something else (as declared to `add` it is a number).
    pub fn number(&self, i: usize) -> f64 {
        if let Value::Number(v) = self.arg(i) { v } else { 0.0 }
    }

    pub fn bool(&self, i: usize) -> bool {
        matches!(self.arg(i), Value::Bool(true))
    }

    pub fn vector(&self, i: usize) -> [f32; 3] {
        if let Value::Vector(v) = self.arg(i) { v } else { [0.0; 3] }
    }

    pub fn text(&self, i: usize) -> &str {
        if let Value::Text(v) = self.arg(i) { v } else { "" }
    }

    pub fn buffer(&self, i: usize) -> &[u8] {
        if let Value::Buffer(v) = self.arg(i) { v } else { &[] }
    }

    /// The buffer at `i` to write into: the script sees the changes.
    pub fn buffer_mut(&mut self, i: usize) -> &mut [u8] {
        match self.args.get(i) {
            // SAFETY: every buffer argument has memory of its own, borrowed with the call.
            Some(raw) if raw.kind == 5 && unsafe { raw.data.bytes.size } > 0 => unsafe {
                std::slice::from_raw_parts_mut(raw.data.bytes.data, raw.data.bytes.size)
            },
            _ => &mut [],
        }
    }

    pub fn object(&self, i: usize) -> Option<Object> {
        if let Value::Object(v) = self.arg(i) { Some(v) } else { None }
    }

    pub fn function(&self, i: usize) -> Option<Function> {
        if let Value::Function(v) = self.arg(i) { Some(v) } else { None }
    }

    /// The next result.
    pub fn give<'v>(&mut self, value: impl Into<Value<'v>>) {
        // SAFETY: the engine copies the data before it returns.
        unsafe { (host().give)(self.raw, &value.into().raw()) }
    }

    /// Calls a function of the script and gives its first result.
    pub fn invoke(&mut self, function: Function, args: &[Value]) -> Result<Value<'_>, String> {
        let args: Vec<RawValue> = args.iter().map(Value::raw).collect();
        let mut out = Value::Nil.raw();
        // SAFETY: the arguments live until the call returns; the result until this call ends.
        unsafe {
            if (host().invoke)(self.raw, function.0, args.as_ptr(), args.len() as u32, &mut out) == 0 {
                return Err(String::new());
            }
            Ok(value(&out))
        }
    }

    /// `None` when the object is gone.
    pub fn transform(&self, object: Object) -> Option<Transform> {
        let mut out = Transform::default();
        // SAFETY: plain data for the length of the call.
        (unsafe { (host().get_transform)(self.raw, object.0, &mut out) } != 0).then_some(out)
    }

    /// False when the object is gone.
    pub fn set_transform(&mut self, object: Object, transform: &Transform) -> bool {
        // SAFETY: as above.
        unsafe { (host().set_transform)(self.raw, object.0, transform) != 0 }
    }

    pub fn raycast(&self, origin: [f32; 3], direction: [f32; 3], distance: f32) -> Option<Hit> {
        let mut out = Hit::default();
        // SAFETY: as above.
        (unsafe { (host().raycast)(self.raw, origin.as_ptr(), direction.as_ptr(), distance, &mut out) } != 0).then_some(out)
    }

    /// Seconds since the start of the game.
    pub fn time(&self) -> f64 {
        // SAFETY: as above.
        unsafe { (host().time)(self.raw) }
    }
}

pub type NativeFunction = fn(&mut Call) -> Result<(), String>;

/// The module while it starts.
pub struct Module(*mut c_void);

impl Module {
    pub fn add(&mut self, name: &str, args: &str, function: NativeFunction) {
        // SAFETY: a function pointer fits `*mut c_void`; `enter` turns it back.
        unsafe { (host().add)(self.0, text(name).as_ptr(), text(args).as_ptr(), enter, function as *mut c_void) }
    }
}

unsafe extern "C" fn enter(raw: *mut c_void, args: *const RawValue, count: u32, user: *mut c_void) {
    // SAFETY: `user` was given to the engine by `Module::add`; the arguments are valid for the call.
    let (function, args) = unsafe {
        let args = if count == 0 { &[][..] } else { std::slice::from_raw_parts(args, count as usize) };
        (std::mem::transmute::<*mut c_void, NativeFunction>(user), args)
    };
    let result = catch_unwind(AssertUnwindSafe(|| function(&mut Call { raw, args })));
    let error = match result {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e,
        Err(p) => {
            let said = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()));
            format!("panic: {}", said.unwrap_or_default())
        }
    };
    // SAFETY: the text lives until the call returns.
    unsafe { (host().fail)(raw, text(&error).as_ptr()) }
}

/// Used by [`module!`].
///
/// # Safety
/// Only the engine calls it, with its own table.
pub unsafe fn start(host: *const Host, module: *mut c_void, body: fn(&mut Module)) -> u32 {
    // SAFETY: the engine passes a valid table.
    if unsafe { (*host).version } < 1 {
        return 1;
    }
    HOST.store(host.cast_mut(), Ordering::Release);
    if catch_unwind(AssertUnwindSafe(|| body(&mut Module(module)))).is_err() { u32::MAX } else { 0 }
}

/// The start of the module, once in it. Runs again when the game starts again; statics keep their values.
macro_rules! module {
    ($body:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn spark_native_start(host: *const $crate::spark_native::Host, module: *mut std::ffi::c_void) -> u32 {
            unsafe { $crate::spark_native::start(host, module, $body) }
        }
    };
}
pub(crate) use module;

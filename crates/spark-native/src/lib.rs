//! Native modules: functions of a game written in C, C++ or Rust and loaded from a library of the system.
//!
//! This crate knows the C interface (`sdk/spark_native.h`) and nothing of scripts or scenes: values come and go as
//! [`Value`], the engine behind them is a [`Host`]. Which library a game may load is decided by the caller; a loaded one
//! can do anything the program can.
#![cfg(not(target_arch = "wasm32"))]
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

/// The files a module is written with.
pub const HEADER: &str = include_str!("../sdk/spark_native.h");
pub const RUST: &str = include_str!("../sdk/spark_native.rs");

const VERSION: u32 = 1;

/// An argument or a result.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Number(f64),
    Vector([f32; 3]),
    Text(Vec<u8>),
    Buffer(Vec<u8>),
    /// `ObjectId::to_bits`.
    Object(u64),
    /// A function of the script, by the number its [`Host`] gave it.
    Function(u32),
}

impl Value {
    fn letter(&self) -> u8 {
        match self {
            Self::Nil => b'0',
            Self::Bool(_) => b'b',
            Self::Number(_) => b'n',
            Self::Vector(_) => b'v',
            Self::Text(_) => b's',
            Self::Buffer(_) => b'd',
            Self::Object(_) => b'o',
            Self::Function(_) => b'f',
        }
    }
}

/// Relative to the parent, rotation as a quaternion x, y, z, w.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transform {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    pub object: u64,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

/// The engine, during one call.
pub trait Host {
    fn invoke(&mut self, function: u32, args: Vec<Value>) -> Result<Value, String>;
    fn transform(&mut self, object: u64) -> Option<Transform>;
    fn set_transform(&mut self, object: u64, transform: &Transform) -> bool;
    fn raycast(&mut self, origin: [f32; 3], direction: [f32; 3], distance: f32) -> Option<Hit>;
    fn time(&mut self) -> f64;
}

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

/// `spark_value`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Raw {
    kind: u32,
    reserved: u32,
    data: Data,
}

fn raw(value: &mut Value) -> Raw {
    let bytes = |b: &mut Vec<u8>| Data { bytes: Bytes { data: b.as_mut_ptr(), size: b.len() } };
    let (kind, data) = match value {
        Value::Nil => (0, Data { object: 0 }),
        Value::Bool(v) => (1, Data { boolean: u32::from(*v) }),
        Value::Number(v) => (2, Data { number: *v }),
        Value::Vector(v) => (3, Data { vector: *v }),
        Value::Text(v) => (4, bytes(v)),
        Value::Buffer(v) => (5, bytes(v)),
        Value::Object(v) => (6, Data { object: *v }),
        Value::Function(v) => (7, Data { function: *v }),
    };
    Raw { kind, reserved: 0, data }
}

/// Copies a value a module made.
///
/// # Safety
/// `raw` is what the header says: its data is valid for its size.
unsafe fn copied(raw: &Raw) -> Value {
    // SAFETY: the kind names the field that was written.
    unsafe {
        let bytes =
            |b: Bytes| if b.data.is_null() || b.size == 0 { Vec::new() } else { std::slice::from_raw_parts(b.data, b.size).to_vec() };
        match raw.kind {
            1 => Value::Bool(raw.data.boolean != 0),
            2 => Value::Number(raw.data.number),
            3 => Value::Vector(raw.data.vector),
            4 => Value::Text(bytes(raw.data.bytes)),
            5 => Value::Buffer(bytes(raw.data.bytes)),
            6 => Value::Object(raw.data.object),
            7 => Value::Function(raw.data.function),
            _ => Value::Nil,
        }
    }
}

/// `spark_call`.
struct Call<'a> {
    host: &'a mut dyn Host,
    out: Vec<Value>,
    /// Results of invoked functions: the module may still look at their text and bytes, which do not move with them.
    kept: Vec<Value>,
    error: Option<String>,
}

type Function = unsafe extern "C" fn(*mut Call<'static>, *const Raw, u32, *mut c_void);

struct Entry {
    name: String,
    args: String,
    function: Function,
    user: *mut c_void,
}

/// `spark_module`: what a module declares while it starts.
#[derive(Default)]
struct Declared {
    list: Vec<Entry>,
    error: Option<String>,
}

/// `spark_host`.
#[repr(C)]
struct Table {
    version: u32,
    size: u32,
    add: unsafe extern "C" fn(*mut Declared, *const c_char, *const c_char, Option<Function>, *mut c_void),
    log: unsafe extern "C" fn(i32, *const c_char),
    give: unsafe extern "C" fn(*mut Call<'static>, *const Raw),
    give_number: unsafe extern "C" fn(*mut Call<'static>, f64),
    give_text: unsafe extern "C" fn(*mut Call<'static>, *const c_char, usize),
    give_buffer: unsafe extern "C" fn(*mut Call<'static>, usize) -> *mut u8,
    fail: unsafe extern "C" fn(*mut Call<'static>, *const c_char),
    invoke: unsafe extern "C" fn(*mut Call<'static>, u32, *const Raw, u32, *mut Raw) -> i32,
    get_transform: unsafe extern "C" fn(*mut Call<'static>, u64, *mut Transform) -> i32,
    set_transform: unsafe extern "C" fn(*mut Call<'static>, u64, *const Transform) -> i32,
    raycast: unsafe extern "C" fn(*mut Call<'static>, *const [f32; 3], *const [f32; 3], f32, *mut Hit) -> i32,
    time: unsafe extern "C" fn(*mut Call<'static>) -> f64,
}

static TABLE: Table = Table {
    version: VERSION,
    size: size_of::<Table>() as u32,
    add,
    log,
    give,
    give_number,
    give_text,
    give_buffer,
    fail,
    invoke,
    get_transform,
    set_transform,
    raycast,
    time,
};

/// # Safety
/// `text` is null or ends with a zero.
unsafe fn string(text: *const c_char) -> String {
    // SAFETY: see above.
    if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() }
}

fn valid_args(args: &str) -> bool {
    args.bytes().filter(|b| *b == b'|').count() <= 1 && args.bytes().all(|b| b"bnvsdof?|".contains(&b))
}

// SAFETY of the functions below: modules call them as the header says, on the thread of the game (`log` on any), with
// the pointers they were given. A panic must not go through the module, so whatever can panic is caught.

unsafe extern "C" fn add(module: *mut Declared, name: *const c_char, args: *const c_char, function: Option<Function>, user: *mut c_void) {
    // SAFETY: see above.
    let (module, name, args) = unsafe { (&mut *module, string(name), string(args)) };
    let problem = match function {
        None => "has no function",
        Some(_) if name.is_empty() => "has no name",
        Some(_) if !valid_args(&args) => "has arguments that are not letters of bnvsdof? with at most one |",
        Some(_) if module.list.iter().any(|e| e.name == name) => "is there twice",
        Some(function) => return module.list.push(Entry { name, args, function, user }),
    };
    module.error.get_or_insert(format!("the function '{name}' {problem}"));
}

unsafe extern "C" fn log(level: i32, text: *const c_char) {
    // SAFETY: see above.
    let text = unsafe { string(text) };
    let _ = catch_unwind(|| match level {
        0 => log::info!("{text}"),
        1 => log::warn!("{text}"),
        _ => log::error!("{text}"),
    });
}

unsafe extern "C" fn give(call: *mut Call<'static>, value: *const Raw) {
    // SAFETY: see above.
    unsafe {
        let value = copied(&*value);
        (*call).out.push(value);
    }
}

unsafe extern "C" fn give_number(call: *mut Call<'static>, value: f64) {
    // SAFETY: see above.
    unsafe { &mut *call }.out.push(Value::Number(value));
}

unsafe extern "C" fn give_text(call: *mut Call<'static>, data: *const c_char, size: usize) {
    let raw = Raw { kind: 4, reserved: 0, data: Data { bytes: Bytes { data: data.cast_mut().cast(), size } } };
    // SAFETY: see above.
    unsafe { give(call, &raw) }
}

unsafe extern "C" fn give_buffer(call: *mut Call<'static>, size: usize) -> *mut u8 {
    // SAFETY: see above.
    let call = unsafe { &mut *call };
    let mut bytes = Vec::new();
    if size > 1 << 30 || bytes.try_reserve_exact(size).is_err() {
        call.error.get_or_insert(format!("a buffer of {size} bytes is too large"));
        return std::ptr::null_mut();
    }
    bytes.resize(size, 0);
    let data = bytes.as_mut_ptr();
    // Moving the vector does not move its bytes.
    call.out.push(Value::Buffer(bytes));
    data
}

unsafe extern "C" fn fail(call: *mut Call<'static>, message: *const c_char) {
    // SAFETY: see above.
    let (call, message) = unsafe { (&mut *call, string(message)) };
    if !message.is_empty() || call.error.is_none() {
        call.error.get_or_insert(message);
    }
}

unsafe extern "C" fn invoke(call: *mut Call<'static>, function: u32, args: *const Raw, count: u32, result: *mut Raw) -> i32 {
    // SAFETY: see above.
    let (call, args) = unsafe {
        let args = if count == 0 { &[][..] } else { std::slice::from_raw_parts(args, count as usize) };
        (&mut *call, args.iter().map(|a| copied(a)).collect())
    };
    match catch_unwind(AssertUnwindSafe(|| call.host.invoke(function, args))) {
        Ok(Ok(mut value)) => {
            // SAFETY: `result` is null or a place for a value; `kept` holds the data until the call ends.
            if let Some(result) = unsafe { result.as_mut() } {
                *result = raw(&mut value);
            }
            call.kept.push(value);
            1
        }
        failed => {
            let why = failed.map_or_else(|_| "the engine failed".to_string(), |r| r.err().unwrap_or_default());
            call.error.get_or_insert(why);
            0
        }
    }
}

unsafe extern "C" fn get_transform(call: *mut Call<'static>, object: u64, out: *mut Transform) -> i32 {
    // SAFETY: see above.
    let call = unsafe { &mut *call };
    let Ok(Some(transform)) = catch_unwind(AssertUnwindSafe(|| call.host.transform(object))) else { return 0 };
    // SAFETY: see above.
    unsafe { out.write(transform) };
    1
}

unsafe extern "C" fn set_transform(call: *mut Call<'static>, object: u64, transform: *const Transform) -> i32 {
    // SAFETY: see above.
    let (call, transform) = unsafe { (&mut *call, &*transform) };
    let numbers = transform.position.iter().chain(&transform.rotation).chain(&transform.scale);
    if !numbers.copied().all(f32::is_finite) {
        call.error.get_or_insert("a transform with a number that is not finite".into());
        return 0;
    }
    i32::from(catch_unwind(AssertUnwindSafe(|| call.host.set_transform(object, transform))).unwrap_or(false))
}

unsafe extern "C" fn raycast(call: *mut Call<'static>, from: *const [f32; 3], along: *const [f32; 3], distance: f32, out: *mut Hit) -> i32 {
    // SAFETY: see above.
    let (call, from, along) = unsafe { (&mut *call, *from, *along) };
    if !from.iter().chain(&along).all(|v| v.is_finite()) || distance.is_nan() {
        return 0;
    }
    let Ok(Some(hit)) = catch_unwind(AssertUnwindSafe(|| call.host.raycast(from, along, distance))) else { return 0 };
    // SAFETY: see above.
    unsafe { out.write(hit) };
    1
}

unsafe extern "C" fn time(call: *mut Call<'static>) -> f64 {
    // SAFETY: see above.
    let call = unsafe { &mut *call };
    catch_unwind(AssertUnwindSafe(|| call.host.time())).unwrap_or(0.0)
}

/// A library of a game. It is never unloaded: threads and handlers of its own may still run its code.
pub struct Library {
    start: unsafe extern "C" fn(*const Table, *mut Declared) -> u32,
}

impl Library {
    /// Loads a library and runs what it does at loading.
    ///
    /// # Safety
    /// Its code runs with all rights of this program: the caller must have reason to trust the file.
    pub unsafe fn load(path: &Path) -> Result<Self, String> {
        // SAFETY: the caller answers for the file.
        unsafe {
            #[cfg(windows)]
            let library: libloading::Library = {
                use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
                // Other libraries it needs are looked for next to it.
                Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH).map(Into::into)
            }
            .map_err(|e| format!("cannot load '{}': {}", path.display(), reason(&e)))?;
            #[cfg(not(windows))]
            let library = libloading::Library::new(path).map_err(|e| format!("cannot load '{}': {}", path.display(), reason(&e)))?;
            let start = *library
                .get::<unsafe extern "C" fn(*const Table, *mut Declared) -> u32>(b"spark_native_start\0")
                .map_err(|_| format!("'{}' is not a Spark module: it has no spark_native_start (see SPARK_MODULE)", path.display()))?;
            std::mem::forget(library);
            Ok(Self { start })
        }
    }

    /// Starts the module, also when the game starts again: what are its functions?
    pub fn start(&self) -> Result<Module, String> {
        let mut declared = Declared::default();
        // SAFETY: the symbol has this type by the header, and both pointers outlive the call.
        let wanted = unsafe { (self.start)(&TABLE, &mut declared) };
        match (wanted, declared.error) {
            (0, None) => Ok(Module { list: declared.list }),
            (0, Some(e)) => Err(e),
            (u32::MAX, _) => Err("it failed to start".into()),
            (v, _) => Err(format!("it needs version {v} of the native interface, this engine has {VERSION}: update Spark")),
        }
    }
}

/// With what the system said about it.
fn reason(e: &libloading::Error) -> String {
    let mut out = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(e) = source {
        out = format!("{out}: {e}");
        source = e.source();
    }
    out
}

/// [`Library::load`] for a crate without unsafe code: only for a file the user decided to trust.
pub fn load_trusted(path: &Path) -> Result<Library, String> {
    // SAFETY: the caller asked the user; see the name.
    unsafe { Library::load(path) }
}

/// The functions of a started library.
pub struct Module {
    list: Vec<Entry>,
}

impl Module {
    pub fn functions(&self) -> impl Iterator<Item = &str> {
        self.list.iter().map(|e| e.name.as_str())
    }

    /// Checks the arguments and calls function number `index`. Buffers among `args` hold afterwards what it wrote.
    pub fn call(&self, index: usize, args: &mut Vec<Value>, host: &mut dyn Host) -> Result<Vec<Value>, String> {
        let entry = self.list.get(index).ok_or("no such function")?;
        fit(&entry.args, args)?;
        let raws: Vec<Raw> = args.iter_mut().map(raw).collect();
        let mut call = Call { host, out: Vec::new(), kept: Vec::new(), error: None };
        // SAFETY: the library is never unloaded; the arguments and the call outlive this. The lifetime only leaves the
        // type: the module may not keep the pointer.
        unsafe { (entry.function)((&raw mut call).cast(), raws.as_ptr(), raws.len() as u32, entry.user) };
        call.error.map_or(Ok(call.out), Err)
    }
}

/// Whether the arguments are what the function takes; adds those left out.
fn fit(takes: &str, args: &mut Vec<Value>) -> Result<(), String> {
    let (needed, optional) = takes.split_once('|').unwrap_or((takes, ""));
    let most = needed.len() + optional.len();
    if args.len() > most {
        return Err(format!("takes {most} arguments, got {}", args.len()));
    }
    args.resize(most, Value::Nil);
    for (i, (letter, value)) in needed.bytes().chain(optional.bytes()).zip(args.iter()).enumerate() {
        let missing = i >= needed.len() && *value == Value::Nil;
        if letter != b'?' && letter != value.letter() && !missing {
            return Err(format!("argument {}: expected {}, got {}", i + 1, word(letter), word(value.letter())));
        }
    }
    Ok(())
}

fn word(letter: u8) -> &'static str {
    match letter {
        b'b' => "a boolean",
        b'n' => "a number",
        b'v' => "a vector",
        b's' => "a string",
        b'd' => "a buffer",
        b'o' => "an Object",
        b'f' => "a function",
        _ => "nil",
    }
}

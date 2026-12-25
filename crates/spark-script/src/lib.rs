//! Spark Engine - Luau scripting. A game can be one `main.luau` file:
//!
//! ```lua
//! local cube
//! function start()
//!     cube = spawn(Mesh.cube(), "orange", { position = vec3(0, 0.5, 0) })
//! end
//! function update(dt)
//!     cube:rotate_y(dt)
//! end
//! ```
//!
//! Bigger games split into modules (`require("./src/player")`, see `modules.rs`).
//! The game reloads automatically when any of its files is saved.
#![forbid(unsafe_code)]

mod ai;
mod api;
mod application;
mod audio;
mod blocks;
mod camera_rig;
mod cameras;
mod character;
mod cloth;
mod compute;
mod console;
mod convert;
mod crashes;
mod crowd;
mod data;
mod debug_api;
#[cfg_attr(target_arch = "wasm32", path = "debugger_web.rs")]
mod debugger;
mod decal;
mod destruction;
mod discord;
mod draw;
pub mod error_screen;
mod flow;
mod foliage;
mod hair;
mod http;
mod label;
mod light;
mod loading;
mod locale;
mod middleware;
mod model;
mod mods;
mod modules;
mod music;
mod names;
#[cfg_attr(target_arch = "wasm32", path = "native_web.rs")]
mod native;
mod nav;
mod net;
mod object_scripts;
mod particles;
mod particles2d;
mod physics;
mod physics2d;
mod progress;
mod recording;
mod reflect_bind;
mod reflection_probe;
mod replicate;
mod rope;
mod runtime;
mod save;
mod scene_api;
mod sequence;
mod shader;
mod skeleton2d;
mod soft;
mod solid;
mod spline;
mod subtitles;
mod synth;
mod terrain;
pub mod testing;
mod tilemap;
mod timeline;
pub mod tool;
mod trail;
mod tween;
mod types;
mod ui_api;
pub mod ui_preview;
mod values;
mod vehicle;
mod video;
mod voice;
mod windows;
mod world_stream;
mod zones;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use mlua::{ErrorContext, Function, Lua, MultiValue, Value};
use spark_core::clock::{Instant, SystemTime};
use spark_core::{Game, World};

#[cfg(not(target_arch = "wasm32"))]
pub use debugger::DebugHost;
pub use names::{classify, clean_error, hint};
// The name tables themselves (typo detection, `spark schema`): one source, not a copy in every tool.
#[doc(hidden)]
pub use names::{BUILTIN_EVENTS, CALLBACKS};
pub use object_scripts::OBJECT_CALLBACKS;
pub use runtime::TaskStatus;
pub use save::default_save_path;
pub use spark_net::{LinkConditioner, NetLab};
#[doc(hidden)]
pub use types::object_member_names;

use convert::Shared;
use runtime::SharedRuntime;

thread_local! {
    /// Time the running callback spent loading assets (models, textures, cube maps): it does not count towards the
    /// "script ran too long" limit, big files may take seconds to decode.
    static LOAD_TIME: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

/// Runs an asset load without charging its time to the script watchdog.
pub(crate) fn untimed<R>(f: impl FnOnce() -> R) -> R {
    let t = Instant::now();
    let r = f();
    LOAD_TIME.with(|c| c.set(c.get() + t.elapsed()));
    r
}

/// A stable asset id (`a0001`) names the file of `spark.assets.toml`; anything else is a path as written.
fn resolve_id(w: &mut World, path: &str) -> Result<String, String> {
    if api::is_asset_id(path) { api::asset_path(w, path).map_err(|e| e.to_string()) } else { Ok(path.to_string()) }
}

/// A string is a file path where a texture is expected, but `layer = { texture = "#5b8c3e" }` reads like a colour
/// (`ColorLike`). Loading it as a file gave `cannot read '...\#5b8c3e'`; name the mistake and the way out instead.
pub(crate) fn colour_texture_hint(path: &str) -> Option<String> {
    path.trim_start().starts_with('#').then(|| {
        format!(
            "'{path}' is a colour, not an image; build a texture with Texture.checker(\"{path}\", \"#2f4d22\") or \
             Texture.solid(Color.hex(\"{path}\")), or pass a file path like \"grass.png\""
        )
    })
}

/// Loads a texture for game code: untimed, and pinned (not unloaded when the level changes; see `Assets::pin_texture`).
pub(crate) fn pinned_texture(w: &mut World, path: &str, what: &str) -> Result<spark_core::TextureId, String> {
    if let Some(hint) = colour_texture_hint(path) {
        return Err(format!("{what}: {hint}"));
    }
    let path = &resolve_id(w, path)?;
    let t = untimed(|| w.assets.load_texture(path))?;
    w.assets.pin_texture(t);
    Ok(t)
}

/// Loads a model for game code: untimed and pinned, like [`pinned_texture`].
pub(crate) fn pinned_model(w: &mut World, path: &str) -> Result<spark_core::ModelId, String> {
    let path = &resolve_id(w, path)?;
    let m = untimed(|| w.assets.load_model(path))?;
    w.assets.pin_model(m);
    Ok(m)
}

/// Runs a Luau script as a [`Game`].
///
/// Frame order: input events -> (collision events -> `fixed_update(dt)` -> physics step) xN ->
/// collision events -> `update(dt)` -> timers & tasks -> `emit_later` events -> `late_update(dt)` -> `render()` (2D drawing)
/// -> render. `start()` runs once as a task (may `wait`).
pub struct ScriptGame {
    /// Runs instead of the text of the file at `path`.
    source: Option<String>,
    path: PathBuf,
    shared: Rc<RefCell<World>>,
    lua: Option<Lua>,
    modified: Option<SystemTime>,
    last_check: Instant,
    error: Option<String>,
    strict: bool,
    /// An object script's failure also exits in strict mode (default). Off for diagnostic runs: one broken object is
    /// isolated and the run still produces its scene dump, screenshot or numbers, listing the failure.
    strict_objects: bool,
    hot_reload: bool,
    /// `net.host` / `net.join` work (off in the editor's frozen preview, see [`ScriptGame::network`]).
    network: bool,
    /// In-process network for multiplayer `spark test` runs (see [`ScriptGame::net_lab`]).
    lab: Option<spark_net::NetLab>,
    /// Last `world.time.frame` for which the frame start (timers advance + input events) ran.
    frame_started: u64,
    last_restart_frame: Option<u64>,
    consecutive_restarts: u32,
    /// File behind the `save` global (`None` = memory only).
    save_path: Option<PathBuf>,
    // The last accepted in-memory save while replacing the VM, including retries after a failed load.
    memory_checkpoint: Option<save::MemorySave>,
    isolated_save: bool,
    /// Replacing the VM loses its store. Retain the first failed explicit-slot write until shutdown.
    replaced_save_error: Option<String>,
    application: application::Settings,
    asset_memory_limit: Option<u64>,
    /// Last seen modification time of every `.wgsl` file loaded by the script (hot reload).
    shader_mtimes: HashMap<PathBuf, Option<SystemTime>>,
    /// Where the search for changed pictures goes on.
    next_picture: usize,
    /// Compile error of a hot-reloaded shader (the old version keeps running).
    shader_error: Option<String>,
    /// Files loaded with `require` by the current run (hot reload).
    modules: Option<modules::SharedModules>,
    /// Max time one callback may run before it is stopped with an error (infinite loop guard).
    timeout: std::time::Duration,
    /// Deadline of the callback running now (checked by the Luau interrupt).
    deadline: Rc<std::cell::Cell<Option<Instant>>>,
    /// Scenario test run next to the game (`spark test`).
    test: Option<TestRun>,
    /// What the error screen shows (built once per error).
    error_view: Option<error_screen::ErrorView>,
    shader_view: Option<error_screen::ErrorView>,
    /// A hot-reloaded module that did not load (the old version keeps running).
    module_error: Option<String>,
    module_view: Option<error_screen::ErrorView>,
    /// How many single-module hot reloads ran, and how long the last one took (see `ScriptGame::module_reloads`).
    module_reloads: u32,
    last_module_reload: Option<Duration>,
    /// `math.random` seed applied on every (re)load.
    seed: Option<u64>,
    log_dir: Option<PathBuf>,
    /// Scripts attached to objects (see `object_scripts.rs`); replaced on every (re)load.
    objects: object_scripts::SharedObjects,
    /// Breakpoints and stepping, when somebody may want them (see [`ScriptGame::set_debug_host`]).
    debugger: Option<Rc<debugger::Debugger>>,
}

/// The seed as Luau's `math.randomseed` takes it (a 32-bit integer): `low ^ high` of the 64 bits.
fn luau_seed(seed: u64) -> i32 {
    ((seed as u32) ^ ((seed >> 32) as u32)) as i32
}

/// What the error screen says about the log file: its path, or `error.log` when nothing could be written.
fn log_hint(written: Option<&Path>) -> String {
    written.map(|p| p.display().to_string()).unwrap_or_else(|| "error.log (could not be written)".into())
}

struct TestRun {
    path: PathBuf,
    /// Name used in error locations, e.g. `tests/bridge.luau`.
    name: String,
    shared: testing::SharedTest,
    status: Option<Rc<std::cell::Cell<TaskStatus>>>,
}

impl ScriptGame {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            source: None,
            path: path.into(),
            shared: Rc::new(RefCell::new(World::new())),
            lua: None,
            modified: None,
            last_check: Instant::now(),
            error: None,
            strict: false,
            strict_objects: true,
            hot_reload: true,
            network: true,
            lab: None,
            frame_started: 0,
            last_restart_frame: None,
            consecutive_restarts: 0,
            save_path: None,
            memory_checkpoint: None,
            isolated_save: false,
            replaced_save_error: None,
            application: application::Settings::default(),
            asset_memory_limit: None,
            shader_mtimes: HashMap::new(),
            next_picture: 0,
            shader_error: None,
            modules: None,
            timeout: std::time::Duration::from_secs(5),
            deadline: Rc::default(),
            test: None,
            error_view: None,
            shader_view: None,
            module_error: None,
            module_view: None,
            module_reloads: 0,
            last_module_reload: None,
            seed: None,
            log_dir: None,
            objects: Rc::new(RefCell::new(object_scripts::ObjectScripts::new(Rc::default(), Duration::from_secs(5), false))),
            debugger: None,
        }
    }

    /// Lets a script debugger take part: `host` leads to its client. Call it before [`Game::start`]. With `wait` the scripts
    /// are not loaded before the client attached, so that its breakpoints also stop the code that runs while loading.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_debug_host(&mut self, host: Rc<dyn DebugHost>, wait: bool) {
        self.debugger = Some(debugger::Debugger::new(host, self.deadline.clone(), wait));
    }

    /// Whether a client of the debugger is attached now.
    pub fn debugged(&self) -> bool {
        self.debugger.as_ref().is_some_and(|d| d.attached())
    }

    /// Handles the messages of the debugger's client between two frames. While the game runs this happens by itself; a
    /// host that runs no frames (a paused preview, a script with an error) calls it to notice a client.
    pub fn pump_debugger(&mut self) {
        if let Some(d) = &self.debugger {
            d.pump(self.lua.as_ref());
        }
    }

    /// Whether any object has a script (or had one that still needs its `on_destroy`): two empty-list checks, the
    /// whole cost of object scripts for a game that has none.
    fn objects_active(&self, world: &World) -> bool {
        !world.scene.scripted().is_empty() || self.objects.borrow().has_instances()
    }

    fn root(&self) -> PathBuf {
        self.path.parent().map(Path::to_path_buf).unwrap_or_default()
    }

    /// Runs the scenario test `path` as a task next to the game (installs the `test` global).
    /// `name` is how the file shows up in errors (e.g. `tests/bridge.luau`).
    pub fn test(mut self, path: impl Into<PathBuf>, name: impl Into<String>) -> Self {
        self.test = Some(TestRun { path: path.into(), name: name.into(), shared: Rc::default(), status: None });
        self
    }

    /// The test runs on several instances at once: this one is `player` of `players` (`test.player`, `test.players`),
    /// and `test.sync` meets the others at the points in `sync`. Call after [`Self::test`].
    pub fn test_player(self, player: u32, players: u32, sync: testing::SyncPoints) -> Self {
        if let Some(t) = &self.test
            && let Ok(mut s) = t.shared.try_borrow_mut()
        {
            s.player = player;
            s.players = players;
            s.sync = sync;
        }
        self
    }

    /// State of the test task: `None` before it started, `Done` = passed, `Failed` = see [`Self::error`].
    pub fn test_status(&self) -> Option<TaskStatus> {
        self.test.as_ref().and_then(|t| t.status.as_ref()).map(|s| s.get())
    }

    /// Input the test queued since the last call (apply it before the next frame).
    pub fn take_test_input(&mut self) -> Vec<testing::TestInput> {
        self.test.as_ref().and_then(|t| t.shared.try_borrow_mut().ok().map(|mut s| std::mem::take(&mut s.input))).unwrap_or_default()
    }

    /// Whether something outside the frames is under way: a file, a request, an open socket. A runner that steps frames as
    /// fast as it can has to give it real time.
    pub fn waits_outside(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let socket = self.lua.as_ref().is_some_and(http::busy);
        #[cfg(target_arch = "wasm32")]
        let socket = false;
        socket || self.lua.as_ref().is_some_and(loading::busy)
    }

    /// Object script failures the test announced (`test.expect_script_error`).
    pub fn test_expected_failures(&self) -> Vec<String> {
        self.test.as_ref().map(|t| t.shared.borrow().expected_failures.clone()).unwrap_or_default()
    }

    /// Snapshots recorded with `test.snapshot(name)`, in order.
    pub fn test_snapshots(&self) -> Vec<(String, String)> {
        self.test.as_ref().map(|t| t.shared.borrow().snapshots.clone()).unwrap_or_default()
    }

    /// Last `test.step(...)` name.
    pub fn test_step(&self) -> Option<String> {
        self.test.as_ref().and_then(|t| t.shared.borrow().step.clone())
    }

    /// Max run time of one script callback (default 5 s). A `while true do end` then stops with
    /// a clear error instead of freezing the game. `None` = no limit.
    pub fn timeout(mut self, limit: Option<std::time::Duration>) -> Self {
        self.timeout = limit.unwrap_or(std::time::Duration::MAX);
        self
    }

    /// Exit the process with code 1 on the first script error (for headless / CI / AI runs).
    pub fn strict(mut self, on: bool) -> Self {
        self.strict = on;
        self
    }

    /// Whether, in strict mode, an object script's error exits too (default true). A diagnostic run turns it off: the
    /// main script's error still ends the run, but a broken object is isolated and reported.
    pub fn strict_objects(mut self, on: bool) -> Self {
        self.strict_objects = on;
        self
    }

    /// Whether `net.host` / `net.join` may connect (default on). The editor turns it off for its frozen preview: a
    /// game that hosts in `start()` must not open a port while it is only being edited.
    pub fn network(mut self, on: bool) -> Self {
        self.network = on;
        self
    }

    /// `net.host` / `net.join` go through `lab`, an in-process network shared with other instances (`spark test` with
    /// several players), instead of UDP. Ports are the lab's own: nothing is opened on the machine.
    pub fn net_lab(mut self, lab: spark_net::NetLab) -> Self {
        self.lab = Some(lab);
        self
    }

    /// Reload the script when the file changes (default on).
    pub fn hot_reload(mut self, on: bool) -> Self {
        self.hot_reload = on;
        self
    }

    /// Where `save.set(...)` stores data (see [`default_save_path`]). By default the slot lives in
    /// this game only: `restart()` keeps it, but a new `ScriptGame` starts empty.
    pub fn save_path(mut self, path: Option<PathBuf>) -> Self {
        self.save_path = path;
        self.isolated_save = false;
        self
    }

    /// Explicit player save slot. Unlike a game's standard save, this also isolates storage by filename.
    pub fn isolated_save_path(mut self, path: PathBuf) -> Self {
        self.save_path = Some(path);
        self.isolated_save = true;
        self
    }

    /// Capabilities of the hosting desktop application. Standalone interpreters keep these disabled.
    pub fn application_services(mut self, native_dialogs: bool, http_hosts: Vec<String>) -> Self {
        self.application = application::Settings { native_dialogs, http_hosts, offline: false };
        self
    }

    /// For checks and tests: requests to `http_hosts` are accepted and then fail, except to this computer.
    pub fn offline_services(mut self, http_hosts: Vec<String>) -> Self {
        self.application = application::Settings { native_dialogs: false, http_hosts, offline: true };
        self
    }

    pub fn asset_memory_limit(mut self, bytes: Option<u64>) -> Self {
        self.asset_memory_limit = bytes;
        self
    }

    /// Seeds Luau's `math.random` every time the script (re)starts, so a run is reproducible (`--seed N`).
    /// `None` = leave it random. The seed is folded to 32 bits (`low ^ high`, Luau's generator takes a 32-bit
    /// integer), so seeds below 2^32 are used as they are.
    pub fn seed(mut self, seed: Option<u64>) -> Self {
        self.seed = seed;
        self
    }

    /// Per-user logs folder (see `spark_core::paths::log_dir`): where `error.log` goes for packed games, and the
    /// fallback when the game folder is not writable. Default: none (dev runs write next to the script only).
    pub fn log_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.log_dir = dir;
        self
    }

    /// Last script error, if the script is paused because of one.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn fail(&mut self, msg: String) {
        let msg = names::clean_error(&msg);
        log::error!("script error: {msg}");
        if self.strict {
            std::process::exit(1);
        }
        log::warn!("script paused - fix the error and save {} to reload", self.path.display());
        // Players' builds have no console: keep a copy (best effort). Dev runs: next to the script; packed games: in
        // the per-user logs folder (the packed folder is virtual).
        let dirs = spark_core::paths::log_candidates(self.path.parent(), spark_core::vfs::is_packed(), self.log_dir.as_deref());
        let log = spark_core::paths::write_log(&dirs, "error.log", &format!("{msg}\n"));
        let file = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let hint = format!(
            "Fix the error and save the file ({file} or a module): the game reloads automatically.   F5 - restart   |   full text: {}",
            log_hint(log.as_deref())
        );
        self.error_view = Some(error_screen::ErrorView::new("Script error", &msg, &self.root(), &hint));
        self.error = Some(msg);
    }

    /// Runs `f` with the real world visible to Lua. Errors pause the script (or exit in strict mode).
    fn run(&mut self, world: &mut World, f: impl FnOnce(&Lua) -> mlua::Result<()>) {
        if self.error.is_some() {
            return;
        }
        let Some(lua) = self.lua.clone() else { return };
        let Some(guard) = WorldSwapGuard::enter(world, Rc::clone(&self.shared), Rc::clone(&self.deadline), self.timeout) else {
            self.fail("spark: world is busy (nested script invocation)".into());
            return;
        };
        LOAD_TIME.with(|c| c.set(std::time::Duration::ZERO));
        object_scripts::begin_stage(&self.objects);
        let debugged = debugger::enter(&lua, self.debugger.as_ref());
        let result = f(&lua);
        drop(debugged);
        drop(guard);
        if let Err(e) = result {
            self.fail(e.to_string());
        }
    }

    fn drop_lua(&mut self) {
        // Instances hold Lua tables and functions: release them before the state goes away.
        if let Ok(mut objs) = self.objects.try_borrow_mut() {
            objs.clear();
        }
        if let Some(d) = &self.debugger {
            d.forget();
        }
        if let Some(old) = self.lua.take() {
            if let Err(e) = save::flush(&old).and_then(|()| progress::flush(&old)) {
                log::error!("{e}");
                if self.isolated_save {
                    self.replaced_save_error.get_or_insert_with(|| e.to_string());
                }
            }
            // Release every function / coroutine reference before the state goes away.
            if let Some(rt) = old.remove_app_data::<SharedRuntime>()
                && let Ok(mut r) = rt.try_borrow_mut()
            {
                r.clear();
            }
        }
    }

    fn load(&mut self, world: &mut World) {
        // A restart replaces Lua, not the game's in-memory slot. Keep an independent checkpoint
        // until startup succeeds: a broken script may write to its save before raising an error.
        if self.save_path.is_some() {
            self.memory_checkpoint = None;
        } else if self.memory_checkpoint.is_none() {
            self.memory_checkpoint = Some(self.lua.as_ref().and_then(save::take_memory).unwrap_or_default());
        }
        self.drop_lua();
        if let Some(d) = &self.debugger {
            d.wait_for_client();
            d.pump(None);
        }
        self.error = None;
        self.error_view = None;
        self.module_error = None;
        self.module_view = None;
        self.modified = modified(&self.path);
        self.frame_started = world.time.frame;
        world.reset();
        let root = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
        world.assets.root = root.clone();
        world.assets.confine = true;
        world.assets.asset_memory_limit = self.asset_memory_limit;
        let source = match self.source.clone().map_or_else(|| spark_core::vfs::read_string(&self.path), Ok) {
            Ok(s) => s,
            Err(e) => return self.fail(e),
        };
        let modules = modules::new(root);
        self.modules = Some(modules.clone());
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "main.luau".into());
        let lua = Lua::new();
        // A runaway script (or a mod) must not take the machine's memory: allocation fails with a Lua error instead.
        if let Err(e) = lua.set_memory_limit(MEMORY_LIMIT) {
            log::warn!("cannot set the Luau memory limit: {e}");
        }
        let deadline = self.deadline.clone();
        let limit = self.timeout;
        lua.set_interrupt(move |lua| {
            debugger::poll(lua);
            if deadline.get().is_some_and(|d| Instant::now() > d + LOAD_TIME.with(|c| c.get())) {
                // The deadline stays set: a `pcall` around the loop cannot swallow the error, every
                // later check fails too until the callback returns (`run` then clears it).
                return Err(mlua::Error::runtime(format!(
                    "script ran for more than {:.1} s without returning (infinite loop?). \
                     Long work: split it over frames with wait() inside task(function() ... end)",
                    limit.as_secs_f32()
                )));
            }
            Ok(mlua::VmState::Continue)
        });
        lua.set_app_data(Shared(self.shared.clone()));
        self.objects = Rc::new(RefCell::new(object_scripts::ObjectScripts::new(
            self.deadline.clone(),
            self.timeout,
            self.strict && self.strict_objects,
        )));
        lua.set_app_data(self.objects.clone());
        lua.set_app_data::<SharedRuntime>(Rc::default());
        lua.set_app_data(save::SavePath(self.save_path.clone()));
        if let Some(checkpoint) = &self.memory_checkpoint {
            lua.set_app_data(checkpoint.clone());
        }
        if self.isolated_save
            && let Some(path) = &self.save_path
        {
            lua.set_app_data(save::IsolatedStorage(save::sibling(path, ".storage")));
        }
        lua.set_app_data(self.application.clone());
        self.lua = Some(lua);
        let test_shared = self.test.as_ref().map(|t| t.shared.clone());
        let seed = self.seed;
        let network = self.network;
        let lab = self.lab.clone();
        world.blocks.prefabs = Some(spark_scene::piece_prefab);
        for read in [spark_core::surface::load(world), spark_core::audio::event::load(world)] {
            if let Err(e) = read {
                log::error!("{e}");
            }
        }
        let debugger = self.debugger.clone();
        self.run(world, |lua| {
            api::install(lua)?;
            loading::install(lua)?;
            application::install(lua)?;
            net::configure(lua, network, lab);
            if let Some(seed) = seed {
                lua.globals().get::<mlua::Table>("math")?.get::<Function>("randomseed")?.call::<()>(luau_seed(seed))?;
            }
            modules::install(lua, &lua.globals(), modules)?;
            if let Some(shared) = test_shared {
                testing::install(lua, shared)?;
            }
            // Reading a global nobody defined is a typo: fail with a suggestion instead of "attempt to index nil".
            names::strict_globals(lua)?;
            debugger::install(lua, debugger.as_ref())?;
            // Spark's libraries (and Luau's own: math, string, ...) become read-only; the script gets a
            // private, writable globals table that falls back to them (docs/dev/adr/0002-luau-hardening.md).
            sandbox(lua)?;
            let known: std::collections::HashSet<String> =
                lua.globals().pairs::<String, Value>().filter_map(|p| p.ok().map(|(k, _)| k)).collect();
            let main = chunk(lua, source.as_str()).set_name(format!("@{name}")).into_function()?;
            debugger::loaded(lua, &name, &main);
            debugger::call::<()>(lua, &main, ())?;
            if matches!(lua.globals().raw_get::<Value>("draw")?, Value::Function(_)) {
                return Err(mlua::Error::runtime(
                    "'draw' is Spark's 2D drawing library (draw.rect, draw.text, ...). \
                     Name your drawing callback 'function render()' instead of 'function draw()'",
                ));
            }
            names::check_callback_names(lua, &known)?;
            if let Some(start) = lua.globals().raw_get::<Option<Function>>("start")? {
                runtime::spawn_task(lua, start, MultiValue::new()).map_err(|e| e.context("in start()"))?;
            }
            Ok(())
        });
        self.start_test(world);
        if self.error.is_none() {
            self.memory_checkpoint = None;
            log::info!("script loaded: {}", spark_core::vfs::shown(&self.path));
            let lines = source.lines().count();
            let split = self.modules.as_ref().is_some_and(|m| !m.borrow().files.is_empty());
            if lines > BIG_MAIN && !split && !BIG_HINT.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log::info!(
                    "hint: {name} has {lines} lines. Split the game into modules, e.g. src/player.luau with \
                     `return Player` and `local Player = require(\"./src/player\")` (docs/SPARK_API.md, \"Game structure\")"
                );
            }
        }
    }

    /// Starts the scenario test (after the game's `start()` began). A restart of the game during
    /// a test fails it: the test would start over and loop.
    fn start_test(&mut self, world: &mut World) {
        if self.error.is_some() {
            return;
        }
        let Some(t) = &self.test else { return };
        if t.status.is_some() {
            return self.fail(format!("{}the game restarted (restart() or a reload) during the test", testing::FAIL_PREFIX));
        }
        let source = match spark_core::vfs::read_string(&t.path) {
            Ok(s) => s,
            Err(e) => return self.fail(format!("{}: {e}", t.name)),
        };
        let name = t.name.clone();
        let mut status = None;
        self.run(world, |lua| {
            let f = chunk(lua, source.as_str()).set_name(format!("@{name}")).into_function()?;
            debugger::loaded(lua, &name, &f);
            status = Some(runtime::spawn_task(lua, f, MultiValue::new()).map_err(|e| e.context("in test"))?.status);
            Ok(())
        });
        if let Some(t) = &mut self.test {
            // Failed right away: still mark it started.
            t.status = Some(status.unwrap_or_else(|| Rc::new(std::cell::Cell::new(TaskStatus::Failed))));
        }
    }

    /// Copies the props that object scripts changed (`self.speed = 5` for a declared prop) back into the `script`
    /// components of their objects, so that a capture of the world (`spark_core::doc::capture`, a scene save) holds the
    /// current values. `scene.save` in Luau does this by itself; a host that captures the world from Rust calls it
    /// first. Cheap when no object has a script.
    pub fn store_script_props(&mut self, world: &mut World) {
        if !self.objects_active(world) {
            return;
        }
        self.run(world, object_scripts::store_props);
    }

    /// How many times a single module was hot-reloaded without restarting the game, and the time the last one took
    /// (from the change being noticed to the game running again; ADR 0006).
    pub fn module_reloads(&self) -> (u32, Option<Duration>) {
        (self.module_reloads, self.last_module_reload)
    }

    /// Hot reload of changed modules (ADR 0006): the files are run again and their tables updated in place, the
    /// scripts on objects are refreshed; the world, the objects and every loaded asset stay. Falls back to a restart
    /// when a module cannot be swapped (it returns a function, not a table).
    fn reload_modules(&mut self, world: &mut World, changed: Vec<PathBuf>) {
        let started = Instant::now();
        let root = self.root();
        let rels: Vec<String> = changed.iter().map(|p| p.strip_prefix(&root).unwrap_or(p).to_string_lossy().replace('\\', "/")).collect();
        let mut restart: Option<String> = None;
        let mut problems: Vec<String> = Vec::new();
        self.run(world, |lua| {
            // The module tables as they were, for the `on_reload(self, old)` of object scripts.
            let mut olds: Vec<(String, mlua::Table)> = Vec::new();
            for (p, rel) in changed.iter().zip(&rels) {
                // In a script attached to objects `on_reload` is a callback of each instance, not a module hook.
                let scripted = object_scripts::is_script_file(lua, rel);
                match modules::reload(lua, p, !scripted) {
                    Ok(modules::Reload::InPlace(old)) => {
                        if let (true, Some(old)) = (scripted, old) {
                            olds.push((rel.clone(), old));
                        }
                    }
                    Ok(modules::Reload::NeedsRestart(why)) => {
                        restart = Some(why);
                        return Ok(());
                    }
                    Err(e) => problems.push(format!("{rel}: {}", names::clean_error(&e.to_string()))),
                }
            }
            object_scripts::refresh(lua, &rels, &olds, &mut problems)
        });
        if self.error.is_some() {
            return;
        }
        if let Some(why) = restart {
            log::info!("restarting: {why}");
            self.shader_mtimes.clear();
            self.shader_error = None;
            self.shader_view = None;
            self.load(world);
            return;
        }
        self.last_module_reload = Some(started.elapsed());
        self.module_reloads += 1;
        if problems.is_empty() {
            log::info!("module reloaded: {} ({:.1} ms)", rels.join(", "), started.elapsed().as_secs_f64() * 1000.0);
            self.module_error = None;
            self.module_view = None;
        } else {
            let msg = problems.join("\n");
            log::error!("module not reloaded, the previous version keeps running: {msg}");
            let hint = "Fix the module and save it: it reloads automatically (the previous version keeps running).";
            self.module_view = Some(error_screen::ErrorView::new("Module error", &msg, &self.root(), hint));
            self.module_error = Some(msg);
        }
    }

    /// Hot reload: the script (restarts the game), single modules and shaders (the game keeps running).
    fn poll_files(&mut self, world: &mut World) {
        if !self.hot_reload || self.last_check.elapsed() < POLL_EVERY {
            return;
        }
        self.last_check = Instant::now();
        let m = modified(&self.path);
        let changed = self.modules.as_ref().map(modules::changed).unwrap_or_default();
        let main_changed = m.is_some() && m != self.modified;
        if main_changed || (!changed.is_empty() && self.error.is_some()) {
            log::info!("reloading {}", if main_changed { &self.path } else { &changed[0] }.display());
            self.shader_mtimes.clear();
            self.shader_error = None;
            self.shader_view = None;
            self.module_error = None;
            self.module_view = None;
            self.load(world);
            return;
        }
        if !changed.is_empty() {
            self.reload_modules(world, changed);
            return;
        }
        // Prefab files (a nested prefab is one): the live instances that use a changed one are rebuilt in place.
        self.run(world, scene_api::reload_prefabs);
        self.run(world, data::reload);
        for file in untimed(|| spark_core::blocks::build::reload(world)) {
            log::info!("blocks reloaded: {file}");
        }
        for (path, result) in untimed(|| world.assets.refresh_pictures(&mut self.next_picture, PICTURES_A_POLL)) {
            match result {
                Ok(()) => log::info!("picture reloaded: {}", path.display()),
                Err(e) => log::error!("{}: {e} (the previous picture stays)", path.display()),
            }
        }
        let files: Vec<(PathBuf, spark_core::ShaderId)> = world.assets.shader_files().map(|(p, id)| (p.to_path_buf(), id)).collect();
        for (path, id) in files {
            // The newest of the shader and the files it includes.
            let included = world.assets.shader(id).into_iter().flat_map(|s| &s.includes);
            let m = included.map(|file| modified(file)).fold(modified(&path), |a, b| a.max(b));
            match self.shader_mtimes.get(&path) {
                None => {
                    self.shader_mtimes.insert(path, m);
                }
                Some(old) if *old != m => {
                    self.shader_mtimes.insert(path.clone(), m);
                    let result = world.assets.reload_shader(id, &path);
                    match result {
                        Ok(()) => {
                            log::info!("shader reloaded: {}", path.display());
                            self.shader_error = None;
                            self.shader_view = None;
                        }
                        Err(e) => {
                            log::error!("{e}");
                            let hint = "Fix the shader and save it: it reloads automatically (the previous version keeps running).";
                            let mut v = error_screen::ErrorView::new("Shader error", &e, &self.root(), hint);
                            if v.parsed.file.is_none() {
                                v.parsed.file = Some(path.strip_prefix(self.root()).unwrap_or(&path).to_string_lossy().replace('\\', "/"));
                            }
                            self.shader_view = Some(v);
                            self.shader_error = Some(e);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Step 1 of the frame, exactly once per frame (whichever callback comes first).
    fn ensure_frame_started(&mut self, world: &mut World) {
        if self.frame_started == world.time.frame {
            return;
        }
        if world.take_restart() {
            if self.last_restart_frame.is_some_and(|last| world.time.frame.saturating_sub(last) <= 1) {
                self.consecutive_restarts += 1;
            } else {
                self.consecutive_restarts = 1;
            }
            self.last_restart_frame = Some(world.time.frame);
            if self.consecutive_restarts > 10 {
                self.fail("restart() was requested on 11 consecutive frames; check for an unconditional restart loop".into());
                self.frame_started = world.time.frame;
                return;
            }
            // restart() from the script: same as a hot reload, works in shipped builds too
            log::info!("restart requested by the script");
            self.shader_mtimes.clear();
            self.shader_error = None;
            self.shader_view = None;
            self.load(world);
        } else {
            self.poll_files(world);
        }
        self.frame_started = world.time.frame;
        let dt = world.time.dt as f64;
        let unscaled_dt = world.time.unscaled_dt as f64;
        self.run(world, |lua| {
            runtime::begin_frame(lua, dt, unscaled_dt)?;
            // Messages, joins and leaves of the network, in arrival order (ADR 0008).
            net::dispatch(lua)
        });
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    spark_core::vfs::modified(path)
}

/// How often the watched files are checked for changes (a few `stat` calls: cheap).
const POLL_EVERY: Duration = Duration::from_millis(50);
/// Files of textures and cubemaps looked at each time.
const PICTURES_A_POLL: usize = 16;

/// Most memory one game's Luau state may use: past it an allocation is a Lua error ("not enough memory"), not an OOM kill.
const MEMORY_LIMIT: usize = 1 << 30;

/// `main.luau` longer than this (and no modules) gets a one-time hint to split it.
const BIG_MAIN: usize = 800;
static BIG_HINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `lua.sandbox(true)` plus `_G` pointing at the script's own globals (so `_G.score = 1` and
/// `rawget(_G, "score")` keep working instead of hitting the read-only base table).
fn sandbox(lua: &Lua) -> mlua::Result<()> {
    // The sandbox turns on Luau's "safe environment": `sound.volume` in a chunk is resolved ONCE, when the
    // chunk loads, and the value is baked into the bytecode. That is right for `math.sin` and wrong for
    // globals whose fields are computed on every read (`time.dt`, `camera.fov`, `screen.height`, `sound.volume`,
    // ...: userdata and tables with a metatable). The compiler must not import field chains of those.
    let dynamic: Vec<String> = lua
        .globals()
        .pairs::<String, Value>()
        .filter_map(Result::ok)
        .filter(|(_, v)| match v {
            Value::UserData(_) => true,
            Value::Table(t) => t.metatable().is_some(),
            _ => false,
        })
        .map(|(k, _)| k)
        // The game has its own of these (`plain_errors`); baked in, the originals would be called.
        .chain(["pcall".to_string(), "xpcall".to_string()])
        .collect();
    let stat: std::collections::HashSet<String> =
        lua.globals().pairs::<String, Value>().filter_map(Result::ok).map(|(k, _)| k).filter(|k| !dynamic.contains(k)).collect();
    lua.set_compiler(debugger::compiler(lua, mlua::chunk::Compiler::new().set_mutable_globals(dynamic)));
    lua.set_app_data(ChunkNames { stat });
    lua.sandbox(true)?;
    let user = lua.globals();
    user.raw_set("_G", user.clone())?;
    plain_errors(lua, &user)
}

/// Name of the chunk around `pcall` and `xpcall`.
const PCALL: &str = "=spark.pcall";

/// An error of the engine is a value of its own kind, which `..`, `assert` and `string.find` refuse. `pcall` and `xpcall` of
/// the game hand out its text instead, as Luau does with errors of its own. Spark's libraries keep the originals: what they
/// pass on needs its traceback.
fn plain_errors(lua: &Lua, user: &mlua::Table) -> mlua::Result<()> {
    let text = lua.create_function(|_, error: Value| {
        Ok(match error {
            Value::Error(e) => {
                let text = clean_error(&e.to_string());
                let text = text.split("\nstack traceback:").next().unwrap_or_default();
                text.strip_prefix("runtime error: ").unwrap_or(text).to_string()
            }
            _ => String::new(),
        })
    })?;
    let (pcall, xpcall): (Function, Function) = lua
        .load(
            "local pcall, xpcall, typeof, text = ...\n\
             local function given(...)\n\
                 local ok, e = ...\n\
                 if ok or typeof(e) ~= 'error' then return ... end\n\
                 return false, text(e)\n\
             end\n\
             local function plain_pcall(...) return given(pcall(...)) end\n\
             local function plain_xpcall(f, handler, ...)\n\
                 if type(handler) ~= 'function' then return xpcall(f, handler, ...) end\n\
                 return xpcall(f, function(e) return handler(if typeof(e) == 'error' then text(e) else e) end, ...)\n\
             end\n\
             return plain_pcall, plain_xpcall",
        )
        .set_name(PCALL)
        .call((user.get::<Function>("pcall")?, user.get::<Function>("xpcall")?, user.get::<Function>("typeof")?, text))?;
    user.raw_set("pcall", pcall)?;
    user.raw_set("xpcall", xpcall)
}

/// Names of the read-only built-ins, for `chunk`.
struct ChunkNames {
    /// Plain built-ins (`math`, `Mesh`, `spawn`, ...): their values never change, safe to import at load.
    stat: std::collections::HashSet<String>,
}

/// Loads Luau source so that a script's own globals are always read at run time. Luau's sandbox resolves a global
/// read ("import") once, when a chunk loads, and bakes the value into the bytecode: right for built-ins, silently
/// stale for globals that change later (`opened = true` in `update`, read by a test chunk or a module). The
/// compiler never imports a global the chunk itself assigns, so a dead `if false then name = nil ... end` for every
/// identifier of the chunk that is not a plain built-in is put in front of the code (on the first line, so line
/// numbers stay). The identifier scan is a conservative over-approximation: locals, fields and words in strings or
/// comments just become "assigned" too, which costs nothing.
pub(crate) fn chunk(lua: &Lua, source: &str) -> mlua::chunk::Chunk<'static> {
    let Some(names) = lua.app_data_ref::<ChunkNames>() else { return lua.load(source.to_string()) };
    const KEYWORDS: &[&str] = &[
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat",
        "return", "then", "true", "until", "while", "continue",
    ];
    let mut seen = std::collections::HashSet::new();
    let mut prefix = String::from("if false then ");
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &source[start..i];
            if !names.stat.contains(word) && !KEYWORDS.contains(&word) && seen.insert(word) {
                prefix.push_str(word);
                prefix.push_str("=nil ");
            }
        } else {
            i += 1;
        }
    }
    prefix.push_str("end ");
    // `--!strict`, `--!native` and `--!optimize 2` count only in front of any code: the prefix goes behind the comment
    // lines at the top, at the start of the first other line.
    let at = header_len(source);
    lua.load(format!("{}{prefix}{}", &source[..at], &source[at..]))
}

/// Length of the blank lines and one-line comments a chunk starts with.
fn header_len(source: &str) -> usize {
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let text = line.trim();
        let comment = text.starts_with("--") && !text.starts_with("--[");
        // The last line (no newline) must not swallow the prefix into its comment.
        if !(text.is_empty() || comment) || !line.ends_with('\n') {
            break;
        }
        at += line.len();
    }
    at
}

fn call_global(lua: &Lua, name: &str, dt: f32) -> mlua::Result<()> {
    if let Some(f) = lua.globals().raw_get::<Option<Function>>(name)? {
        debugger::call::<()>(lua, &f, dt)?;
    }
    Ok(())
}

impl Game for ScriptGame {
    fn flush_outputs(&mut self) -> Result<(), String> {
        if self.isolated_save {
            // Always finish the live VM's write, even if a previous one failed before restart().
            if let Some(lua) = &self.lua {
                save::flush(lua).and_then(|()| progress::flush(lua)).map_err(|error| error.to_string())?;
            }
            if let Some(error) = &self.replaced_save_error {
                return Err(error.clone());
            }
        }
        Ok(())
    }

    fn start(&mut self, world: &mut World) {
        self.load(world);
    }

    fn fixed_update(&mut self, world: &mut World, dt: f32) {
        self.ensure_frame_started(world);
        let objects = self.objects_active(world);
        self.run(world, |lua| {
            if objects {
                object_scripts::sync(lua)?;
            }
            world_stream::tell_shift(lua)?;
            physics::dispatch_collisions(lua)?;
            destruction::dispatch(lua)?;
            physics::dispatch_water(lua)?;
            physics::dispatch_breaks(lua)?;
            nav::dispatch(lua)?;
            call_global(lua, "fixed_update", dt)?;
            if objects {
                object_scripts::run_stage(lua, object_scripts::Stage::Fixed, dt)?;
            }
            Ok(())
        });
    }

    fn update(&mut self, world: &mut World, dt: f32) {
        self.ensure_frame_started(world);
        let objects = self.objects_active(world);
        self.run(world, |lua| {
            if objects {
                object_scripts::sync(lua)?;
            }
            loading::pump(lua)?;
            world_stream::tell_shift(lua)?;
            physics::dispatch_collisions(lua)?;
            destruction::dispatch(lua)?;
            physics::dispatch_water(lua)?;
            physics::dispatch_breaks(lua)?;
            nav::dispatch(lua)?;
            call_global(lua, "update", dt)?;
            if objects {
                object_scripts::run_stage(lua, object_scripts::Stage::Update, dt)?;
            }
            // Streamed cells install after the game's update, so a `cell_loaded` handler sees the new objects.
            world_stream::pump(lua)?;
            runtime::run_timers(lua)?;
            runtime::flush_deferred(lua)
        });
    }

    fn late_update(&mut self, world: &mut World, dt: f32) {
        let objects = self.objects_active(world);
        self.run(world, |lua| {
            if objects {
                object_scripts::sync(lua)?;
            }
            let events = convert::with(lua, |w| Ok(w.animator_mut().take_events()))?;
            for event in events {
                if !convert::with(lua, |w| Ok(w.scene.contains(event.object)))? {
                    continue;
                }
                // A marker may carry values (the `payload` of obj:animation_events, or of the animator component);
                // a marker with none still passes an empty table, so a listener always gets four arguments.
                let payload = lua.create_table_with_capacity(0, event.payload.len())?;
                for arg in &event.payload {
                    let value = if let Some(x) = arg.number {
                        Value::Number(f64::from(x))
                    } else if let Some(text) = &arg.text {
                        Value::String(lua.create_string(text)?)
                    } else if let Some(flag) = arg.flag {
                        Value::Boolean(flag)
                    } else if let Some(v) = arg.vector {
                        Value::Vector(mlua::Vector::new(v.x, v.y, v.z))
                    } else {
                        continue;
                    };
                    payload.raw_set(arg.name.as_str(), value)?;
                }
                let args = MultiValue::from_vec(vec![
                    Value::String(lua.create_string(&event.name)?),
                    Value::String(lua.create_string(&event.clip)?),
                    Value::Number(f64::from(event.time)),
                    Value::Table(payload),
                ]);
                runtime::emit(lua, &runtime::object_event("animation_event", event.object), args)?;
            }
            sequence::dispatch(lua)?;
            music::dispatch(lua)?;
            middleware::dispatch(lua)?;
            video::dispatch(lua)?;
            call_global(lua, "late_update", dt)?;
            if objects {
                object_scripts::run_stage(lua, object_scripts::Stage::Late, dt)?;
            }
            Ok(())
        });
    }

    fn draw(&mut self, world: &mut World) {
        if self.error.is_some() {
            if world.input.pressed(spark_core::Key::F5) {
                log::info!("restart (F5 on the error screen)");
                self.shader_mtimes.clear();
                self.shader_error = None;
                self.shader_view = None;
                self.load(world);
                return;
            }
            if let Some(v) = &self.error_view {
                error_screen::draw(world, v);
            }
            return;
        }
        self.run(world, |lua| {
            if let Some(f) = lua.globals().raw_get::<Option<Function>>("render")? {
                debugger::call::<()>(lua, &f, ()).map_err(|e| e.context("in render()"))?;
            }
            console::draw(lua)?;
            save::flush_frame(lua);
            progress::flush_frame(lua);
            Ok(())
        });
        if let Some(test) = &self.test
            && let Ok(mut state) = test.shared.try_borrow_mut()
        {
            // Audio is flushed just after draw, also when headless. Keep the
            // observable requests for the scenario resuming next frame.
            state.record_sounds(world);
        }
        if let Some(v) = self.shader_view.as_ref().or(self.module_view.as_ref()) {
            error_screen::draw(world, v);
        }
        let failed = self.objects.borrow().failed();
        if failed > 0 {
            error_screen::draw_object_banner(world, failed);
        }
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn error(&self) -> Option<&str> {
        self.error.as_deref().or(self.shader_error.as_deref()).or(self.module_error.as_deref())
    }
}

impl Drop for ScriptGame {
    fn drop(&mut self) {
        self.drop_lua();
    }
}

/// RAII guard that swaps `world` into `shared` for the duration of a Lua call and always swaps it back on drop
/// (including during panic unwind), clearing the execution deadline.
struct WorldSwapGuard<'a> {
    world: &'a mut World,
    shared: Rc<RefCell<World>>,
    deadline: Rc<Cell<Option<Instant>>>,
}

impl<'a> WorldSwapGuard<'a> {
    fn enter(world: &'a mut World, shared: Rc<RefCell<World>>, deadline: Rc<Cell<Option<Instant>>>, timeout: Duration) -> Option<Self> {
        {
            let mut slot = shared.try_borrow_mut().ok()?;
            std::mem::swap(world, &mut *slot);
        }
        deadline.set(Instant::now().checked_add(timeout));
        Some(Self { world, shared, deadline })
    }
}

impl Drop for WorldSwapGuard<'_> {
    fn drop(&mut self) {
        self.deadline.set(None);
        match self.shared.try_borrow_mut() {
            Ok(mut slot) => std::mem::swap(self.world, &mut *slot),
            Err(_) => log::error!("spark: shared World remained borrowed during WorldSwapGuard drop"),
        }
    }
}

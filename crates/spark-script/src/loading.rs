//! Asynchronous loading for game code: `Texture.load_async(path)` and `Model.load_async(path)` return a `Loading` handle
//! (`ready`, `progress`, `error`, `cancel()`, `get()`) instead of stalling the frame.
//!
//! - Textures: a worker thread reads and decodes the file; the frame thread only uploads the finished image.
//! - Models: a worker reads and decodes the model; the frame thread publishes at most one prepared model per frame.
//! - At most [`max_workers`] workers run at the same time; the rest wait in order.
//! - `cancel()` stops a job that has not finished (a worker already reading finishes quietly and its result is dropped).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use mlua::{Lua, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::assets::{ClusterJob, FinishedClusters, PreparedModelWithStreams};
use spark_core::texture_import::{self, TextureMips};
use spark_core::{ImageData, MeshId, ModelId, TextureId};

use crate::convert::*;
use crate::model::LuaModel;
use crate::types::LuaTexture;

/// Worker threads that decode at the same time.
pub fn max_workers() -> usize {
    static COUNT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    // One core stays with the frame. Four at least: most jobs wait for the disk or the network.
    *COUNT.get_or_init(|| std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(1)).clamp(4, 32))
}
const MAX_PENDING: usize = 256;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Texture,
    Model,
    /// A UTF-8 text file (`jobs.read_text`).
    Text,
    /// Virtual geometry for a mesh (`mesh:virtualize()`).
    Clusters,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Service(&'static str),
}

/// The largest text file `jobs.read_text` reads.
pub const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct JobState {
    /// 0 queued, then the stages of the job, 1 when it is usable.
    progress: f32,
    done: bool,
    error: Option<String>,
    cancelled: bool,
    texture: Option<TextureId>,
    model: Option<ModelId>,
    text: Option<String>,
    mesh: Option<MeshId>,
    service: Option<serde_json::Value>,
}

type Shared = Rc<RefCell<JobState>>;

enum Msg {
    /// The file was read (`0..1` of the work of the thread).
    Read,
    Image(ImageData, Option<TextureMips>),
    Text(String),
    Service(serde_json::Value),
    Model(Box<PreparedModelWithStreams>),
    Clusters(Box<FinishedClusters>),
    Failed(String),
}

struct Job {
    state: Shared,
    kind: Kind,
    /// The path as the game wrote it.
    path: String,
    full: PathBuf,
    root: PathBuf,
    service: Option<Service>,
    clusters: Option<ClusterJob>,
    built: Option<Box<FinishedClusters>>,
    started: bool,
    finished_thread: bool,
    rx: Option<mpsc::Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    /// A decoded image waiting for the frame thread.
    image: Option<(ImageData, Option<TextureMips>)>,
    prepared: Option<Box<PreparedModelWithStreams>>,
}

type Service = Box<dyn FnOnce(Arc<AtomicBool>) -> Result<serde_json::Value, String> + Send>;

#[derive(Default)]
struct Loader {
    jobs: Vec<Job>,
}

impl Drop for Loader {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

struct WorkerPermit;

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        ACTIVE_WORKERS.fetch_sub(1, Ordering::Release);
    }
}

type SharedLoader = RefCell<Loader>;

/// The handle a script holds.
pub struct LuaLoading {
    state: Shared,
    kind: Kind,
    path: String,
    cancel: Arc<AtomicBool>,
}

impl UserData for LuaLoading {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("ready", |_, this| {
            let s = this.state.borrow();
            Ok(s.done && s.error.is_none())
        });
        f.add_field_method_get("progress", |_, this| Ok(this.state.borrow().progress));
        f.add_field_method_get("failed", |_, this| Ok(this.state.borrow().error.is_some()));
        f.add_field_method_get("cancelled", |_, this| Ok(this.state.borrow().cancelled));
        f.add_field_method_get("error", |_, this| Ok(this.state.borrow().error.clone()));
        f.add_field_method_get("path", |_, this| Ok(this.path.clone()));
        f.add_field_method_get("kind", |_, this| {
            Ok(match this.kind {
                Kind::Texture => "texture",
                Kind::Model => "model",
                Kind::Text => "text",
                Kind::Clusters => "virtual mesh",
                Kind::Service(name) => name,
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("cancel", |_, this, ()| {
            let mut s = crate::convert::try_mut(&this.state, "load job")?;
            if s.done {
                return Ok(false);
            }
            s.cancelled = true;
            s.done = true;
            s.error = Some("cancelled".into());
            this.cancel.store(true, Ordering::Relaxed);
            Ok(true)
        });
        m.add_method("get", |lua, this, ()| {
            let s = this.state.borrow();
            if let Some(e) = &s.error {
                return Err(rt(format!("loading '{}' failed: {e}", this.path)));
            }
            if !s.done {
                return Err(rt(format!(
                    "'{}' is still loading ({:.0} %): wait for `handle.ready` first, e.g. wait_until(function() return handle.ready end)",
                    this.path,
                    s.progress * 100.0
                )));
            }
            if let Some(result) = &s.service {
                return crate::save::json_to_lua(lua, result);
            }
            if let Some(mesh) = s.mesh {
                return lua.create_userdata(crate::types::LuaMesh::new(mesh)).map(Value::UserData);
            }
            match (s.texture, s.model, &s.text) {
                (Some(t), _, _) => lua.create_userdata(LuaTexture(t)).map(Value::UserData),
                (_, Some(m), _) => lua.create_userdata(LuaModel(m)).map(Value::UserData),
                (_, _, Some(text)) => lua.create_string(text.as_bytes()).map(Value::String),
                _ => Err(rt("nothing was loaded")),
            }
        });
        m.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            let s = this.state.borrow();
            let what = match (&s.error, s.done) {
                (Some(e), _) => format!("failed: {e}"),
                (None, true) => "ready".to_string(),
                (None, false) => format!("{:.0} %", s.progress * 100.0),
            };
            Ok(format!("Loading({}, {what})", this.path))
        });
    }
}

fn start(lua: &Lua, kind: Kind, path: String) -> mlua::Result<LuaLoading> {
    if path.contains('#') {
        return Err(rt(format!("load_async: '{path}' names a texture inside a model: load the model, then read its textures")));
    }
    // A stable asset id (`a0001`) names the file of spark.assets.toml.
    let path = with(lua, |w| crate::resolve_id(w, &path).map_err(rt))?;
    let (full, root) = with(lua, |w| {
        let full = w.assets.resolve(&path).map_err(|e| rt(format!("load_async: {e}")))?;
        Ok((full, w.assets.root.clone()))
    })?;
    queue(lua, kind, path, full, root, None)
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn service(
    lua: &Lua,
    name: &'static str,
    action: impl FnOnce(Arc<AtomicBool>) -> Result<serde_json::Value, String> + Send + 'static,
) -> mlua::Result<LuaLoading> {
    queue(lua, Kind::Service(name), name.into(), PathBuf::new(), PathBuf::new(), Some(Box::new(action)))
}

/// Builds the clusters of a mesh on a worker; the mesh changes over between two frames.
pub(crate) fn virtualize(lua: &Lua, clusters: ClusterJob, name: String) -> mlua::Result<LuaLoading> {
    if !ClusterJob::is_possible() {
        // The same game goes on with the mesh as it is.
        log::info!("{name}: virtual geometry cannot be made here, the mesh is drawn as it is");
        let state = JobState { progress: 1.0, done: true, mesh: Some(clusters.mesh()), ..JobState::default() };
        return Ok(LuaLoading { state: Rc::new(RefCell::new(state)), kind: Kind::Clusters, path: name, cancel: Arc::default() });
    }
    let loading = queue(lua, Kind::Clusters, name, PathBuf::new(), PathBuf::new(), None)?;
    let loader = lua.app_data_ref::<SharedLoader>().ok_or_else(|| rt("virtualize: not available here"))?;
    if let Some(job) = crate::convert::try_mut(&loader, "loader")?.jobs.last_mut() {
        job.clusters = Some(clusters);
    }
    Ok(loading)
}

/// Where the answer of an [`awaited`] job goes. Without an answer the job fails.
#[cfg(target_arch = "wasm32")]
pub(crate) struct Answer(mpsc::Sender<Msg>);

#[cfg(target_arch = "wasm32")]
impl Answer {
    pub(crate) fn give(self, result: Result<serde_json::Value, String>) {
        let _ = self.0.send(result.map_or_else(Msg::Failed, Msg::Service));
    }
}

/// A job the browser works on: `begin` starts it and the answer comes whenever it is ready.
#[cfg(target_arch = "wasm32")]
pub(crate) fn awaited(lua: &Lua, name: &'static str, begin: impl FnOnce(Answer, Arc<AtomicBool>)) -> mlua::Result<LuaLoading> {
    let loading = queue(lua, Kind::Service(name), name.into(), PathBuf::new(), PathBuf::new(), None)?;
    let loader = lua.app_data_ref::<SharedLoader>().ok_or_else(|| rt("load_async: not available here"))?;
    if let Some(job) = crate::convert::try_mut(&loader, "loader")?.jobs.last_mut() {
        let (answer, rx) = mpsc::channel();
        job.rx = Some(rx);
        job.started = true;
        begin(Answer(answer), job.cancel.clone());
    }
    Ok(loading)
}

fn queue(lua: &Lua, kind: Kind, path: String, full: PathBuf, root: PathBuf, service: Option<Service>) -> mlua::Result<LuaLoading> {
    let state: Shared = Rc::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job {
        state: state.clone(),
        kind,
        path: path.clone(),
        full,
        root,
        service,
        clusters: None,
        built: None,
        started: false,
        finished_thread: false,
        rx: None,
        cancel: cancel.clone(),
        image: None,
        prepared: None,
    };
    let loader = lua.app_data_ref::<SharedLoader>().ok_or_else(|| rt("load_async: not available here"))?;
    let mut loader = crate::convert::try_mut(&loader, "loader")?;
    if loader.jobs.len() >= MAX_PENDING {
        return Err(rt(format!("load_async: {MAX_PENDING} jobs are pending; wait for an existing job")));
    }
    loader.jobs.push(job);
    Ok(LuaLoading { state, kind, path, cancel })
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_app_data::<SharedLoader>(RefCell::new(Loader::default()));
    let globals = lua.globals();
    let texture: mlua::Table = globals.get("Texture")?;
    texture.set("load_async", lua.create_function(|lua, path: String| start(lua, Kind::Texture, path))?)?;
    let jobs = lua.create_table()?;
    jobs.set("read_text", lua.create_function(|lua, path: String| start(lua, Kind::Text, path))?)?;
    globals.set("jobs", jobs)?;
    let model: mlua::Table = globals.get("Model")?;
    model.set("load_async", lua.create_function(|lua, path: String| start(lua, Kind::Model, path))?)?;
    Ok(())
}

fn spawn_worker(job: &mut Job) -> bool {
    let mut active = ACTIVE_WORKERS.load(Ordering::Acquire);
    loop {
        if active >= max_workers() {
            return false;
        }
        match ACTIVE_WORKERS.compare_exchange_weak(active, active + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(current) => active = current,
        }
    }
    let permit = WorkerPermit;
    let (tx, rx) = mpsc::channel();
    job.rx = Some(rx);
    job.started = true;
    let (full, cancel, kind) = (job.full.clone(), job.cancel.clone(), job.kind);
    let root = job.root.clone();
    let service = job.service.take();
    let clusters = job.clusters.take();
    let task = move || {
        let _permit = permit;
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if let Some(clusters) = clusters {
            let _ = tx.send(Msg::Read);
            let _ = tx.send(match clusters.run(&|| cancel.load(Ordering::Relaxed)) {
                Ok(built) => Msg::Clusters(Box::new(built)),
                Err(error) => Msg::Failed(error),
            });
            return;
        }
        if let Some(action) = service {
            let _ = tx.send(Msg::Read);
            let result = action(cancel.clone());
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(match result {
                    Ok(result) => Msg::Service(result),
                    Err(error) => Msg::Failed(error),
                });
            }
            return;
        }
        if kind == Kind::Text && spark_core::vfs::size(&full).is_some_and(|size| size > MAX_TEXT_BYTES as u64) {
            let _ = tx.send(Msg::Failed(format!("'{}' is larger than {} MiB", full.display(), MAX_TEXT_BYTES >> 20)));
            return;
        }
        let stamp = spark_core::vfs::modified(&full);
        let bytes = match spark_core::vfs::read(&full) {
            Ok(b) => b,
            Err(e) => {
                let _ = tx.send(Msg::Failed(e));
                return;
            }
        };
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let _ = tx.send(Msg::Read);
        match kind {
            Kind::Texture => {
                let result = texture_import::load(&root, &full, &bytes);
                let _ = tx.send(match result {
                    Ok((img, mips)) => Msg::Image(img, mips),
                    Err(e) => Msg::Failed(e),
                });
            }
            Kind::Model => {
                let result = spark_core::model_import::load_with_streams(&root, full, stamp, &bytes, &|| cancel.load(Ordering::Relaxed));
                if !cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(match result {
                        Ok(model) => Msg::Model(Box::new(model)),
                        Err(error) => Msg::Failed(error),
                    });
                }
            }
            Kind::Text => {
                let _ = tx.send(match String::from_utf8(bytes) {
                    Ok(text) if text.len() <= MAX_TEXT_BYTES => Msg::Text(text),
                    Ok(_) => Msg::Failed(format!("'{}' is larger than {} MiB", full.display(), MAX_TEXT_BYTES >> 20)),
                    Err(_) => Msg::Failed(format!("'{}' is not UTF-8 text", full.display())),
                });
            }
            Kind::Service(_) | Kind::Clusters => {}
        }
    };
    // The browser has one thread: run the job at once, the result is waiting for `pump`.
    #[cfg(target_arch = "wasm32")]
    task();
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(error) = std::thread::Builder::new().name("spark-loader".into()).spawn(task) {
        if let Ok(mut state) = job.state.try_borrow_mut() {
            state.done = true;
            state.error = Some(format!("could not start the loading thread: {error}"));
        }
        job.finished_thread = true;
    }
    true
}

/// Once per frame on the frame thread: starts queued workers, takes what they finished, uploads textures and builds at
/// most one model.
/// Whether a job (a file, a request, a calculation) is not finished.
pub(crate) fn busy(lua: &Lua) -> bool {
    lua.app_data_ref::<SharedLoader>().is_some_and(|l| l.try_borrow().is_ok_and(|l| !l.jobs.is_empty()))
}

pub(crate) fn pump(lua: &Lua) -> mlua::Result<()> {
    let Some(loader) = lua.app_data_ref::<SharedLoader>() else { return Ok(()) };
    let mut loader = crate::convert::try_mut(&loader, "loader")?;
    if loader.jobs.is_empty() {
        return Ok(());
    }
    // A cancelled worker still uses a slot until it disconnects.
    loader.jobs.retain(|j| {
        let cancelled = j.state.borrow().cancelled;
        if cancelled {
            j.cancel.store(true, Ordering::Relaxed);
        }
        !cancelled || (j.started && !j.finished_thread)
    });
    let mut running = loader.jobs.iter().filter(|j| j.started && (!j.finished_thread || j.prepared.is_some())).count();
    for job in loader.jobs.iter_mut() {
        if !job.started && running < max_workers() {
            if !spawn_worker(job) {
                break;
            }
            running += 1;
        }
    }
    let mut models_built = 0;
    for job in loader.jobs.iter_mut() {
        if let Some(rx) = &job.rx {
            loop {
                let msg = match rx.try_recv() {
                    Ok(msg) => msg,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if !job.finished_thread {
                            let mut state = crate::convert::try_mut(&job.state, "load job")?;
                            if !state.done {
                                state.error = Some("the loading thread stopped".into());
                                state.done = true;
                            }
                            job.finished_thread = true;
                        }
                        break;
                    }
                };
                let mut s = crate::convert::try_mut(&job.state, "load job")?;
                if s.cancelled {
                    continue;
                }
                match msg {
                    Msg::Read => s.progress = s.progress.max(0.4),
                    Msg::Image(img, mips) => {
                        s.progress = s.progress.max(0.8);
                        job.image = Some((img, mips));
                        job.finished_thread = true;
                    }
                    Msg::Text(text) => {
                        s.text = Some(text);
                        s.progress = 1.0;
                        s.done = true;
                        job.finished_thread = true;
                    }
                    Msg::Service(result) => {
                        s.service = Some(result);
                        s.progress = 1.0;
                        s.done = true;
                        job.finished_thread = true;
                    }
                    Msg::Model(model) => {
                        s.progress = s.progress.max(0.8);
                        job.prepared = Some(model);
                        job.finished_thread = true;
                    }
                    Msg::Clusters(built) => {
                        s.progress = s.progress.max(0.9);
                        job.built = Some(built);
                        job.finished_thread = true;
                    }
                    Msg::Failed(e) => {
                        s.error = Some(e);
                        s.done = true;
                        job.finished_thread = true;
                    }
                }
            }
        }
        if job.state.borrow().done {
            continue;
        }
        if let Some((image, mips)) = job.image.take() {
            let path = job.path.clone();
            let id = with(lua, |w| {
                let t = w.assets.insert_prepared_texture(&path, image, mips).map_err(rt)?;
                w.assets.pin_texture(t);
                Ok(t)
            });
            let mut s = crate::convert::try_mut(&job.state, "load job")?;
            match id {
                Ok(t) => {
                    s.texture = Some(t);
                    s.progress = 1.0;
                }
                Err(e) => s.error = Some(e.to_string()),
            }
            s.done = true;
        } else if let Some(built) = job.built.take() {
            let id = with(lua, |w| w.assets.insert_clusters(*built).map_err(rt));
            let mut s = crate::convert::try_mut(&job.state, "load job")?;
            match id {
                Ok(mesh) => {
                    s.mesh = Some(mesh);
                    s.progress = 1.0;
                }
                Err(e) => s.error = Some(e.to_string()),
            }
            s.done = true;
        } else if models_built < 1
            && let Some(model) = job.prepared.take()
        {
            models_built += 1;
            let path = job.path.clone();
            let id = with(lua, |w| {
                let id = w.assets.insert_prepared_model_with_streams(&path, *model).map_err(rt)?;
                w.assets.pin_model(id);
                Ok(id)
            });
            let mut s = crate::convert::try_mut(&job.state, "load job")?;
            match id {
                Ok(m) => {
                    s.model = Some(m);
                    s.progress = 1.0;
                }
                Err(e) => s.error = Some(e.to_string()),
            }
            s.done = true;
        }
    }
    loader.jobs.retain(|j| !j.state.borrow().done || !j.finished_thread);
    Ok(())
}

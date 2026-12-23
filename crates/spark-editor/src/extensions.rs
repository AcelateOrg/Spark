//! Extensions of the editor: Luau scripts of the project named `*.editor.luau` that add commands, panels, inspector
//! sections and marks in the scene view.
//!
//! Every extension has its own sandboxed state ([`engine::script::tool`]) with the global `editor`; it reaches the
//! open scene and the files of the project, and nothing else on the machine. Nothing runs before the user trusts the
//! project: the answer is kept on this machine, outside the project. The API is described in `docs/editor.d.luau`.
//!
//! Edits of one call are one undo step; a call that fails is taken back. While the mouse is down in a panel or on a
//! handle the edits are one continuous step, like a drag in the inspector.

mod marks;
mod scene;
mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::egui;
use engine::NodeId;
use engine::script::tool::{self, Tool};
use mlua::{AnyUserData, Function, Lua, MultiValue, Table, Value};
use serde_json::Value as Json;

use crate::process::Level;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};
use crate::toasts::Kind;

pub(crate) use marks::Tools;

/// The end of the name of every extension.
pub(crate) const SUFFIX: &str = spark_project::EDITOR_SCRIPT;
/// How long one call may take.
const LIMIT: Duration = Duration::from_secs(5);
/// A text file an extension reads or writes.
const MAX_FILE: u64 = 32 * 1024 * 1024;
const EVENTS: &[&str] = &["selected", "opened", "changed", "saved", "files", "play", "stop"];

pub(crate) fn is_extension(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(SUFFIX))
}

/// What an extension asks the workspace to do after the call.
#[derive(Debug)]
pub(crate) enum Request {
    Toast(Kind, String),
    Log(Level, String),
    Open(PathBuf, Option<u32>),
    Save,
    Play(bool),
}

struct Command {
    name: String,
    group: Option<String>,
    icon: &'static str,
    shortcut: Option<egui::KeyboardShortcut>,
    run: Function,
}

struct Panel {
    title: String,
    icon: &'static str,
    draw: Function,
}

struct Section {
    title: String,
    /// Shown for a selected node with this component (`None` = any node).
    component: Option<String>,
    draw: Function,
}

struct Timer {
    every: Duration,
    due: Instant,
    run: Function,
}

#[derive(Default)]
struct Registered {
    commands: Vec<Command>,
    panels: Vec<Panel>,
    sections: Vec<Section>,
    gizmos: Vec<Function>,
    events: HashMap<String, Vec<Function>>,
    timers: Vec<Timer>,
}

/// What the functions of `editor` share within one extension.
pub(super) struct Host {
    root: PathBuf,
    /// The open scene and the `egui::Ui` of the innermost container, only during a call.
    scene: RefCell<Option<AnyUserData>>,
    ui: RefCell<Vec<AnyUserData>>,
    /// The mouse is down or a text is being typed: edits continue one undo step.
    live: Cell<bool>,
    playing: Cell<bool>,
    out: RefCell<Vec<Request>>,
    added: RefCell<Registered>,
    settings: RefCell<BTreeMap<String, Json>>,
    files: RefCell<Option<Rc<Vec<String>>>>,
    modules: RefCell<BTreeMap<String, Value>>,
    marks: RefCell<marks::Recording>,
    images: RefCell<HashMap<String, Option<egui::TextureHandle>>>,
}

pub(super) fn host(lua: &Lua) -> mlua::Result<Rc<Host>> {
    lua.app_data_ref::<Rc<Host>>().map(|h| h.clone()).ok_or_else(|| mlua::Error::runtime("the editor is not attached"))
}

pub(super) fn rt(message: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(message)
}

impl Host {
    /// A path inside the project; `..`, absolute paths and links that lead out are refused.
    fn inside(&self, path: &str) -> mlua::Result<PathBuf> {
        let rel = engine::vfs::game_relative(path).map_err(rt)?;
        let full = self.root.join(&rel);
        let mut there = full.as_path();
        while !there.exists() {
            match there.parent() {
                Some(up) => there = up,
                None => break,
            }
        }
        let root = self.root.canonicalize().map_err(rt)?;
        if !there.canonicalize().map_err(rt)?.starts_with(root) {
            return Err(rt(format!("'{path}' is outside the project")));
        }
        Ok(full)
    }

    fn files(&self) -> Rc<Vec<String>> {
        self.files.borrow_mut().get_or_insert_with(|| Rc::new(project_files(&self.root))).clone()
    }
}

struct Extension {
    /// The path inside the project, with `/`.
    file: String,
    tool: Tool,
    host: Rc<Host>,
    /// Why the file did not load.
    error: Option<String>,
    /// Callbacks that failed and stay off until the next reload, with the error to show in their place.
    broken: HashMap<String, String>,
}

/// What the last frame saw, to tell what happened since.
#[derive(Default, PartialEq)]
struct Seen {
    scene: Option<PathBuf>,
    revision: u64,
    selection: Vec<NodeId>,
    playing: bool,
}

/// A command of an extension: the file and the name.
pub(crate) type CommandKey = (String, String);

/// One line of the Extensions menu and of the palette.
pub(crate) struct Entry {
    pub key: CommandKey,
    pub group: Option<String>,
    pub icon: &'static str,
    pub keys: String,
}

#[derive(Default)]
pub(crate) struct Extensions {
    root: PathBuf,
    items: Vec<Extension>,
    /// Every extension file of the project, whether it runs or not.
    found: Vec<String>,
    /// `None` = the user has not been asked yet.
    trusted: Option<bool>,
    out: Vec<Request>,
    seen: Seen,
    /// A panel edit is still open as one continuous step.
    dragging: bool,
}

impl Extensions {
    /// Finds the extensions of a project; `trusted` is the answer kept from the last time.
    pub fn open(root: &Path, trusted: Option<bool>, settings: &BTreeMap<String, String>) -> Self {
        let mut all = Self { root: root.to_owned(), trusted, ..Self::default() };
        all.reload(settings);
        all
    }

    pub fn files(&self) -> &[String] {
        &self.found
    }

    pub fn asks(&self) -> bool {
        self.trusted.is_none() && !self.found.is_empty()
    }

    pub fn running(&self) -> bool {
        self.trusted == Some(true)
    }

    pub fn trust(&mut self, yes: bool, settings: &BTreeMap<String, String>) {
        self.trusted = Some(yes);
        self.reload(settings);
    }

    /// Whether a file of the project is an extension that runs, or a module of one, or could become one.
    pub fn uses(&self, file: &str) -> bool {
        self.running() && (is_extension(Path::new(file)) || self.items.iter().any(|item| item.host.modules.borrow().contains_key(file)))
    }

    /// Stops the extensions until the person has answered again.
    pub fn distrust(&mut self) {
        self.trusted = None;
        self.items.clear();
    }

    /// Reads the project again and starts every extension anew.
    pub fn reload(&mut self, settings: &BTreeMap<String, String>) {
        self.items.clear();
        self.found = project_files(&self.root).into_iter().filter(|f| is_extension(Path::new(f))).collect();
        if !self.running() {
            return;
        }
        for file in self.found.clone() {
            let kept = settings.get(&file).and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
            match Extension::start(&self.root, &file, kept) {
                Ok(item) => {
                    if let Some(e) = &item.error {
                        self.out.push(Request::Log(Level::Error, e.clone()));
                        self.out.push(Request::Toast(Kind::Error, crate::i18n::tf("extensions.failed", &[("file", &file)])));
                    }
                    self.items.push(item);
                }
                Err(e) => self.out.push(Request::Log(Level::Error, format!("{file}: {e}"))),
            }
        }
        // What happened before the start is not news.
        self.seen = Seen::default();
    }

    /// Files of the project changed on disk: a changed extension starts anew, the rest hear about it.
    pub fn files_changed(&mut self, changes: &HashSet<PathBuf>, settings: &BTreeMap<String, String>) {
        let names: Vec<String> = changes.iter().filter_map(|p| relative(&self.root, p)).collect();
        let own = |name: &String| {
            is_extension(Path::new(name)) || self.items.iter().any(|item| item.host.modules.borrow().contains_key(name.as_str()))
        };
        if names.iter().any(own) {
            self.reload(settings);
            return;
        }
        for item in &self.items {
            *item.host.files.borrow_mut() = None;
            item.host.images.borrow_mut().retain(|path, _| !names.contains(path));
        }
        self.event("files", None, |lua| lua.create_sequence_from(names.iter().map(String::as_str)).map(Value::Table));
    }

    /// Tells the extensions what happened since the last frame and runs their timers. Returns when to come back.
    pub fn tick(&mut self, scene: &mut Option<SceneDocument>, playing: bool) -> Option<Duration> {
        if self.items.is_empty() {
            return None;
        }
        for item in &self.items {
            item.host.playing.set(playing);
        }
        let now = Seen {
            scene: scene.as_ref().map(|d| d.path().to_owned()),
            revision: scene.as_ref().map_or(0, SceneDocument::revision),
            selection: scene.as_ref().map(|d| d.selection().to_vec()).unwrap_or_default(),
            playing,
        };
        if now != self.seen {
            let old = std::mem::replace(&mut self.seen, now);
            let scene = &mut *scene;
            if old.scene != self.seen.scene {
                let name = self.seen.scene.as_ref().and_then(|p| relative(&self.root, p));
                self.event("opened", scene.as_mut(), |lua| name.as_deref().map(|n| lua.create_string(n)).transpose().map(string));
            } else if old.revision != self.seen.revision {
                self.event("changed", scene.as_mut(), |_| Ok(Value::Nil));
            }
            if old.selection != self.seen.selection {
                let ids = self.seen.selection.clone();
                self.event("selected", scene.as_mut(), |lua| scene::nodes(lua, ids.clone()));
            }
            if old.playing != self.seen.playing {
                self.event(if playing { "play" } else { "stop" }, scene.as_mut(), |_| Ok(Value::Nil));
            }
            // An edit made by a callback is not news to the callbacks.
            self.seen.revision = scene.as_ref().map_or(0, SceneDocument::revision);
        }
        let mut next: Option<Duration> = None;
        for item in &mut self.items {
            let at = Instant::now();
            let due: Vec<(usize, Function)> = {
                let mut added = item.host.added.borrow_mut();
                let timers = added.timers.iter_mut().enumerate().filter(|(_, t)| t.due <= at);
                timers
                    .map(|(i, t)| {
                        t.due = at + t.every;
                        (i, t.run.clone())
                    })
                    .collect()
            };
            for (i, run) in due {
                item.callback(&format!("every {i}"), &mut self.out, scene.as_mut(), None, |_| Ok(MultiValue::new()), &run);
            }
            let wait = item.host.added.borrow().timers.iter().map(|t| t.due.saturating_duration_since(at)).min();
            next = next.into_iter().chain(wait).min();
        }
        self.seen.revision = scene.as_ref().map_or(0, SceneDocument::revision);
        next
    }

    /// A file of the project was saved by the editor.
    pub fn saved(&mut self, path: &Path, scene: Option<&mut SceneDocument>) {
        if let Some(name) = relative(&self.root, path) {
            self.event("saved", scene, |lua| lua.create_string(&name).map(Value::String));
        }
    }

    fn event(&mut self, name: &str, mut scene: Option<&mut SceneDocument>, value: impl Fn(&Lua) -> mlua::Result<Value>) {
        for item in &mut self.items {
            let list = item.host.added.borrow().events.get(name).cloned().unwrap_or_default();
            for (i, run) in list.iter().enumerate() {
                let args = |lua: &Lua| Ok(MultiValue::from_vec(vec![value(lua)?]));
                item.callback(&format!("{name} {i}"), &mut self.out, scene.as_deref_mut(), None, args, run);
            }
        }
    }

    pub fn take(&mut self) -> Vec<Request> {
        let mut out = std::mem::take(&mut self.out);
        for item in &self.items {
            out.append(&mut item.host.out.borrow_mut());
        }
        out
    }

    /// The settings of the extensions as they are kept between sessions.
    pub fn settings(&self, kept: &mut BTreeMap<String, String>) {
        for item in &self.items {
            let settings = item.host.settings.borrow();
            if settings.is_empty() {
                kept.remove(&item.file);
            } else if let Ok(text) = serde_json::to_string(&*settings) {
                kept.insert(item.file.clone(), text);
            }
        }
    }

    // -------------------------------------------------------------- commands

    pub fn commands(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        for item in &self.items {
            for c in &item.host.added.borrow().commands {
                out.push(Entry {
                    key: (item.file.clone(), c.name.clone()),
                    group: c.group.clone(),
                    icon: c.icon,
                    keys: c.shortcut.map(|s| s.format(&egui::ModifierNames::NAMES, false)).unwrap_or_default(),
                });
            }
        }
        out
    }

    /// The command whose keys were pressed.
    pub fn pressed(&self, ctx: &egui::Context) -> Option<CommandKey> {
        self.items.iter().find_map(|item| {
            let added = item.host.added.borrow();
            let hit = added.commands.iter().find(|c| c.shortcut.is_some_and(|s| ctx.input_mut(|i| i.consume_shortcut(&s))))?;
            Some((item.file.clone(), hit.name.clone()))
        })
    }

    pub fn run(&mut self, key: &CommandKey, scene: Option<&mut SceneDocument>) {
        let Some(item) = self.items.iter_mut().find(|i| i.file == key.0) else { return };
        let run = item.host.added.borrow().commands.iter().find(|c| c.name == key.1).map(|c| c.run.clone());
        let Some(run) = run else { return };
        item.host.live.set(false);
        if let Err(e) = item.call(scene, &key.1, None, |_| run.call::<()>(())) {
            self.out.push(Request::Log(Level::Error, e.clone()));
            self.out.push(Request::Toast(Kind::Error, first_line(&e)));
        }
    }

    // -------------------------------------------------------------- panels

    /// Every panel: its key for the dock, icon and title.
    pub fn panels(&self) -> Vec<(String, &'static str, String)> {
        let mut out = Vec::new();
        for item in &self.items {
            for p in &item.host.added.borrow().panels {
                out.push((panel_key(&item.file, &p.title), p.icon, p.title.clone()));
            }
        }
        out
    }

    /// Icon and title of a docked panel, also when its extension does not run.
    pub fn panel_title(&self, key: &str) -> (&'static str, String) {
        let (file, title) = key.split_once('#').unwrap_or(("", key));
        let item = self.items.iter().find(|i| i.file == file);
        let glyph = item.and_then(|i| i.host.added.borrow().panels.iter().find(|p| p.title == title).map(|p| p.icon));
        (glyph.unwrap_or(icon::COMPONENT), title.to_owned())
    }

    pub fn panel(&mut self, ui: &mut egui::Ui, key: &str, scene: &mut Option<SceneDocument>) {
        let (file, title) = key.split_once('#').unwrap_or(("", key));
        let running = self.running();
        let Some(item) = self.items.iter_mut().find(|i| i.file == file) else {
            let why = if running { "extensions.no_panel" } else { "extensions.off" };
            theme::empty_state(ui, icon::COMPONENT, crate::i18n::t(why));
            return;
        };
        let draw = item.host.added.borrow().panels.iter().find(|p| p.title == title).map(|p| p.draw.clone());
        let Some(draw) = draw else {
            match &item.error {
                Some(e) => failure(ui, e),
                None => theme::empty_state(ui, icon::COMPONENT, crate::i18n::t("extensions.no_panel")),
            }
            return;
        };
        let live = self.dragging | touching(ui.ctx());
        egui::ScrollArea::vertical().auto_shrink(false).id_salt(key).show(ui, |ui| {
            item.host.live.set(live);
            item.callback(title, &mut self.out, scene.as_mut(), Some(ui), widgets::argument, &draw);
        });
        self.finish(ui.ctx(), live, scene.as_mut());
    }

    /// The sections of the inspector for the selected nodes.
    pub fn inspector(&mut self, ui: &mut egui::Ui, scene: &mut SceneDocument) {
        let ids = scene.selection().to_vec();
        if ids.is_empty() || self.items.is_empty() {
            return;
        }
        let live = self.dragging | touching(ui.ctx());
        for item in &mut self.items {
            let sections: Vec<(usize, String, Function)> = {
                let added = item.host.added.borrow();
                let shown = added
                    .sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.component.as_deref().is_none_or(|c| ids.iter().all(|id| scene::has(scene, id, c))));
                shown.map(|(i, s)| (i, s.title.clone(), s.draw.clone())).collect()
            };
            for (i, title, draw) in sections {
                ui.add_space(4.);
                theme::section_bar(ui, icon::COMPONENT, &title);
                let id = ("extension", item.file.clone(), i);
                ui.push_id(id, |ui| {
                    item.host.live.set(live);
                    let args = |lua: &Lua| {
                        let mut args = widgets::argument(lua)?;
                        let mut nodes = ids.iter();
                        args.push_back(nodes.next().map(|id| scene::node(lua, id.clone())).transpose()?.unwrap_or(Value::Nil));
                        args.push_back(scene::nodes(lua, ids.clone())?);
                        Ok(args)
                    };
                    item.callback(&format!("inspector {i}"), &mut self.out, Some(&mut *scene), Some(ui), args, &draw);
                });
            }
        }
        self.finish(ui.ctx(), live, Some(scene));
    }

    fn finish(&mut self, ctx: &egui::Context, live: bool, scene: Option<&mut SceneDocument>) {
        let now = touching(ctx);
        if live
            && !now
            && let Some(doc) = scene
        {
            doc.end_interaction();
        }
        self.dragging = now;
    }

    // -------------------------------------------------------------- marks

    /// Collects what the extensions draw in the scene view.
    pub fn marks(&mut self, tools: &mut Tools, scene: &mut SceneDocument) {
        tools.marks.clear();
        for item in &mut self.items {
            let list = item.host.added.borrow().gizmos.clone();
            for (i, draw) in list.iter().enumerate() {
                item.host.marks.borrow_mut().start(&item.file, tools);
                item.host.live.set(tools.held());
                item.callback(&format!("gizmo {i}"), &mut self.out, Some(&mut *scene), None, marks::argument, draw);
                tools.marks.append(&mut item.host.marks.borrow_mut().marks);
            }
        }
        if tools.finished() {
            scene.end_interaction();
        }
    }
}

impl Extension {
    fn start(root: &Path, file: &str, settings: BTreeMap<String, Json>) -> mlua::Result<Self> {
        let host = Rc::new(Host {
            root: root.to_owned(),
            scene: RefCell::default(),
            ui: RefCell::default(),
            live: Cell::new(false),
            playing: Cell::new(false),
            out: RefCell::default(),
            added: RefCell::default(),
            settings: RefCell::new(settings),
            files: RefCell::default(),
            modules: RefCell::default(),
            marks: RefCell::default(),
            images: RefCell::default(),
        });
        let tool = Tool::new(root, LIMIT)?;
        tool.lua.set_app_data(host.clone());
        install(&tool.lua, file)?;
        tool.seal()?;
        let error = match std::fs::read_to_string(root.join(file)) {
            Ok(source) => tool.run(&source, file).err(),
            Err(e) => Some(format!("{file}: {e}")),
        };
        Ok(Self { file: file.to_owned(), tool, host, error, broken: HashMap::new() })
    }

    /// One call into the extension with the scene and the `Ui` at hand. Its edits are one undo step called `label`,
    /// and a failed call leaves none.
    fn call(
        &self,
        mut scene: Option<&mut SceneDocument>,
        label: &str,
        ui: Option<&mut egui::Ui>,
        f: impl FnOnce(&Lua) -> mlua::Result<()>,
    ) -> Result<(), String> {
        let lua = &self.tool.lua;
        let grouped = !self.host.live.get();
        if grouped && let Some(doc) = scene.as_deref_mut() {
            doc.begin_script(label);
        }
        let result = self.tool.guarded(|| {
            lua.scope(|scope| {
                if let Some(doc) = scene.as_deref_mut() {
                    *self.host.scene.borrow_mut() = Some(scope.create_any_userdata_ref_mut(doc)?);
                }
                if let Some(ui) = ui {
                    self.host.ui.borrow_mut().push(scope.create_any_userdata_ref_mut(ui)?);
                }
                f(lua)
            })
        });
        *self.host.scene.borrow_mut() = None;
        self.host.ui.borrow_mut().clear();
        if grouped && let Some(doc) = scene {
            let edited = doc.end_script();
            if edited && result.is_err() {
                let _ = doc.undo();
            }
        }
        result
    }

    /// [`Extension::call`] of a function that runs again and again: after a failure it stays off until the reload.
    fn callback(
        &mut self,
        key: &str,
        out: &mut Vec<Request>,
        scene: Option<&mut SceneDocument>,
        ui: Option<&mut egui::Ui>,
        args: impl FnOnce(&Lua) -> mlua::Result<MultiValue>,
        run: &Function,
    ) {
        if let Some(e) = self.broken.get(key) {
            if let Some(ui) = ui {
                failure(ui, e);
            }
            return;
        }
        if let Err(e) = self.call(scene, key, ui, |lua| run.call::<()>(args(lua)?)) {
            out.push(Request::Log(Level::Error, e.clone()));
            out.push(Request::Toast(Kind::Error, first_line(&e)));
            self.broken.insert(key.to_owned(), e);
        }
    }
}

fn failure(ui: &mut egui::Ui, error: &str) {
    ui.colored_label(theme::ERROR, format!("{}  {}", icon::ERROR, crate::i18n::t("extensions.stopped")));
    ui.add(egui::Label::new(egui::RichText::new(error).monospace().small().color(theme::TEXT_DIM)).wrap().selectable(true));
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim_start_matches("runtime error: ").to_owned()
}

/// The mouse is down or a text is being typed.
fn touching(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.pointer.any_down()) || ctx.text_edit_focused()
}

fn string(s: Option<mlua::LuaString>) -> Value {
    s.map_or(Value::Nil, Value::String)
}

pub(crate) fn panel_key(file: &str, title: &str) -> String {
    format!("{file}#{title}")
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// Every file of the project the editor shows, sorted, without hidden and build folders.
fn project_files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // A link is not followed: it may lead out of the project or in a circle.
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') || kind.is_symlink() || out.len() >= 200_000 {
                continue;
            }
            if kind.is_dir() {
                if depth < 32 && !(depth == 0 && matches!(name.as_str(), "target" | "dist" | "node_modules")) {
                    walk(root, &entry.path(), depth + 1, out);
                }
            } else if let Some(rel) = relative(root, &entry.path()) {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out.sort();
    out
}

// ------------------------------------------------------------------ the global `editor`

fn icon_of(name: &str) -> mlua::Result<&'static str> {
    const ICONS: &[(&str, &str)] = &[
        ("anchor", icon::NAV_AGENT),
        ("brush", icon::BRUSH),
        ("bug", icon::BUG),
        ("camera", icon::CAMERA),
        ("chart", icon::PROFILER),
        ("check", icon::CHECK),
        ("code", icon::CODE),
        ("copy", icon::COPY),
        ("cube", icon::CUBE),
        ("eraser", icon::ERASER),
        ("eye", icon::EYE),
        ("file", icon::FILE_TEXT),
        ("folder", icon::FOLDER),
        ("gear", icon::SETTINGS),
        ("globe", icon::WORLD),
        ("grid", icon::GRID),
        ("hammer", icon::BUILD),
        ("image", icon::IMAGE),
        ("info", icon::INFO),
        ("layers", icon::SCENE),
        ("light", icon::POINT_LIGHT),
        ("link", icon::EXTERNAL),
        ("list", icon::LIST),
        ("lock", icon::LOCK),
        ("magnet", icon::SNAP),
        ("map", icon::MARKER),
        ("mountains", icon::TERRAIN),
        ("move", icon::MOVE),
        ("package", icon::PREFAB),
        ("palette", icon::MATERIAL),
        ("path", icon::SPLINE),
        ("plant", icon::FOLIAGE),
        ("play", icon::RUN),
        ("plus", icon::PLUS),
        ("puzzle", icon::COMPONENT),
        ("reload", icon::RELOAD),
        ("save", icon::SAVE),
        ("search", icon::SEARCH),
        ("sound", icon::SOUND),
        ("sparkle", icon::ASSISTANT),
        ("table", icon::TABLE),
        ("tag", icon::TAG),
        ("trash", icon::TRASH),
        ("tree", icon::HIERARCHY),
        ("warning", icon::WARN),
        ("water", icon::WATER),
        ("wind", icon::TRAIL),
    ];
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, glyph)| *glyph).ok_or_else(|| {
        let names: Vec<&str> = ICONS.iter().map(|(n, _)| *n).collect();
        rt(format!("{} (icons: {})", tool::unknown("the icon set", name, &names), names.join(", ")))
    })
}

/// `Ctrl+Alt+G`; Ctrl is Cmd on a Mac.
fn shortcut(text: &str) -> Option<egui::KeyboardShortcut> {
    let mut modifiers = egui::Modifiers::NONE;
    let mut key = None;
    for part in text.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "cmd" => modifiers |= egui::Modifiers::COMMAND,
            "alt" => modifiers |= egui::Modifiers::ALT,
            "shift" => modifiers |= egui::Modifiers::SHIFT,
            _ if key.is_none() => key = Some(egui::Key::from_name(part).or_else(|| egui::Key::from_name(&part.to_ascii_uppercase()))?),
            _ => return None,
        }
    }
    Some(egui::KeyboardShortcut::new(modifiers, key?))
}

struct Settings;

/// A setting as text: a list of three numbers stays a list, so vectors and colors are marked.
fn to_json(v: &spark_reflect::Value) -> Json {
    use spark_reflect::Value as V;
    match v {
        V::Vec3(a) => serde_json::json!({ "$vec3": a }),
        V::Color(a) => serde_json::json!({ "$color": a }),
        V::List(items) => Json::Array(items.iter().map(to_json).collect()),
        V::Map(pairs) => Json::Object(pairs.iter().map(|(k, v)| (k.clone(), to_json(v))).collect()),
        V::Enum { variant, fields } => {
            let kind = ("kind".to_owned(), Json::String(variant.clone()));
            Json::Object(std::iter::once(kind).chain(fields.iter().map(|(k, v)| (k.clone(), to_json(v)))).collect())
        }
        v => spark_devtools::command_json::value_to_json(v),
    }
}

fn from_json(v: &Json) -> spark_reflect::Value {
    use spark_reflect::Value as V;
    let floats = |v: &Json| -> Vec<f32> { v.as_array().into_iter().flatten().map(|n| n.as_f64().unwrap_or(0.) as f32).collect() };
    match v {
        Json::Null => V::None,
        Json::Bool(b) => V::Bool(*b),
        Json::Number(n) => V::Float(n.as_f64().unwrap_or(0.)),
        Json::String(s) => V::Str(s.clone()),
        Json::Array(items) => V::List(items.iter().map(from_json).collect()),
        Json::Object(map) => {
            if let Some(Ok(a)) = map.get("$vec3").map(|v| floats(v).try_into()) {
                return V::Vec3(a);
            }
            if let Some(Ok(a)) = map.get("$color").map(|v| floats(v).try_into()) {
                return V::Color(a);
            }
            V::Map(map.iter().map(|(k, v)| (k.clone(), from_json(v))).collect())
        }
    }
}

impl mlua::UserData for Settings {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(mlua::MetaMethod::Index, |lua, _, key: String| match host(lua)?.settings.borrow().get(&key) {
            Some(json) => tool::to_lua(lua, &from_json(json)),
            None => Ok(Value::Nil),
        });
        methods.add_meta_method(mlua::MetaMethod::NewIndex, |lua, _, (key, value): (String, Value)| {
            let host = host(lua)?;
            let mut settings = host.settings.borrow_mut();
            if value.is_nil() {
                settings.remove(&key);
            } else {
                let value = tool::from_lua(&value, &format!("editor.settings.{key}"))?;
                settings.insert(key, to_json(&value));
            }
            Ok(())
        });
    }
}

fn option<T: mlua::FromLua>(options: Option<&Table>, key: &str) -> mlua::Result<Option<T>> {
    options.map_or(Ok(None), |t| t.get(key))
}

fn icon_option(options: Option<&Table>) -> mlua::Result<&'static str> {
    option::<String>(options, "icon")?.map_or(Ok(icon::COMPONENT), |name| icon_of(&name))
}

fn install(lua: &Lua, file: &str) -> mlua::Result<()> {
    let globals = lua.globals();
    let editor = lua.create_table()?;
    editor.set("language", crate::i18n::lang().code())?;
    editor.set("file", file)?;
    editor.set("settings", Settings)?;
    editor.set(
        "command",
        lua.create_function(|lua, (name, run, options): (String, Function, Option<Table>)| {
            if let Some(t) = &options {
                tool::options(t, "editor.command", &["menu", "icon", "key"])?;
            }
            let options = options.as_ref();
            let shortcut = match option::<String>(options, "key")? {
                Some(text) => Some(shortcut(&text).ok_or_else(|| rt(format!("editor.command: '{text}' is not a key like 'Ctrl+Alt+G'")))?),
                None => None,
            };
            let command = Command { group: option(options, "menu")?, icon: icon_option(options)?, shortcut, name, run };
            let host = host(lua)?;
            let mut added = host.added.borrow_mut();
            added.commands.retain(|c| c.name != command.name);
            added.commands.push(command);
            Ok(())
        })?,
    )?;
    editor.set(
        "panel",
        lua.create_function(|lua, (title, draw, options): (String, Function, Option<Table>)| {
            if let Some(t) = &options {
                tool::options(t, "editor.panel", &["icon"])?;
            }
            let panel = Panel { icon: icon_option(options.as_ref())?, title, draw };
            let host = host(lua)?;
            let mut added = host.added.borrow_mut();
            added.panels.retain(|p| p.title != panel.title);
            added.panels.push(panel);
            Ok(())
        })?,
    )?;
    editor.set(
        "inspector",
        lua.create_function(|lua, (title, component, draw): (String, Option<String>, Function)| {
            if let Some(c) = &component {
                scene::known_component(c)?;
            }
            host(lua)?.added.borrow_mut().sections.push(Section { title, component, draw });
            Ok(())
        })?,
    )?;
    editor.set(
        "gizmo",
        lua.create_function(|lua, draw: Function| {
            host(lua)?.added.borrow_mut().gizmos.push(draw);
            Ok(())
        })?,
    )?;
    editor.set(
        "on",
        lua.create_function(|lua, (name, run): (String, Function)| {
            if !EVENTS.contains(&name.as_str()) {
                return Err(rt(format!("editor.on: {} (events: {})", tool::unknown("the editor", &name, EVENTS), EVENTS.join(", "))));
            }
            host(lua)?.added.borrow_mut().events.entry(name).or_default().push(run);
            Ok(())
        })?,
    )?;
    editor.set(
        "every",
        lua.create_function(|lua, (seconds, run): (f64, Function)| {
            if !(0.05..=86_400.).contains(&seconds) {
                return Err(rt("editor.every: the time must be 0.05 s to a day"));
            }
            let every = Duration::from_secs_f64(seconds);
            host(lua)?.added.borrow_mut().timers.push(Timer { every, due: Instant::now() + every, run });
            Ok(())
        })?,
    )?;
    editor.set(
        "toast",
        lua.create_function(|lua, (text, kind): (String, Option<String>)| {
            let kind = match kind.as_deref() {
                None | Some("info") => Kind::Info,
                Some("success") => Kind::Success,
                Some("warning") => Kind::Warning,
                Some("error") => Kind::Error,
                Some(other) => return Err(rt(format!("editor.toast: '{other}' is not info, success, warning or error"))),
            };
            host(lua)?.out.borrow_mut().push(Request::Toast(kind, text));
            Ok(())
        })?,
    )?;
    editor.set("playing", lua.create_function(|lua, ()| Ok(host(lua)?.playing.get()))?)?;
    editor.set("play", lua.create_function(|lua, ()| push(lua, Request::Play(true)))?)?;
    editor.set("stop", lua.create_function(|lua, ()| push(lua, Request::Play(false)))?)?;
    editor.set("save", lua.create_function(|lua, ()| push(lua, Request::Save))?)?;
    editor.set(
        "open",
        lua.create_function(|lua, (path, line): (String, Option<u32>)| {
            let full = host(lua)?.inside(&path)?;
            if !full.is_file() {
                return Err(rt(format!("editor.open: no file '{path}'")));
            }
            push(lua, Request::Open(full, line))
        })?,
    )?;
    install_files(lua, &editor)?;
    editor.set("scene", scene::table(lua)?)?;
    globals.set("editor", editor)?;
    let say = |level: Level| lua.create_function(move |lua, values: MultiValue| push(lua, Request::Log(level, tool::text(values))));
    globals.set("print", say(Level::Info)?)?;
    globals.set("warn", say(Level::Warn)?)?;
    globals.set("loadstring", Value::Nil)?;
    globals.set("require", lua.create_function(require)?)?;
    Ok(())
}

fn push(lua: &Lua, request: Request) -> mlua::Result<()> {
    host(lua)?.out.borrow_mut().push(request);
    Ok(())
}

/// A module of the project, by its path from the project folder. It runs once per extension.
fn require(lua: &Lua, path: String) -> mlua::Result<Value> {
    let host = host(lua)?;
    let mut name = path.strip_prefix("@game/").unwrap_or(&path).to_owned();
    if !name.ends_with(".luau") {
        name.push_str(".luau");
    }
    let full = host.inside(&name)?;
    let name = relative(&host.root, &full).unwrap_or(name);
    if let Some(value) = host.modules.borrow().get(&name) {
        // A module that is still loading stands as `false`.
        return if matches!(value, Value::Boolean(false)) {
            Err(rt(format!("require: '{name}' requires itself")))
        } else {
            Ok(value.clone())
        };
    }
    let source = std::fs::read_to_string(&full).map_err(|e| rt(format!("require: '{name}': {e}")))?;
    host.modules.borrow_mut().insert(name.clone(), Value::Boolean(false));
    let value: mlua::Result<Value> = lua.load(source).set_name(format!("@{name}")).eval();
    // A failed module can be tried again, and its file is still watched.
    let kept = value.as_ref().map_or(Value::Nil, |v| if v.is_nil() { Value::Boolean(true) } else { v.clone() });
    host.modules.borrow_mut().insert(name, kept);
    value
}

fn install_files(lua: &Lua, editor: &Table) -> mlua::Result<()> {
    editor.set(
        "files",
        lua.create_function(|lua, (ending, folder): (Option<String>, Option<String>)| {
            let ending = ending.unwrap_or_default().to_lowercase();
            let folder = folder.map(|f| format!("{}/", f.trim_matches('/'))).filter(|f| f != "/").unwrap_or_default();
            let files = host(lua)?.files();
            let fits = files.iter().filter(|f| f.starts_with(&folder) && f.to_lowercase().ends_with(&ending));
            lua.create_sequence_from(fits.map(String::as_str))
        })?,
    )?;
    editor.set("exists", lua.create_function(|lua, path: String| Ok(host(lua)?.inside(&path)?.exists()))?)?;
    editor.set(
        "read",
        lua.create_function(|lua, path: String| {
            let full = host(lua)?.inside(&path)?;
            let problem = |e: &dyn std::fmt::Display| rt(format!("editor.read: '{path}': {e}"));
            if std::fs::metadata(&full).map_err(|e| problem(&e))?.len() > MAX_FILE {
                return Err(problem(&"the file is larger than 32 MiB"));
            }
            lua.create_string(std::fs::read(&full).map_err(|e| problem(&e))?)
        })?,
    )?;
    editor.set(
        "write",
        lua.create_function(|lua, (path, text): (String, mlua::LuaString)| {
            let host = host(lua)?;
            let full = host.inside(&path)?;
            let problem = |e: &dyn std::fmt::Display| rt(format!("editor.write: '{path}': {e}"));
            let hidden = path.replace('\\', "/").split('/').any(|part| part.starts_with('.'));
            if hidden {
                return Err(problem(&"hidden files and folders are not for extensions"));
            }
            let text = text.as_bytes();
            if text.len() as u64 > MAX_FILE {
                return Err(problem(&"the text is larger than 32 MiB"));
            }
            if let Some(dir) = full.parent() {
                std::fs::create_dir_all(dir).map_err(|e| problem(&e))?;
            }
            // Another program never sees half of the text.
            let temporary = full.with_extension(format!("tmp{}", std::process::id()));
            std::fs::write(&temporary, &*text).map_err(|e| problem(&e))?;
            std::fs::rename(&temporary, &full).map_err(|e| {
                let _ = std::fs::remove_file(&temporary);
                problem(&e)
            })?;
            *host.files.borrow_mut() = None;
            Ok(())
        })?,
    )
}

/// A new extension with one of everything.
pub(crate) const TEMPLATE: &str = include_str!("extensions/template.luau");

//! The project file tree. Scanned once and re-scanned when the file watcher reports changes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Align2, Color32, FontId, RichText, Sense, vec2};

use super::Action;
use crate::i18n::{t, tf};
use crate::keys::Cmd;
use crate::theme::{self, icon};

mod browser;
mod files;
mod navigation;
mod selection;
mod shortcuts;
mod thumbnails;
use crate::settings::{CardSize, FolderView};
use navigation::ScrollAnchor;
use shortcuts::Shortcuts;
use thumbnails::Thumbnails;

/// Never shown.
const ALWAYS_HIDDEN: &[&str] = &[".git", ".DS_Store", "Thumbs.db"];
/// Generated folders: shown dimmed.
const GENERATED: &[&str] = &["dist", "screenshots", "target"];
const MAX_DIRECTORY_DEPTH: usize = 256;
const ROW: f32 = 23.0;
const INDENT: f32 = 14.0;
const ROOT_DOCUMENTS: [(&str, &str); 2] = [("game.toml", icon::SETTINGS), ("AGENTS.md", icon::FILE_TEXT)];

struct Node {
    name: String,
    path: PathBuf,
    dir: bool,
    dimmed: bool,
    children: Vec<Node>,
}

struct Scan {
    nodes: Vec<Node>,
    search: Search,
    first_issue: Option<String>,
}

/// The scan worker builds routes through the sorted tree. A hit owns neither a second path nor
/// an entire Node; the UI follows the indices only for rows that are actually on screen.
struct Entry {
    folded: Box<str>,
    kind: usize,
    route: Box<[usize]>,
}

#[derive(Default)]
struct Search {
    files: Vec<Entry>,
    // Optional entry IDs from this scan, never guessed paths or main-thread filesystem checks.
    root_documents: [Option<usize>; ROOT_DOCUMENTS.len()],
    kinds: Vec<&'static str>,
    input: String,
    query: String,
    hits: Vec<usize>,
    scroll_top: bool,
}

pub(crate) fn file_kind(path: &Path) -> &'static str {
    match spark_project::assets::kind_of(path.file_name().and_then(|n| n.to_str()).unwrap_or_default()) {
        Some("texture") => "image",
        Some(kind) => kind,
        None => match path_icon(path).0 {
            icon::SCRIPT => "script",
            icon::IMAGE => "image",
            icon::SHADER => "shader",
            icon::SETTINGS => "config",
            icon::FILE_TEXT => "text",
            _ => "other",
        },
    }
}

impl Search {
    /// Classify once in the scan worker. The project registry owns the asset formats;
    /// fall back to the browser's own file types for scripts and editor-only formats.
    fn kind(node: &Node) -> &'static str {
        if node.dir {
            return "folder";
        }
        file_kind(&node.path)
    }

    fn build(root: &Path, nodes: &[Node]) -> Self {
        fn visit(root: &Path, nodes: &[Node], route: &mut Vec<usize>, index: &mut Search) {
            for (i, node) in nodes.iter().enumerate() {
                route.push(i);
                if route.len() == 1
                    && !node.dir
                    && let Some(slot) = ROOT_DOCUMENTS.iter().position(|&(name, _)| node.name == name)
                {
                    index.root_documents[slot] = Some(index.files.len());
                }
                let name = Search::kind(node);
                let kind = index.kinds.iter().position(|&k| k == name).unwrap_or_else(|| {
                    index.kinds.push(name);
                    index.kinds.len() - 1
                });
                let folded = project_path(root, &node.path).to_lowercase().into_boxed_str();
                index.files.push(Entry { folded, kind, route: route.clone().into_boxed_slice() });
                if node.dir {
                    visit(root, &node.children, route, index);
                }
                route.pop();
            }
        }
        let mut index = Self::default();
        visit(root, nodes, &mut Vec::new(), &mut index);
        index
    }

    /// The empty query uses the ordinary tree. Keep the last hits so clearing and retyping can reuse them.
    fn update(&mut self, input: &str) -> bool {
        let input = input.trim();
        if input.is_empty() {
            return false;
        }
        if self.input == input {
            return true;
        }
        let query = input.replace('\\', "/");
        let needle = query.trim_start_matches("./");
        if needle.is_empty() {
            return false;
        }
        input.clone_into(&mut self.input);
        let needle = needle.to_lowercase();
        if self.query == needle {
            return true;
        }
        self.query = needle;
        self.scroll_top = true;
        self.hits.clear();
        let (kind, text) = crate::project_index::parts(&self.query);
        let kind = if let Some(name) = kind {
            // While typing a kind that isn't in the index, skip the file pass altogether.
            let Some(slot) = self.kinds.iter().position(|&k| k == name) else { return true };
            Some(slot)
        } else {
            None
        };
        let text = text.trim_start_matches("./");
        let by_path = text.contains('/');
        self.hits.extend(self.files.iter().enumerate().filter_map(|(i, file)| {
            if kind.is_some_and(|k| k != file.kind) {
                return None;
            }
            if text.is_empty() {
                return Some(i);
            }
            let key = if by_path { file.folded.as_ref() } else { file.folded.rsplit('/').next().unwrap_or_default() };
            key.contains(text).then_some(i)
        }));
        if !text.is_empty() {
            self.hits.sort_by_key(|&id| {
                let path = self.files[id].folded.as_ref();
                crate::project_index::priority(path, text)
            });
        }
        // A folder is scanned before loose files. Enter on a project filename must not
        // open a nested project's manifest instead. Preserve qualified paths and type filters.
        if let Some(slot) = ROOT_DOCUMENTS.iter().position(|&(name, _)| text.eq_ignore_ascii_case(name))
            && let Some(root) = self.root_documents[slot]
            && let Some(hit) = self.hits.iter().position(|&id| id == root)
        {
            self.hits[..=hit].rotate_right(1);
        }
        true
    }

    fn result<'a>(&self, nodes: &'a [Node], row: usize) -> &'a Node {
        Self::node_at(nodes, &self.files[self.hits[row]])
    }

    fn node_at<'a>(nodes: &'a [Node], entry: &Entry) -> &'a Node {
        let (file, folders) = entry.route.split_last().expect("every file has a slot");
        let children = folders.iter().fold(nodes, |tree, &index| tree[index].children.as_slice());
        &children[*file]
    }
}

fn project_path(root: &Path, path: &Path) -> String {
    if path == root {
        ".".into()
    } else {
        path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
    }
}

pub struct Explorer {
    /// Files Git sees as new or changed, with the color of the mark.
    pub(super) marks: HashMap<PathBuf, Color32>,
    root: PathBuf,
    title: String,
    nodes: Vec<Node>,
    search: Search,
    expanded: HashSet<PathBuf>,
    /// Active path, distinct from the fixed end of a Shift selection.
    pub(super) selected: Option<PathBuf>,
    selection: HashSet<PathBuf>,
    selection_anchor: Option<PathBuf>,
    selection_view: Option<egui::Id>,
    single_click: bool,
    folder_view: FolderView,
    scroll_to: Option<PathBuf>,
    current_dir: PathBuf,
    filter: String,
    grid_mode: bool,
    card_size: CardSize,
    shortcuts: Shortcuts,
    thumbnails: Thumbnails,
    sidebar: bool,
    focus_search: bool,
    focus_files: bool,
    folder_anchor: Option<PathBuf>,
    scroll_anchor: Option<ScrollAnchor>,
    needs_scan: bool,
    show_hidden: bool,
    pending_scan: Option<Receiver<Scan>>,
    index_version: u64,
    scan_issue: Option<String>,
    focus_id: Option<egui::Id>,
    held: files::Held,
    /// Folders to go back and forward to.
    behind: Vec<PathBuf>,
    ahead: Vec<PathBuf>,
}

impl Explorer {
    pub fn new(root: &Path, title: &str) -> Self {
        let mut expanded = HashSet::new();
        expanded.insert(root.join("src"));
        Self {
            marks: HashMap::new(),
            root: root.to_path_buf(),
            title: title.to_string(),
            nodes: Vec::new(),
            search: Search::default(),
            expanded,
            selected: None,
            selection: HashSet::new(),
            selection_anchor: None,
            selection_view: None,
            single_click: false,
            folder_view: FolderView::Auto,
            scroll_to: None,
            current_dir: root.to_path_buf(),
            filter: String::new(),
            grid_mode: true,
            card_size: CardSize::Regular,
            shortcuts: Shortcuts::default(),
            thumbnails: Thumbnails::default(),
            sidebar: false,
            focus_search: false,
            focus_files: false,
            folder_anchor: None,
            scroll_anchor: None,
            needs_scan: true,
            show_hidden: false,
            pending_scan: None,
            index_version: 0,
            scan_issue: None,
            focus_id: None,
            held: Default::default(),
            behind: Vec::new(),
            ahead: Vec::new(),
        }
    }

    /// Something changed on disk: re-scan before the next draw.
    pub fn invalidate(&mut self) {
        self.needs_scan = true;
    }

    /// Expands the folders down to `path` and selects it.
    pub fn reveal(&mut self, path: &Path) {
        let mut p = path.parent();
        while let Some(dir) = p {
            if dir == self.root || !dir.starts_with(&self.root) {
                break;
            }
            self.expanded.insert(dir.to_path_buf());
            p = dir.parent();
        }
        self.select_only(Some(path));
    }

    /// Explicit navigation (unlike a diagnostic click) may clear the asset search.
    /// Scroll the virtualized row into view even if it wasn't drawn this frame.
    pub(super) fn locate(&mut self, path: &Path) {
        let Some(parent) = path.parent().filter(|dir| dir.starts_with(&self.root)) else { return };
        self.filter.clear();
        self.current_dir = parent.to_path_buf();
        self.folder_anchor = Some(self.current_dir.clone());
        self.reveal(path);
        self.scroll_to = Some(path.to_path_buf());
    }

    pub(super) fn set_title(&mut self, title: &str) {
        self.title = title.to_owned();
    }

    pub(super) fn focus_files(&mut self) {
        self.focus_files = true;
    }

    pub(super) fn focus_search(&mut self) {
        self.focus_search = true;
    }

    pub(super) fn view_options(&self) -> (bool, bool) {
        (self.grid_mode, self.sidebar)
    }

    pub(super) fn set_view_options(&mut self, cards: bool, folders: bool) {
        if self.grid_mode != cards {
            // Restoring or resetting a layout should reveal the same file as the manual switch,
            // without moving keyboard focus out of the editor that requested it.
            let had_focus = self.focus_files;
            self.switch_view();
            self.focus_files = had_focus;
        }
        self.sidebar = folders;
    }

    fn scan(&mut self, ctx: &egui::Context) {
        if let Some(pending) = &self.pending_scan {
            match pending.try_recv() {
                Ok(mut scan) => {
                    // A save elsewhere can rebuild the index while the user is in row 900 of this query.
                    // Reset the result scroll only for new text, not on every file-watcher notification.
                    if scan.search.update(&self.filter) && scan.search.query == self.search.query {
                        scan.search.scroll_top = false;
                    }
                    self.index_version = self.index_version.wrapping_add(1);
                    self.nodes = scan.nodes;
                    self.search = scan.search;
                    self.scan_issue = scan.first_issue;
                    let paths = self.palette_files().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
                    crate::project_index::Snapshot::publish(ctx, &self.root, paths, self.scan_issue.is_some());
                    // A scan started before a create/rename is already stale. Reconcile only
                    // against a complete, current snapshot; never stat selected files in the UI.
                    if !self.needs_scan && self.scan_issue.is_none() {
                        self.shortcuts.prune(&self.nodes, &self.root);
                        if self.current_dir != self.root && !indexed(&self.nodes, &self.root, &self.current_dir).is_some_and(|n| n.dir) {
                            self.current_dir = self.root.clone();
                            self.folder_anchor = Some(self.root.clone());
                        }
                        if self.selection.len() == 1
                            && self.selected.as_deref().is_some_and(|p| p != self.root && indexed(&self.nodes, &self.root, p).is_none())
                        {
                            self.select_only(None);
                        }
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.scan_issue = Some(t("explorer.index_stopped").into()),
            }
            self.pending_scan = None;
        }
        if !self.needs_scan {
            return;
        }
        self.needs_scan = false;
        let (send, receive) = mpsc::channel();
        let root = self.root.clone();
        let ctx = ctx.clone();
        let show_hidden = self.show_hidden;
        match std::thread::Builder::new().name("spark-project-index".into()).spawn(move || {
            let mut first_issue = None;
            let nodes = scan_dir(&root, show_hidden, false, 0, &mut first_issue);
            let search = Search::build(&root, &nodes);
            if send.send(Scan { nodes, search, first_issue }).is_ok() {
                ctx.request_repaint();
            }
        }) {
            Ok(_) => self.pending_scan = Some(receive),
            Err(error) => self.scan_issue = Some(error.to_string()),
        }
    }

    /// The palette can be opened while the Project drawer is folded. Poll the same
    /// worker rather than walking the whole project again on the UI thread.
    pub(super) fn palette_index(&mut self, ctx: &egui::Context) -> (u64, Option<&'static str>) {
        self.scan(ctx);
        let status = if self.pending_scan.is_some() {
            Some(t("explorer.indexing"))
        } else {
            self.scan_issue.as_ref().map(|_| t("explorer.index_incomplete"))
        };
        (self.index_version, status)
    }

    pub(super) fn palette_files(&self) -> impl Iterator<Item = &Path> {
        self.search.files.iter().filter_map(|entry| {
            let node = Search::node_at(&self.nodes, entry);
            if node.dir || node.dimmed || entry.folded.split('/').any(|name| name.starts_with('.') || name == "node_modules") {
                return None;
            }
            node.path.strip_prefix(&self.root).ok()
        })
    }

    /// Creation from the toolbar follows the visible folder, not a stale selection in an unrelated panel.
    pub(super) fn target_dir(&self) -> PathBuf {
        if (!self.grid_mode || !self.filter.trim().is_empty())
            && let Some(path) = self.selected.as_deref().filter(|p| p.starts_with(&self.root))
        {
            if path == self.root || indexed(&self.nodes, &self.root, path).is_some_and(|n| n.dir) {
                return path.to_path_buf();
            }
            if let Some(parent) = path.parent().filter(|p| p.starts_with(&self.root)) {
                return parent.to_path_buf();
            }
        }
        self.current_dir.clone()
    }
}

/// Fit the actual font at this UI scale. Keep both ends: spark.import.toml and
/// spark.import_cache must remain distinguishable in a compact project grid.
fn file_caption(painter: &egui::Painter, rect: egui::Rect, name: &str, color: Color32) {
    let layout = |label| painter.layout_no_wrap(label, FontId::proportional(12.5), color);
    let mut galley = layout(name.to_owned());
    if galley.size().x > rect.width() {
        let boundaries: Vec<_> = name.char_indices().map(|(i, _)| i).chain(std::iter::once(name.len())).collect();
        let count = boundaries.len() - 1;
        galley = layout("…".to_owned());
        let (mut lo, mut hi) = (0, count);
        while lo + 1 < hi {
            let keep = (lo + hi) / 2;
            let left = boundaries[keep.div_ceil(2)];
            let right = boundaries[count - keep / 2];
            let candidate = layout(format!("{}…{}", &name[..left], &name[right..]));
            if candidate.size().x <= rect.width() {
                (lo, galley) = (keep, candidate);
            } else {
                hi = keep;
            }
        }
    }
    painter.with_clip_rect(rect).galley(rect.left_center() - vec2(0.0, galley.size().y * 0.5), galley, color);
}

fn create_menu(ui: &mut egui::Ui, dir: &Path, actions: &mut Vec<Action>) {
    if theme::menu_action(ui, icon::SCENE, t("asset_browser.new_scene"), "", true).clicked() {
        actions.push(Action::NewScene(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::FILE_PLUS, t("explorer.new_file"), "", true).clicked() {
        actions.push(Action::NewFile(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::SCRIPT, t("explorer.new_script"), "", true).clicked() {
        actions.push(Action::NewScript(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::LAYOUT, t("interface.new_file"), "", true).clicked() {
        actions.push(Action::NewInterface(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::TABLE, t("data.new_file"), "", true).clicked() {
        actions.push(Action::NewData(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::SHADER, t("graph.new_file"), "", true).clicked() {
        actions.push(Action::NewGraph(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::GRID, t("tile_shapes.new_file"), "", true).clicked() {
        actions.push(Action::NewMap(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::FOLDER_PLUS, t("explorer.new_folder"), &Cmd::FilesFolder.keys(), true).clicked() {
        actions.push(Action::NewFolder(dir.to_path_buf()));
    }
    if theme::menu_action(ui, icon::IMPORT, t("intake.menu"), "", true).clicked() {
        actions.push(Action::ImportAssets { dir: dir.to_path_buf(), files: Vec::new() });
    }
}

fn dir_menu(ui: &mut egui::Ui, root: &Path, dir: &Path, actions: &mut Vec<Action>) {
    create_menu(ui, dir, actions);
    ui.separator();
    if theme::menu_action(ui, icon::FOLDER_OPEN, t("explorer.reveal"), "", true).clicked() {
        actions.push(Action::Reveal(dir.to_path_buf()));
    }
    copy_paths(ui, root, dir);
    if dir != root {
        ui.separator();
        if theme::menu_action(ui, icon::TEXT_T, t("explorer.rename"), "", true).clicked() {
            actions.push(Action::Rename(dir.to_path_buf()));
        }
        if theme::menu_action(ui, icon::TRASH, t("explorer.delete"), "", true).clicked() {
            actions.push(Action::Delete(dir.to_path_buf()));
        }
    }
}

fn copy_paths(ui: &mut egui::Ui, root: &Path, path: &Path) {
    if theme::menu_action(ui, icon::COPY, t("explorer.copy_path"), "", true).clicked() {
        ui.ctx().copy_text(project_path(root, path));
    }
    if theme::menu_action(ui, icon::COPY, t("explorer.copy_absolute_path"), "", true).clicked() {
        ui.ctx().copy_text(path.display().to_string());
    }
}

fn file_menu(ui: &mut egui::Ui, root: &Path, path: &Path, actions: &mut Vec<Action>, shortcuts: &mut Shortcuts) {
    let preview = super::assets::kind(path).is_some();
    let scene = crate::scene::document::is_scene_file(path);
    if (is_text_file(path) || preview || scene) && theme::menu_action(ui, icon::FILE, t("explorer.open"), "", true).clicked() {
        shortcuts.remember(path);
        actions.push(Action::OpenFile(path.to_path_buf()));
    }
    if let Some(game) = crate::scene::hierarchy::prefab_game_path(root, path)
        && theme::menu_action(ui, icon::PREFAB, t("asset_browser.place"), "", true).clicked()
    {
        actions.push(Action::ScenePrefab(game));
    }
    shortcuts.pin_button(ui, path);
    if theme::menu_action(ui, icon::FRAME, t("asset_browser.locate"), "", true).clicked() {
        actions.push(Action::Locate(path.to_path_buf()));
    }
    if (scene || super::tilemap::is_map(path) || super::file_view::has_view(path) || (preview && is_text_file(path)))
        && theme::menu_action(ui, icon::CODE, t("asset.open_text"), "", true).clicked()
    {
        shortcuts.remember(path);
        actions.push(Action::OpenText(path.to_path_buf()));
    }
    if theme::menu_action(ui, icon::EXTERNAL, t("explorer.open_external"), "", true).clicked() {
        actions.push(Action::OpenExternal(path.to_path_buf()));
    }
    if theme::menu_action(ui, icon::FOLDER_OPEN, t("explorer.reveal"), "", true).clicked() {
        actions.push(Action::Reveal(path.to_path_buf()));
    }
    copy_paths(ui, root, path);
    if theme::menu_action(ui, icon::HIERARCHY, t("explorer.show_users"), "", true).clicked() {
        actions.push(Action::SelectUsers(path.to_path_buf()));
    }
    ui.separator();
    if theme::menu_action(ui, icon::TEXT_T, t("explorer.rename"), &Cmd::FilesRename.keys(), true).clicked() {
        actions.push(Action::Rename(path.to_path_buf()));
    }
    if theme::menu_action(ui, icon::TRASH, t("explorer.delete"), &Cmd::FilesDelete.keys(), true).clicked() {
        actions.push(Action::Delete(path.to_path_buf()));
    }
}

fn tree_rows<'a>(nodes: &'a [Node], expanded: &HashSet<PathBuf>, directories_only: bool) -> Vec<(&'a Node, usize)> {
    let mut rows = Vec::new();
    // Every directory is sorted ahead of its files by scan_dir. Skip whole file runs in the folder pane.
    let visible = |siblings: &'a [Node]| {
        if directories_only { &siblings[..siblings.partition_point(|node| node.dir)] } else { siblings }
    };
    let mut pending: Vec<_> = visible(nodes).iter().rev().map(|node| (node, 0)).collect();
    while let Some((node, depth)) = pending.pop() {
        rows.push((node, depth));
        if node.dir && expanded.contains(&node.path) {
            pending.extend(visible(&node.children).iter().rev().map(|child| (child, depth + 1)));
        }
    }
    rows
}

fn grid_items<'a>(nodes: &'a [Node], root: &Path, directory: &Path) -> &'a [Node] {
    let Ok(relative) = directory.strip_prefix(root) else { return &[] };
    let mut children = nodes;
    for component in relative.components() {
        let folders = &children[..children.partition_point(|node| node.dir)];
        let Some(node) = folders.iter().find(|node| node.path.file_name() == Some(component.as_os_str())) else {
            return &[];
        };
        children = &node.children;
    }
    children
}

fn indexed<'a>(nodes: &'a [Node], root: &Path, path: &Path) -> Option<&'a Node> {
    // Match scan_dir's two sorted runs. Restoring dozens of favorites must not
    // search the same 10,000-file folder linearly for each one after every save.
    let siblings = grid_items(nodes, root, path.parent()?);
    let (dirs, files) = siblings.split_at(siblings.partition_point(|node| node.dir));
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    for run in [files, dirs] {
        if let Ok(i) = run.binary_search_by(|node| node.name.to_lowercase().cmp(&name).then_with(|| node.path.as_path().cmp(path))) {
            return Some(&run[i]);
        }
    }
    None
}

fn scan_dir(dir: &Path, show_hidden: bool, dimmed: bool, depth: usize, first_issue: &mut Option<String>) -> Vec<Node> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            first_issue.get_or_insert_with(|| format!("{}: {error}", dir.display()));
            return Vec::new();
        }
    };
    let mut out: Vec<Node> = Vec::new();
    for entry in entries {
        let e = match entry {
            Ok(e) => e,
            Err(error) => {
                first_issue.get_or_insert_with(|| format!("{}: {error}", dir.display()));
                continue;
            }
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if ALWAYS_HIDDEN.contains(&name.as_str()) || engine::file_tx::is_guard_name(&name) || (!show_hidden && name.starts_with('.')) {
            continue;
        }
        let path = e.path();
        let is_dir = match e.file_type() {
            Ok(kind) if kind.is_symlink() => continue,
            Ok(kind) => kind.is_dir(),
            Err(error) => {
                first_issue.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        let dim = dimmed || (is_dir && GENERATED.contains(&name.as_str()));
        let mut children = Vec::new();
        if is_dir {
            if depth < MAX_DIRECTORY_DEPTH {
                children = scan_dir(&path, show_hidden, dim, depth + 1, first_issue);
            } else {
                first_issue.get_or_insert_with(|| {
                    tf("explorer.index_depth", &[("path", &path.display().to_string()), ("limit", &MAX_DIRECTORY_DEPTH.to_string())])
                });
            }
        }
        out.push(Node { name, path, dir: is_dir, dimmed: dim, children });
    }
    out.sort_by_cached_key(|node| (!node.dir, node.name.to_lowercase(), node.path.clone()));
    out
}

/// Files the code editor opens (everything else opens in the OS program).
pub fn is_text_file(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    matches!(
        ext.as_str(),
        "luau"
            | "lua"
            | "wgsl"
            | "toml"
            | "md"
            | "txt"
            | "json"
            | "tmj"
            | "tsj"
            | "gltf"
            | "csv"
            | "ini"
            | "cfg"
            | "glsl"
            | "luaurc"
            | "gitignore"
            | "scene"
            | "prefab"
            | "blocks"
            | ""
    ) || path.file_name().is_some_and(|n| n == ".luaurc" || n == ".gitignore")
}

fn file_icon(node: &Node, open: bool) -> (&'static str, Color32) {
    if node.dir {
        return (if open { icon::FOLDER_OPEN } else { icon::FOLDER }, FOLDER_COLOR);
    }
    path_icon(&node.path)
}

const FOLDER_COLOR: Color32 = Color32::from_rgb(0xe0, 0xb0, 0x52);

/// The icon and its color for a file, by extension (also used by the command palette).
pub fn path_icon(path: &Path) -> (&'static str, Color32) {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if super::interface::is_interface(path) {
        return (icon::LAYOUT, theme::ACCENT);
    }
    if super::data_table::is_data(path) {
        return (icon::TABLE, theme::ACCENT);
    }
    if super::shader_graph::is_graph(path) {
        return (icon::SHADER, Color32::from_rgb(0xc6, 0x7a, 0xf0));
    }
    if crate::extensions::is_extension(path) {
        return (icon::COMPONENT, theme::ACCENT);
    }
    match ext.as_str() {
        "luau" | "lua" => (icon::SCRIPT, Color32::from_rgb(0x5a, 0xa6, 0xf5)),
        "scene" => (icon::SCENE, theme::ACCENT),
        "tmj" | "tsj" => (icon::GRID, theme::ACCENT),
        "blocks" => (icon::CUBE, theme::ACCENT),
        "prefab" => (icon::PREFAB, Color32::from_rgb(0x4a, 0xc8, 0xc8)),
        "wgsl" | "glsl" => (icon::SHADER, Color32::from_rgb(0xc6, 0x7a, 0xf0)),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "hdr" | "exr" | "cube" | "ktx2" | "webp" | "tga" => {
            (icon::IMAGE, Color32::from_rgb(0x5f, 0xc8, 0x7a))
        }
        "wav" | "ogg" | "mp3" | "flac" => (icon::SOUND, Color32::from_rgb(0xe8, 0x8a, 0x4a)),
        "gltf" | "glb" | "fbx" | "blend" | "obj" => (icon::MODEL, Color32::from_rgb(0x4a, 0xc0, 0xc0)),
        "toml" | "json" => (icon::SETTINGS, theme::TEXT_DIM),
        "md" | "txt" => (icon::FILE_TEXT, theme::TEXT_DIM),
        _ => (icon::FILE, theme::TEXT_DIM),
    }
}

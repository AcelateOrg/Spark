//! The scene editor: a `.scene` / `.prefab` file open as a document, edited through commands with undo.
//!
//! - [`document`] - the document: a headless world, the history, the selection, file I/O (no egui, fully tested)
//! - [`gizmo`] - move / rotate / scale handles as plain math: hit testing and drags (no egui, fully tested)
//! - [`live`] - the JSON form of applied commands for a running game (devtools protocol 4)
//! - [`hierarchy`], [`inspector`], [`view`] - the three panels (egui)
//!
//! Panels change the document directly (every change is a command with undo) and report everything else as
//! [`SceneEvent`]s, which the workspace handles after drawing.

pub mod document;
pub mod gizmo;
pub mod hierarchy;
pub mod inspector;
pub mod live;
mod prefab_history;
pub mod view;

use std::path::PathBuf;

use engine::NodeId;

pub(crate) fn set_finish_edit(ctx: &eframe::egui::Context, finish: bool) {
    ctx.data_mut(|d| d.insert_temp(eframe::egui::Id::new("finish-scene-input"), finish));
}
fn finish_edit(ui: &eframe::egui::Ui) -> bool {
    ui.data(|d| d.get_temp::<bool>(eframe::egui::Id::new("finish-scene-input")).unwrap_or_default())
}

/// What a scene panel asks the workspace to do.
#[derive(Clone, Debug, PartialEq)]
pub enum SceneEvent {
    /// Keep save conflict handling and notifications in the workspace.
    SaveScene,
    SculptTerrain(Box<inspector::TerrainTarget>),
    MaterialWorkbench,
    AnimationTimeline,
    /// Reveal the inline rename field when Hierarchy shares the Project drawer.
    ShowHierarchy,
    /// Show an error toast (a command was rejected, a file could not be read).
    Error(String),
    /// Show an info toast.
    Info(String),
    /// Move the scene view's camera to look at this node.
    Focus(NodeId),
    /// Select this node and look at it.
    Reveal(NodeId),
    /// Show a file in the Project panel.
    Locate(PathBuf),
    /// Open a project file in the editor (a script of a node, a prefab).
    OpenFile(PathBuf),
    /// Run an editor command (a button inside a panel for something the workspace does).
    Command(crate::keys::Cmd),
    /// The nodes already have another script: ask before replacing it.
    ReplaceScript(Vec<NodeId>, String),
    /// Ask the workspace for a path, then save this node as a prefab.
    MakePrefab(NodeId),
}

/// Drag-and-drop payload: the project file or folder under the pointer (absolute path) and everything dragged with it.
/// Panels accept it with `Response::dnd_release_payload::<AssetDrag>()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetDrag(pub PathBuf, pub Vec<PathBuf>);

/// Both the tree and Inspector go to the project's script tab. Keep the
/// project's spelling as its document key; resolve links only for the check.
pub fn open_script(root: &std::path::Path, relative: &str) -> SceneEvent {
    let path = engine::vfs::jail(root, relative).ok().filter(|path| {
        path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("luau") || ext.eq_ignore_ascii_case("lua"))
            && path.is_file()
            && root.canonicalize().is_ok_and(|base| path.canonicalize().is_ok_and(|actual| actual.starts_with(base)))
    });
    match path {
        Some(path) => SceneEvent::OpenFile(path),
        None => SceneEvent::Error(crate::i18n::tf("hierarchy.missing_script", &[("path", &relative)])),
    }
}

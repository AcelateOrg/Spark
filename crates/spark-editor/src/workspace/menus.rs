//! Menus built from the command registry: the label, the icon, the current key and the reason a command is off come
//! from one place.

use eframe::egui;

use super::{Action, Workspace};
use crate::keys::Cmd;
use crate::theme::{self, icon};

/// Submenus of the Edit menu.
pub(super) const GROUPS: &[(&str, &str, &[Cmd])] = &[
    (
        icon::COPY,
        "menus.objects",
        &[Cmd::Cut, Cmd::Copy, Cmd::Paste, Cmd::Duplicate, Cmd::Rename, Cmd::Delete, Cmd::SelectAll, Cmd::Group, Cmd::Ungroup],
    ),
    (icon::MOVE, "menus.place", &[Cmd::DropFloor, Cmd::DropSurface, Cmd::AlignNormal, Cmd::DropGroup]),
    (
        icon::CAMERA,
        "menus.camera",
        &[
            Cmd::Frame,
            Cmd::Follow,
            Cmd::AlignCamera,
            Cmd::AlignView,
            Cmd::CreateCamera,
            Cmd::ActivateCamera,
            Cmd::LookThrough,
            Cmd::LockCamera,
            Cmd::ExitCamera,
            Cmd::CameraPreview,
            Cmd::CameraBounds,
            Cmd::Bookmarks,
        ],
    ),
    (
        icon::EYE,
        "menus.visibility",
        &[
            Cmd::Isolate,
            Cmd::IsolateAdd,
            Cmd::IsolateRemove,
            Cmd::HideSelected,
            Cmd::HideOthers,
            Cmd::ShowAll,
            Cmd::LockSelected,
            Cmd::LockChildren,
            Cmd::UnlockSelected,
            Cmd::UnlockAll,
        ],
    ),
];

pub(crate) fn glyph(cmd: Cmd) -> &'static str {
    use Cmd as C;
    match cmd {
        C::NewScene | C::ShowScene => icon::SCENE,
        C::Open | C::Project => icon::FOLDER_OPEN,
        C::Save | C::SaveAs | C::SaveAll => icon::SAVE,
        C::Palette | C::QuickOpen | C::ProjectSearch => icon::SEARCH,
        C::Insert | C::CreateCamera => icon::PLUS,
        C::Assistant => icon::ASSISTANT,
        C::Settings => icon::SETTINGS,
        C::Keyboard => icon::KEYBOARD,
        C::Undo | C::ReopenTab | C::History => icon::UNDO,
        C::Redo => icon::REDO,
        C::Copy | C::Duplicate | C::FilesCopy | C::FilesDuplicate | C::FilesPath => icon::COPY,
        C::Cut | C::FilesCut => icon::BROOM_NEW,
        C::Paste | C::FilesPaste => icon::IMPORT,
        C::SelectAll | C::ToolSelect => icon::SELECT,
        C::Rename | C::FilesRename => icon::TEXT_T,
        C::Delete | C::FilesDelete => icon::TRASH,
        C::Group | C::Ungroup => icon::HIERARCHY,
        C::ToolMove | C::DropFloor | C::DropSurface | C::DropGroup | C::AlignNormal => icon::MOVE,
        C::ToolRotate => icon::ROTATE,
        C::ToolScale => icon::SCALE,
        C::ToolSolids => icon::MODEL,
        C::ToggleAxes => icon::WORLD,
        C::TogglePivot | C::ToggleGizmo | C::Isolate | C::IsolateAdd | C::IsolateRemove => icon::LOCAL,
        C::ToggleSnap => icon::SNAP,
        C::ToggleGrid => icon::GRID,
        C::Frame | C::Follow | C::AlignView | C::Maximize => icon::FRAME,
        C::AlignCamera | C::ActivateCamera | C::LookThrough | C::ExitCamera | C::CameraPreview | C::CameraBounds => icon::CAMERA,
        C::LockCamera | C::LockSelected | C::LockChildren => icon::LOCK,
        C::UnlockSelected | C::UnlockAll => icon::LOCK_OPEN,
        C::Projection | C::ViewFront | C::ViewSide | C::ViewTop => icon::CUBE,
        C::SaveBookmark | C::Bookmarks => icon::MARKER,
        C::HideSelected | C::HideOthers => icon::EYE_SLASH,
        C::ShowAll | C::ToggleIcons | C::CleanView => icon::EYE,
        C::NextTab | C::Forward => icon::ARROW_RIGHT,
        C::PreviousTab | C::Back => icon::ARROW_LEFT,
        C::CloseTab => icon::CLOSE,
        C::Drawer => icon::LAYOUT,
        C::ShowGame => icon::VIEWPORT,
        C::ShowCode => icon::CODE,
        C::Play => icon::RUN,
        C::Stop => icon::STOP,
        C::Restart => icon::RESTART,
        C::Pause => icon::PAUSE,
        C::Step => icon::STEP,
        C::ToggleBreakpoint | C::Debugger => icon::BREAKPOINT,
        C::Git => icon::GIT,
        C::Collab => icon::PEOPLE,
        C::DebugPause => icon::PAUSE,
        C::DebugContinue | C::RunToCursor => icon::RUN,
        C::StepOver => icon::STEP_OVER,
        C::StepInto => icon::STEP_INTO,
        C::StepOut => icon::STEP_OUT,
        C::FirstFrame => icon::FIRST_FRAME,
        C::Reload => icon::RELOAD,
        C::Check => icon::CHECK,
        C::FilesFolder => icon::FOLDER_PLUS,
    }
}

/// One command as a menu line. A line that is off says why on hover.
pub(super) fn entry(ui: &mut egui::Ui, workspace: &Workspace, cmd: Cmd, actions: &mut Vec<Action>) {
    let reason = workspace.can_run(cmd).err();
    let on = workspace.scene_view.state(cmd).unwrap_or(false);
    let glyph = if on { icon::CHECK_MARK } else { glyph(cmd) };
    let mut response = theme::menu_action(ui, glyph, cmd.label(), &cmd.keys(), reason.is_none());
    if let Some(reason) = reason {
        response = response.on_disabled_hover_text(reason);
    }
    if response.clicked() {
        actions.push(Action::Cmd(cmd));
        ui.close();
    }
}

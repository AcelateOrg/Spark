//! What the Project list does with files: its clipboard, drags out of it and into its folders, and the way back through
//! visited folders. Nothing here touches the disk, the workspace asks and does it.
use super::{Action, Explorer, Node, Path, PathBuf, egui, file_icon, icon, project_path, t, tf, theme};
use crate::dnd::{self, Verb};
use crate::keys::Cmd;
use crate::scene::AssetDrag;
use crate::scene::hierarchy::NodeDrag;

/// Files copied or cut in the list.
#[derive(Default)]
pub(super) struct Held {
    pub files: Vec<PathBuf>,
    pub cut: bool,
}

/// Why a drop into this folder would do nothing.
fn refusal(root: &Path, drag: &AssetDrag, dir: &Path, copy: bool) -> Option<&'static str> {
    let files = if drag.1.is_empty() { std::slice::from_ref(&drag.0) } else { &drag.1 };
    if files.iter().any(|p| dir.starts_with(p)) {
        return Some(t("transfer.into_itself"));
    }
    if !dir.starts_with(root) {
        return Some(t("intake.destination"));
    }
    (!copy && files.iter().all(|p| p.parent() == Some(dir))).then(|| t("transfer.already_here"))
}

/// Takes files and scene nodes dropped on a folder. `true` while something it could take is over it.
pub(super) fn drop_into(root: &Path, response: &egui::Response, dir: &Path, actions: &mut Vec<Action>) -> bool {
    let ctx = &response.ctx;
    let folder = format!("/{}", project_path(root, dir));
    if let Some(drag) = response.dnd_hover_payload::<AssetDrag>() {
        let copy = ctx.input(|i| i.modifiers.command);
        let refused = refusal(root, &drag, dir, copy);
        match refused {
            Some(reason) => dnd::hint(ctx, Verb::No, reason),
            None => dnd::hint(ctx, if copy { Verb::Copy } else { Verb::Move }, tf("transfer.to", &[("folder", &folder)])),
        }
        if response.dnd_release_payload::<AssetDrag>().is_some() && refused.is_none() {
            let files = if drag.1.is_empty() { vec![drag.0.clone()] } else { drag.1.clone() };
            actions.push(Action::Transfer(files, dir.to_path_buf(), copy));
        }
        return refused.is_none();
    }
    if let Some(drag) = response.dnd_hover_payload::<NodeDrag>() {
        let [id] = drag.ids.as_slice() else {
            dnd::hint(ctx, Verb::No, t("drop.one_prefab"));
            return false;
        };
        dnd::hint(ctx, Verb::Create, tf("drop.prefab_in", &[("folder", &folder)]));
        if response.dnd_release_payload::<NodeDrag>().is_some() {
            actions.push(Action::PrefabInto(id.clone(), dir.to_path_buf()));
        }
        return true;
    }
    false
}

impl Explorer {
    /// The file list has the keyboard: copy, rename and delete mean files.
    pub(in crate::workspace) fn owns_keyboard(&self, ctx: &egui::Context) -> bool {
        self.focus_id.is_some_and(|id| ctx.memory(|m| m.has_focus(id))) && !ctx.text_edit_focused()
    }

    /// Everything selected, in a steady order; the active file when nothing is.
    pub(super) fn chosen(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self.selection.iter().filter(|p| **p != self.root).cloned().collect();
        if out.is_empty() {
            out.extend(self.selected.iter().filter(|p| **p != self.root).cloned());
        }
        out.sort();
        out
    }

    pub(super) fn start_drag(&mut self, ctx: &egui::Context, node: &Node) {
        if !self.selection.contains(&node.path) {
            self.select_only(Some(&node.path));
        }
        let files = self.chosen();
        let (icon, color) = file_icon(node, false);
        let item = dnd::Item { icon, color, label: node.name.clone(), count: files.len().max(1) };
        dnd::begin(ctx, AssetDrag(node.path.clone(), files), item);
    }

    pub(in crate::workspace) fn command(&mut self, cmd: Cmd, actions: &mut Vec<Action>) {
        let files = self.chosen();
        match cmd {
            Cmd::FilesCopy | Cmd::FilesCut if !files.is_empty() => {
                self.held = Held { files, cut: cmd == Cmd::FilesCut };
            }
            Cmd::FilesPaste => {
                let held = std::mem::take(&mut self.held);
                if held.files.is_empty() {
                    actions.push(Action::Toast(false, t("why.clipboard_empty").into()));
                    return;
                }
                // Into the folder on screen, not into a folder that happens to be selected in it.
                let dir = if self.grid_mode { self.current_dir.clone() } else { self.target_dir() };
                if !held.cut {
                    self.held = Held { files: held.files.clone(), cut: false };
                }
                actions.push(Action::Transfer(held.files, dir, !held.cut));
            }
            Cmd::FilesDuplicate => {
                if let Some(dir) = files.first().and_then(|p| p.parent()) {
                    let dir = dir.to_path_buf();
                    actions.push(Action::Transfer(files, dir, true));
                }
            }
            Cmd::FilesRename => {
                if let [path] = files.as_slice() {
                    actions.push(Action::Rename(path.clone()));
                }
            }
            Cmd::FilesDelete => match files.as_slice() {
                [] => {}
                [path] => actions.push(Action::Delete(path.clone())),
                _ => actions.push(Action::DeleteFiles(files)),
            },
            Cmd::FilesFolder => actions.push(Action::NewFolder(self.target_dir())),
            _ => {}
        }
    }

    /// Cut files look faded until they are pasted.
    pub(super) fn fading(&self, path: &Path) -> bool {
        self.held.cut && self.held.files.iter().any(|p| path.starts_with(p))
    }

    /// Back and forward through the folders that were open.
    pub(super) fn travel(&mut self, forward: bool) {
        let (from, to) = if forward { (&mut self.ahead, &mut self.behind) } else { (&mut self.behind, &mut self.ahead) };
        if let Some(dir) = from.pop() {
            to.push(self.current_dir.clone());
            let (behind, ahead) = (std::mem::take(&mut self.behind), std::mem::take(&mut self.ahead));
            self.navigate(dir);
            (self.behind, self.ahead) = (behind, ahead);
        }
    }

    /// Commands of the selection, for the context menu.
    pub(super) fn selection_menu(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        for (glyph, cmd) in [
            (icon::BROOM_NEW, Cmd::FilesCut),
            (icon::COPY, Cmd::FilesCopy),
            (icon::COPY, Cmd::FilesDuplicate),
            (icon::IMPORT, Cmd::FilesPaste),
        ] {
            let enabled = cmd != Cmd::FilesPaste || !self.held.files.is_empty();
            if theme::menu_action(ui, glyph, cmd.label(), &cmd.keys(), enabled).on_disabled_hover_text(t("why.clipboard_empty")).clicked() {
                actions.push(Action::Cmd(cmd));
                ui.close();
            }
        }
    }
}

//! Keyboard navigation and scroll restoration share the same virtual rows as the pointer.
use super::{Action, Explorer, Node, Path, PathBuf, Search, egui, is_text_file, t};
use crate::keys::{self, Cmd};
use crate::workspace::assets;
use egui::{Id, Key, Modifiers};

/// A filtered view never clones every matched path. The file watcher can replace a complete index between frames.
pub(super) enum Files<'a> {
    Cards(&'a [Node]),
    Tree(Vec<(&'a Node, usize)>),
    Results(&'a Search, &'a [Node]),
}

impl<'a> Files<'a> {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Cards(nodes) => nodes.len(),
            Self::Tree(rows) => rows.len(),
            Self::Results(search, _) => search.hits.len(),
        }
    }

    pub(super) fn at(&self, index: usize) -> (&'a Node, usize) {
        match self {
            Self::Cards(nodes) => (&nodes[index], 0),
            Self::Tree(rows) => rows[index],
            Self::Results(search, nodes) => (search.result(nodes, index), 0),
        }
    }

    pub(super) fn index(&self, path: &Path) -> Option<usize> {
        (0..self.len()).find(|&index| self.at(index).0.path == path)
    }
}

pub(super) struct ScrollAnchor {
    pub id: Id,
    pub cols: usize,
    pub stride: f32,
    pub offset: f32,
    pub height: f32,
}

impl ScrollAnchor {
    fn visible_index(&self, files: &Files<'_>, path: &Path) -> Option<usize> {
        // Only inspect the old visible rows. An intentional scroll away from the
        // selected file must not snap back, even in a 10,000-asset directory.
        let first = (self.offset / self.stride).floor() as usize * self.cols;
        let end = ((self.offset + self.height) / self.stride).ceil() as usize * self.cols;
        (first..end.min(files.len())).find(|&index| files.at(index).0.path == path)
    }

    /// Preserve the first visible file when a resize reflows the cards into a different number of columns.
    fn remap(&self, cols: usize, stride: f32) -> f32 {
        let row = self.offset / self.stride;
        let first = row.floor() as usize * self.cols;
        ((first / cols) as f32 + row.fract()) * stride
    }
}

impl Explorer {
    pub(super) fn navigate(&mut self, dir: PathBuf) {
        if !dir.starts_with(&self.root) {
            return;
        }
        if dir != self.current_dir {
            self.behind.push(self.current_dir.clone());
            self.ahead.clear();
            if self.behind.len() > 50 {
                self.behind.remove(0);
            }
        }
        self.filter.clear();
        self.reveal(&dir);
        self.expanded.insert(dir.clone());
        self.folder_anchor = Some(dir.clone());
        self.current_dir = dir;
        // reveal already selected the directory in tree mode.
        if self.grid_mode || self.current_dir == self.root {
            self.select_only(None);
        }
        self.scroll_to = self.selected.clone();
        self.focus_files = true;
    }

    pub(super) fn up(&mut self) {
        if self.current_dir != self.root {
            let from = self.current_dir.clone();
            if let Some(parent) = from.parent() {
                self.navigate(parent.to_path_buf());
                self.scroll_to = Some(from.clone());
                self.select_only(Some(&from));
            }
        }
    }

    pub(super) fn switch_view(&mut self) {
        self.grid_mode = !self.grid_mode;
        if !self.filter.is_empty() {
            return;
        }
        if let Some(path) = self.selected.clone() {
            if self.grid_mode && self.current_dir == path {
                // In the tree a selected folder *is* the current directory. Locating
                // that folder as if it were a file would silently go up one level.
                self.navigate(path);
            } else if self.grid_mode {
                self.locate(&path);
            } else {
                self.reveal(&path);
                self.scroll_to = Some(path);
            }
        } else if !self.grid_mode && self.current_dir != self.root {
            self.reveal(&self.current_dir.clone());
            self.scroll_to = Some(self.current_dir.clone());
        }
        self.focus_files = true;
    }

    pub(super) fn activate(&mut self, node: &Node, actions: &mut Vec<Action>) {
        self.select_only(Some(&node.path));
        self.focus_files = true;
        if node.dir {
            if self.grid_mode || !self.filter.is_empty() {
                self.navigate(node.path.clone());
            } else {
                if !self.expanded.remove(&node.path) {
                    self.expanded.insert(node.path.clone());
                }
                self.current_dir = node.path.clone();
            }
        } else if is_text_file(&node.path) || assets::kind(&node.path).is_some() || crate::scene::document::is_scene_file(&node.path) {
            self.shortcuts.remember(&node.path);
            actions.push(Action::OpenFile(node.path.clone()));
        } else {
            // Merely browsing a project must not execute a binary through its OS file association.
            actions.push(Action::Toast(false, t("asset_browser.open_explicit").to_owned()));
        }
    }

    pub(super) fn files_focused(ui: &egui::Ui, focus: Id) -> bool {
        ui.is_enabled() && ui.memory(|m| m.has_focus(focus)) && !ui.ctx().text_edit_focused() && !egui::Popup::is_any_open(ui.ctx())
    }

    pub(super) fn key_navigation(&mut self, ui: &mut egui::Ui, focus: Id, files: &Files<'_>, cols: usize, actions: &mut Vec<Action>) {
        if !Self::files_focused(ui, focus) {
            return;
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(focus, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() })
        });
        for cmd in [
            Cmd::FilesCopy,
            Cmd::FilesCut,
            Cmd::FilesPaste,
            Cmd::FilesDuplicate,
            Cmd::FilesRename,
            Cmd::FilesDelete,
            Cmd::FilesFolder,
            Cmd::FilesPath,
        ] {
            if ui.input_mut(|i| keys::pressed(i, cmd)) {
                // The paths also go to the system clipboard, for a script or another program.
                if matches!(cmd, Cmd::FilesCopy | Cmd::FilesPath) {
                    self.copy_selection(ui.ctx(), files, false);
                }
                self.command(cmd, actions);
                return;
            }
        }
        for (cmd, forward) in [(Cmd::Back, false), (Cmd::Forward, true)] {
            if ui.input_mut(|i| keys::pressed(i, cmd)) {
                self.travel(forward);
                return;
            }
        }
        let extend = ui.input(|input| input.modifiers.shift);
        let key = ui.input_mut(|input| {
            if !extend && input.consume_key(Modifiers::COMMAND, Key::A) {
                return Some(Key::A);
            }
            if input.consume_key(Modifiers::ALT, Key::ArrowUp) {
                return Some(Key::Backspace);
            }
            let movement = if extend { Modifiers::SHIFT } else { Modifiers::NONE };
            [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End]
                .into_iter()
                .find(|&k| input.consume_key(movement, k))
                .or_else(|| [Key::Backspace, Key::Enter, Key::Escape].into_iter().find(|&k| input.consume_key(Modifiers::NONE, k)))
        });
        let Some(key) = key else { return };
        match key {
            Key::A => {
                self.select_all(files);
                return;
            }
            Key::Backspace if self.filter.trim().is_empty() => {
                self.up();
                return;
            }
            Key::Escape | Key::Backspace => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                } else {
                    ui.memory_mut(|m| m.surrender_focus(focus));
                }
                return;
            }
            _ if files.len() == 0 => return,
            _ => {}
        }
        let current = self.selected.as_deref().and_then(|path| files.index(path));
        let index = current.unwrap_or(0);
        let (node, _) = files.at(index);
        let last = files.len() - 1;
        let next = match key {
            Key::Enter if current.is_some() && self.selection.len() == 1 => {
                self.activate(node, actions);
                return;
            }
            Key::Enter => return,
            Key::Home => 0,
            Key::End => last,
            _ if current.is_none() => 0,
            Key::ArrowDown => (index + cols).min(last),
            Key::ArrowUp => index.saturating_sub(cols),
            Key::ArrowRight if matches!(files, Files::Tree(_)) && node.dir => {
                if self.expanded.insert(node.path.clone()) || node.children.is_empty() {
                    return;
                }
                (index + 1).min(last)
            }
            Key::ArrowLeft if matches!(files, Files::Tree(_)) => {
                if node.dir && self.expanded.remove(&node.path) {
                    return;
                }
                node.path.parent().and_then(|p| files.index(p)).unwrap_or(index)
            }
            Key::ArrowRight => (index + 1).min(last),
            Key::ArrowLeft => index.saturating_sub(1),
            _ => return,
        };
        self.select_index(files, next, if extend { Modifiers::SHIFT } else { Modifiers::NONE });
        let (next, _) = files.at(next);
        let path = &next.path;
        if matches!(files, Files::Tree(_)) {
            self.current_dir = if next.dir { path.clone() } else { path.parent().unwrap_or(&self.root).to_path_buf() };
        }
        self.scroll_to = Some(path.clone());
    }

    pub(super) fn scroll_offset(&mut self, files: &Files<'_>, id: Id, cols: usize, stride: f32, height: f32) -> Option<f32> {
        let previous = self.scroll_anchor.as_ref().filter(|a| a.id == id);
        let remap = previous.filter(|a| a.cols != cols || a.stride != stride).map(|a| a.remap(cols, stride));
        let reveal = self.scroll_to.as_deref().and_then(|p| files.index(p)).or_else(|| {
            let previous = previous.filter(|a| a.height > height + 0.5 || remap.is_some())?;
            previous.visible_index(files, self.selected.as_deref()?)
        });
        // A pending scan may move a new or renamed file again. Keep its anchor until the fresh index arrives.
        if self.pending_scan.is_none() && !self.needs_scan {
            self.scroll_to = None;
        }
        if let Some(index) = reveal {
            let top = (index / cols) as f32 * stride;
            let offset = remap.or_else(|| previous.map(|a| a.offset)).unwrap_or(0.0);
            let visible = previous.map_or(height, |a| a.height.min(height));
            if top < offset || top + stride > offset + visible {
                return Some(top);
            }
            return Some(offset);
        }
        remap
    }
}

//! Selection belongs to the filtered, expanded view, not to the subset materialized
//! by show_rows. Only file paths outlive a worker snapshot.
use super::navigation::Files;
use super::{Action, Explorer, HashSet, Node, Path, PathBuf, dir_menu, egui, file_menu, project_path, t, tf};
use crate::keys::Cmd;
use egui::{Id, Modifiers, Pos2, Rect, Response};

#[derive(Clone)]
struct Menu {
    pos: Pos2,
    item: Option<PathBuf>,
}

struct Marquee {
    origin: Pos2,
    base: HashSet<PathBuf>,
    toggle: bool,
}

impl Explorer {
    pub(super) fn select_only(&mut self, path: Option<&Path>) {
        self.selection.clear();
        self.selected = path.map(Path::to_owned);
        self.selection_anchor.clone_from(&self.selected);
        if let Some(path) = path {
            self.selection.insert(path.to_owned());
        }
    }

    fn repair_selection(&mut self, files: &Files<'_>) {
        if self.selection.is_empty() {
            self.select_only(None);
            return;
        }
        if self.selected.as_ref().is_none_or(|path| !self.selection.contains(path)) {
            self.selected = (0..files.len()).map(|i| &files.at(i).0.path).find(|path| self.selection.contains(*path)).cloned();
        }
        if self.selection_anchor.as_ref().is_none_or(|path| !self.selection.contains(path)) {
            self.selection_anchor.clone_from(&self.selected);
        }
    }

    pub(super) fn sync_selection(&mut self, files: &Files<'_>, view: Id) {
        if self.selection_view.replace(view) == Some(view) || self.selection.is_empty() {
            return;
        }
        if self.selection.len() == 1 {
            if self.pending_scan.is_none()
                && !self.needs_scan
                && self.scan_issue.is_none()
                && self.selected.as_deref().is_some_and(|p| files.index(p).is_none())
            {
                self.select_only(None);
            }
            return;
        }
        // Never run one linear lookup per selected item after Ctrl+A and a watcher refresh.
        let visible: HashSet<_> = (0..files.len()).map(|i| &files.at(i).0.path).collect();
        self.selection.retain(|p| visible.contains(p));
        self.repair_selection(files);
    }

    pub(super) fn select_index(&mut self, files: &Files<'_>, index: usize, modifiers: Modifiers) {
        let path = &files.at(index).0.path;
        if modifiers.shift {
            let start = self.selection_anchor.as_deref().and_then(|p| files.index(p)).unwrap_or(index);
            if !modifiers.command {
                self.selection.clear();
            }
            self.selection.extend((index.min(start)..=index.max(start)).map(|i| files.at(i).0.path.clone()));
            self.selection_anchor = Some(files.at(start).0.path.clone());
            self.selected = Some(path.clone());
        } else if modifiers.command {
            if self.selection.remove(path) {
                self.repair_selection(files);
            } else {
                self.selection.insert(path.clone());
                self.selected = Some(path.clone());
                self.selection_anchor.clone_from(&self.selected);
            }
        } else {
            self.select_only(Some(path));
        }
    }

    pub(super) fn select_all(&mut self, files: &Files<'_>) {
        self.selection = (0..files.len()).map(|i| files.at(i).0.path.clone()).collect();
        self.repair_selection(files);
    }

    pub(super) fn copy_selection(&self, ctx: &egui::Context, files: &Files<'_>, absolute: bool) {
        let paths = (0..files.len())
            .map(|i| &files.at(i).0.path)
            .filter(|path| self.selection.contains(*path))
            .map(|path| if absolute { path.display().to_string() } else { project_path(&self.root, path) })
            .collect::<Vec<_>>();
        if !paths.is_empty() {
            ctx.copy_text(paths.join("\n"));
        }
    }

    /// The blank canvas sits behind all rows. Asset drags retain their normal payload.
    pub(super) fn marquee(&mut self, blank: &Response, files: &Files<'_>, bounds: Rect, grid: Grid) {
        let ctx = &blank.ctx;
        let id = blank.id.with("marquee");
        if blank.clicked() {
            self.select_only(None);
            self.focus_files = true;
        }
        if blank.drag_started()
            && let Some(origin) = ctx.input(|i| i.pointer.press_origin())
        {
            let modifiers = ctx.input(|i| i.modifiers);
            let base = if modifiers.command || modifiers.shift { self.selection.clone() } else { HashSet::new() };
            // Store the starting point in scroll-content coordinates, not screen coordinates.
            let state = Marquee { origin: origin - grid.origin.to_vec2(), base, toggle: modifiers.command };
            ctx.data_mut(|d| d.insert_temp(id, std::sync::Arc::new(state)));
            self.focus_files = true;
        }
        if !blank.dragged() && !blank.drag_stopped() {
            return;
        }
        let Some(state) = ctx.data(|d| d.get_temp::<std::sync::Arc<Marquee>>(id)) else { return };
        if blank.drag_stopped() {
            ctx.data_mut(|d| d.remove::<std::sync::Arc<Marquee>>(id));
        }
        let Some(to) = ctx.input(|i| i.pointer.latest_pos()) else { return };
        let area = Rect::from_two_pos(state.origin + grid.origin.to_vec2(), bounds.clamp(to));
        self.selection.clone_from(&state.base);
        let mut first = None;
        let mut last = None;
        let row = |y: f32| ((y - grid.origin.y) / grid.stride).floor() as usize;
        let start = row(area.top()) * grid.columns;
        let end = ((row(area.bottom()) + 1) * grid.columns).min(files.len());
        for i in start..end {
            if grid.rect(i).intersects(area) {
                let path = &files.at(i).0.path;
                if !state.toggle || !self.selection.remove(path) {
                    self.selection.insert(path.clone());
                    first.get_or_insert(path);
                    last = Some(path);
                }
            }
        }
        self.selected = last.cloned();
        self.selection_anchor = first.cloned();
        self.repair_selection(files);
        if blank.dragged() {
            let painter = ctx.layer_painter(blank.layer_id).with_clip_rect(bounds);
            painter.rect(area, 1., crate::theme::ACCENT.gamma_multiply(0.16), (1., crate::theme::ACCENT), egui::StrokeKind::Inside);
        }
    }

    pub(super) fn open_file_menu(&mut self, surface: &Response, pos: Pos2, node: Option<&Node>) {
        if let Some(node) = node
            && !self.selection.contains(&node.path)
        {
            self.select_only(Some(&node.path));
        }
        let id = surface.id.with("menu");
        let target = Menu { pos, item: node.map(|n| n.path.clone()) };
        surface.ctx.data_mut(|data| data.insert_temp(id, target));
        egui::Popup::open_id(&surface.ctx, id);
        self.focus_files = true;
    }

    pub(super) fn show_file_menu(&mut self, surface: &Response, files: &Files<'_>, actions: &mut Vec<Action>) {
        let id = surface.id.with("menu");
        if !egui::Popup::is_id_open(&surface.ctx, id) {
            return;
        }
        let Some(menu) = surface.ctx.data(|d| d.get_temp::<Menu>(id)) else { return };
        let item = menu.item.as_deref().and_then(|path| files.index(path)).map(|i| files.at(i).0);
        if menu.item.is_some() && item.is_none_or(|n| !self.selection.contains(&n.path)) {
            egui::Popup::close_id(&surface.ctx, id);
            return;
        }
        egui::Popup::menu(surface).id(id).at_position(menu.pos).open_memory(None).show(|ui| {
            let target = item.map_or(&self.current_dir, |n| &n.path);
            ui.set_max_width((ui.ctx().content_rect().width() - 24.).clamp(170., 360.));
            if item.is_some() && self.selection.len() > 1 {
                ui.strong(tf("asset_cards.selected", &[("n", &self.selection.len())]));
            }
            let name = project_path(&self.root, target);
            ui.add(egui::Label::new(egui::RichText::new(&name).small()).truncate()).on_hover_text(name);
            ui.separator();
            match item {
                None => {
                    self.selection_menu(ui, actions);
                    ui.separator();
                    dir_menu(ui, &self.root, &self.current_dir, actions);
                }
                Some(_) if self.selection.len() > 1 => {
                    self.selection_menu(ui, actions);
                    ui.separator();
                    self.shortcuts.pin_selection(ui, &self.selection);
                    for (absolute, label) in [(false, "explorer.copy_path"), (true, "explorer.copy_absolute_path")] {
                        if ui.button(t(label)).clicked() {
                            self.copy_selection(ui.ctx(), files, absolute);
                        }
                    }
                    ui.separator();
                    ui.add_enabled(false, egui::Button::new(t("explorer.rename"))).on_disabled_hover_text(t("asset_cards.one_only"));
                    if crate::theme::menu_action(ui, super::icon::TRASH, t("explorer.delete"), &Cmd::FilesDelete.keys(), true).clicked() {
                        actions.push(Action::Cmd(Cmd::FilesDelete));
                    }
                }
                Some(node) if node.dir => {
                    if ui.button(t("explorer.open")).clicked() {
                        self.navigate(node.path.clone());
                    }
                    self.shortcuts.pin_button(ui, &node.path);
                    self.selection_menu(ui, actions);
                    ui.separator();
                    dir_menu(ui, &self.root, &node.path, actions);
                }
                Some(node) => {
                    self.selection_menu(ui, actions);
                    ui.separator();
                    file_menu(ui, &self.root, &node.path, actions, &mut self.shortcuts);
                }
            }
        });
    }
}

pub(super) struct Grid {
    pub origin: Pos2,
    pub columns: usize,
    pub width: f32,
    pub stride: f32,
    pub gap: f32,
}

impl Grid {
    fn rect(&self, index: usize) -> Rect {
        let x = (index % self.columns) as f32 * (self.width + self.gap);
        let y = (index / self.columns) as f32 * self.stride;
        Rect::from_min_size(self.origin + egui::vec2(x, y), egui::vec2(self.width, self.stride - self.gap))
    }
}

//! The Project tab: one path bar at every height, plus a virtual, navigable folder or file view.
use super::navigation::{Files, ScrollAnchor};
use super::thumbnails::Preview;

use super::{
    Action, Align2, Color32, Explorer, FOLDER_COLOR, FontId, INDENT, Node, ROOT_DOCUMENTS, ROW, RichText, Search, Sense, create_menu,
    dir_menu, egui, file_caption, file_icon, grid_items, icon, project_path, t, tf, theme, tree_rows, vec2,
};

use super::files::drop_into;
use super::selection::Grid;
use crate::dnd;
use crate::keys::Cmd;
use crate::settings::{CardSize, FolderView};

impl CardSize {
    fn dimensions(self, height: f32) -> (f32, f32) {
        let (width, preferred) = match self {
            Self::Compact => (174., 48.),
            Self::Regular => (158., 94.),
            Self::Large => (214., 148.),
        };
        // Keep the last complete row from before the preview strip when
        // there is room to trim only thumbnail padding. Never clip captions.
        let preferred = if self == Self::Regular && height >= 164. {
            let rows = ((height + 4.) / 84.).floor();
            ((height + 4.) / rows).floor().min(preferred + 4.) - 4.
        } else {
            preferred
        };
        (width, (height - 4.).clamp(28., preferred))
    }
}

impl Explorer {
    pub fn ui(&mut self, ui: &mut egui::Ui, show_hidden: bool, actions: &mut Vec<Action>) {
        if show_hidden != self.show_hidden {
            self.show_hidden = show_hidden;
            self.invalidate();
        }
        self.scan(ui.ctx());
        self.thumbnails.begin(ui.ctx(), self.index_version);
        let bounds = ui.available_rect_before_wrap();
        let focus = ui.make_persistent_id("project-files");
        self.focus_id = Some(focus);
        let body = ui.interact(bounds, focus, Sense::focusable_noninteractive());
        if ui.rect_contains_pointer(bounds) && !egui::Popup::is_any_open(ui.ctx()) {
            for (button, forward) in [(egui::PointerButton::Extra1, false), (egui::PointerButton::Extra2, true)] {
                if ui.input(|i| i.pointer.button_pressed(button)) {
                    self.travel(forward);
                }
            }
            self.wheel_zoom(ui);
        }
        let key = self.header(ui, actions);
        let nodes = std::mem::take(&mut self.nodes);
        let mut search = std::mem::take(&mut self.search);
        let mut searching = search.update(&self.filter);
        if searching && !search.hits.is_empty() {
            let first = search.result(&nodes, 0);
            match key {
                Some(egui::Key::Enter) => {
                    self.activate(first, actions);
                    searching = !self.filter.is_empty();
                }
                Some(egui::Key::ArrowDown) => {
                    self.select_only(Some(&first.path));
                    self.scroll_to = self.selected.clone();
                }
                _ => {}
            }
        }
        if self.grid_mode && self.sidebar && ui.available_width() >= 465.0 {
            let width = (ui.available_width() * 0.21).clamp(125.0, 225.0);
            let height = ui.available_height().max(0.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                    if height > 142. {
                        theme::section_bar(ui, icon::FOLDER, t("sections.folders"));
                    }
                    self.folders(ui, &nodes, actions);
                });
                ui.separator();
                ui.vertical(|ui| self.files(ui, &nodes, searching.then_some(&mut search), focus, actions));
            });
        } else {
            self.files(ui, &nodes, searching.then_some(&mut search), focus, actions);
        }
        self.search = search;
        self.nodes = nodes;
        // Only OS file drops, and only over Project. Internal asset drags keep their scene semantics.
        if ui.is_enabled() && ui.rect_contains_pointer(bounds) && !egui::Popup::is_any_open(ui.ctx()) {
            let (hovering, files) = ui.input(|i| {
                (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>())
            });
            if !files.is_empty() {
                actions.push(Action::ImportDropped(self.target_dir(), files));
            } else if hovering {
                let area = bounds.shrink(2.0);
                ui.painter().rect_filled(area, theme::RADIUS, theme::PANEL.gamma_multiply(0.94));
                ui.painter().rect_stroke(area, theme::RADIUS, (1.5, theme::ACCENT), egui::StrokeKind::Inside);
                ui.painter().text(area.center(), Align2::CENTER_CENTER, t("intake.drop"), FontId::proportional(14.0), theme::TEXT);
            }
        }
        if self.focus_files && !egui::Popup::is_any_open(ui.ctx()) {
            self.focus_files = false;
            if ui.is_enabled() && !ui.ctx().text_edit_focused() {
                body.request_focus();
            }
        }
    }

    fn project_documents(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, labels: bool) {
        for ((name, glyph), entry) in ROOT_DOCUMENTS.into_iter().zip(self.search.root_documents) {
            if let Some(id) = entry
                && theme::command_button(ui, glyph, if labels { name } else { "" }, false, name).clicked()
            {
                let path = &Search::node_at(&self.nodes, &self.search.files[id]).path;
                self.shortcuts.remember(path);
                actions.push(Action::OpenFile(path.clone()));
            }
        }
    }

    /// Keep a single toolbar even in a one-row-high dock. The left path alone gives up its width.
    fn header(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) -> Option<egui::Key> {
        let w = ui.available_width();
        let wide = w >= 510.0;
        let small = w < 320.0;
        // Surface the two primary actions without crowding the path or search.
        // On very small docks Import is still reachable from the Create menu.
        let captions = w >= 615.0;
        let create_label = if captions { t("asset_browser.create") } else { "" };
        let import_label = if captions { t("symbols.import") } else { "" };
        let type_label = if w >= 915.0 { t("asset_cards.filter") } else { "" };
        let quick_label = if w >= 915.0 { t("asset_cards.quick") } else { "" };
        // While searching a subfolder, keep the project-level files reachable
        // without losing the query. Reserve the actual button widths first.
        let documents = w >= 880. && self.current_dir != self.root && !self.filter.is_empty();
        let docs_width =
            if documents { ROOT_DOCUMENTS.iter().map(|(name, _)| theme::command_width(ui, name) + 4.).sum::<f32>() } else { 0. };
        let mut key = None;
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let name = self.current_dir.display().to_string();
            if w >= 420. {
                for (forward, glyph, list, cmd) in [
                    (false, icon::ARROW_LEFT, self.behind.is_empty(), Cmd::Back),
                    (true, icon::ARROW_RIGHT, self.ahead.is_empty(), Cmd::Forward),
                ] {
                    let clicked =
                        ui.add_enabled_ui(!list, |ui| theme::icon_button_sized(ui, glyph, false, &cmd.hint(), 20.0).clicked()).inner;
                    if clicked {
                        self.travel(forward);
                    }
                }
            }
            let home = theme::icon_button_sized(ui, icon::HOME, false, &self.title, 22.0);
            if home.clicked() {
                self.navigate(self.root.clone());
            }
            if !small {
                ui.add_enabled_ui(self.current_dir != self.root, |ui| {
                    if theme::icon_button_sized(ui, icon::ROOT, false, t("asset_browser.parent"), 22.0).clicked() {
                        self.up();
                    }
                });
            }
            let buttons = if wide {
                68.0 + [create_label, import_label, type_label, quick_label]
                    .into_iter()
                    .map(|name| theme::command_width(ui, name))
                    .sum::<f32>()
            } else {
                57.0
            };
            let preferred = (w * 0.30).clamp(120., 310.);
            let available = ui.available_width();
            let search = if small { (available - 55.0).clamp(66.0, 220.0) } else { preferred };
            let search = search.min((available - buttons - docs_width - 10.).max(80.));
            let path_width = available - search - buttons - docs_width - 6.0;
            if !small && path_width > 28.0 {
                ui.allocate_ui_with_layout(vec2(path_width, 23.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                    self.breadcrumbs(ui, actions);
                });
            }
            let response =
                theme::search_field(ui, &mut self.filter, t("editor_ui.explorer_filter"), search).on_hover_text(t("asset_browser.find"));
            if std::mem::take(&mut self.focus_search) {
                self.focus_files = false;
                response.request_focus();
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                    let end = egui::text::CCursor::new(self.filter.chars().count());
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                    egui::TextEdit::store_state(ui.ctx(), response.id, state);
                }
            }
            if response.changed() {
                self.select_only(None);
            }
            if response.has_focus() || response.lost_focus() {
                let (down, confirm, escape) = ui.input_mut(|i| {
                    (
                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                        i.key_pressed(egui::Key::Enter),
                        i.key_pressed(egui::Key::Escape),
                    )
                });
                if confirm {
                    key = Some(egui::Key::Enter);
                } else if down {
                    key = Some(egui::Key::ArrowDown);
                }
                if escape {
                    self.filter.clear();
                }
                if down || confirm || escape {
                    response.surrender_focus();
                    self.focus_files = true;
                    if down {
                        self.select_only(None);
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let settings = theme::icon_button_sized(ui, icon::MENU, false, t("asset_browser.options"), 22.0);
                egui::Popup::menu(&settings).show(|ui| {
                    ui.add(egui::Label::new(RichText::new(name).small().color(theme::TEXT_DIM)).truncate());
                    if !documents {
                        self.project_documents(ui, actions, true);
                    }
                    if self.current_dir != self.root && ui.button(t("asset_browser.parent")).clicked() {
                        self.up();
                    }
                    if !wide && ui.button(self.view_hint()).clicked() {
                        self.switch_view();
                    }
                    if !wide {
                        ui.menu_button(t("asset_cards.quick"), |ui| self.quick_access(ui));
                        ui.menu_button(t("asset_cards.filter"), |ui| self.type_filter(ui));
                    }
                    ui.checkbox(&mut self.single_click, t("asset_cards.single_click"));
                    ui.menu_button(t("asset_cards.size"), |ui| {
                        for (view, key) in [
                            (FolderView::Auto, "asset_cards.auto"),
                            (FolderView::List, "asset_cards.list"),
                            (FolderView::Cards, "asset_cards.cards"),
                        ] {
                            if ui.selectable_label(self.folder_view == view, t(key)).clicked() {
                                self.folder_view = view;
                                if !self.grid_mode {
                                    self.switch_view();
                                }
                                ui.close();
                            }
                        }
                        ui.separator();
                        for (size, label) in [
                            (CardSize::Compact, t("asset_cards.compact")),
                            (CardSize::Regular, t("asset_cards.regular")),
                            (CardSize::Large, t("asset_cards.large")),
                        ] {
                            if ui.selectable_label(self.card_size == size, label).clicked() {
                                self.card_size = size;
                                self.folder_view = FolderView::Cards;
                                if !self.grid_mode {
                                    self.switch_view();
                                }
                                ui.close();
                            }
                        }
                    });
                    if ui.checkbox(&mut self.sidebar, t("asset_browser.folders")).changed() {
                        self.grid_mode = true;
                    }
                    if ui.button(t("explorer.collapse_all")).clicked() {
                        self.expanded.clear();
                    }
                    if ui.button(t("explorer.refresh")).clicked() {
                        self.invalidate();
                    }
                    ui.separator();
                    if ui.button(t("explorer.reveal")).clicked() {
                        actions.push(Action::Reveal(self.current_dir.clone()));
                    }
                    super::copy_paths(ui, &self.root, &self.current_dir);
                });
                if documents {
                    self.project_documents(ui, actions, true);
                }
                if wide {
                    let icon = if self.grid_mode { icon::LIST } else { icon::SQUARES };
                    if theme::icon_button_sized(ui, icon, false, self.view_hint(), 22.0).clicked() {
                        self.switch_view();
                    }
                    let quick = theme::command_button(ui, icon::MARKER, quick_label, false, t("asset_cards.quick_hint"));
                    egui::Popup::menu(&quick).show(|ui| self.quick_access(ui));
                    let filtered = crate::project_index::parts(&self.filter).0.is_some();
                    let types = theme::command_button(ui, icon::TAG, type_label, filtered, t("asset_cards.filter"));
                    egui::Popup::menu(&types).show(|ui| self.type_filter(ui));
                    if theme::command_button(ui, icon::IMPORT, import_label, false, t("intake.menu")).clicked() {
                        actions.push(Action::ImportAssets { dir: self.target_dir(), files: Vec::new() });
                    }
                }
                let create = theme::command_button(ui, icon::PLUS, create_label, false, t("asset_browser.create"));
                egui::Popup::menu(&create).show(|ui| {
                    let dir = self.target_dir();
                    ui.add(egui::Label::new(RichText::new(project_path(&self.root, &dir)).small().color(theme::TEXT_DIM)).truncate());
                    create_menu(ui, &dir, actions);
                });
            });
        });
        let (rule, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
        ui.painter().hline(rule.x_range(), rule.center().y, egui::Stroke::new(1.0, theme::BORDER));
        if let Some(issue) = &self.scan_issue {
            let warning = ui.add(
                egui::Label::new(
                    RichText::new(format!("{}  {}  ·  {}", icon::WARN, t("explorer.index_incomplete"), t("explorer.refresh")))
                        .small()
                        .color(theme::WARN),
                )
                .truncate()
                .sense(Sense::click()),
            );
            if warning.on_hover_text(issue).clicked() {
                self.invalidate();
            }
        }
        key
    }

    fn type_filter(&mut self, ui: &mut egui::Ui) {
        let mut kinds = self.search.kinds.clone();
        kinds.sort_unstable();
        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
            let (filter, name) = crate::project_index::parts(&self.filter);
            for kind in kinds {
                let active = filter.is_some_and(|k| k.eq_ignore_ascii_case(kind));
                if ui.selectable_label(active, format!("type:{kind}")).clicked() {
                    self.filter = if active { name.to_owned() } else { format!("type:{kind} {name}") };
                    self.focus_search = true;
                    ui.close();
                    break;
                }
            }
        });
    }

    fn view_hint(&self) -> &'static str {
        if self.grid_mode { t("editor_ui.explorer_tree") } else { t("editor_ui.explorer_grid") }
    }

    fn breadcrumbs(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let folder = self.current_dir.clone();
        let mut parts: Vec<_> = folder.ancestors().take_while(|p| p.starts_with(&self.root)).collect();
        parts.reverse();
        let start = parts.len().saturating_sub((ui.available_width() / 96.0).floor().max(1.0) as usize);
        if start > 0 && ui.available_width() > 64.0 {
            let ellipsis = theme::icon_button_sized(ui, icon::MENU, false, t("asset_browser.parent"), 21.0);
            egui::Popup::menu(&ellipsis).show(|ui| {
                egui::ScrollArea::vertical().max_height(256.0).show(ui, |ui| {
                    for &dir in parts[..start].iter().rev() {
                        let label = if dir == self.root { self.title.clone() } else { project_path(&self.root, dir) };
                        if ui.button(label).clicked() {
                            self.navigate(dir.to_path_buf());
                        }
                    }
                });
            });
        }
        for (i, &dir) in parts.iter().enumerate().skip(start) {
            if i != start {
                theme::symbol_label(ui, icon::CARET_RIGHT, 11.0, theme::TEXT_FAINT);
            }
            let label =
                if dir == self.root { self.title.clone() } else { dir.file_name().unwrap_or_default().to_string_lossy().into_owned() };
            let active = dir == folder;
            let natural =
                ui.painter().layout_no_wrap(label.clone(), egui::TextStyle::Body.resolve(ui.style()), theme::TEXT).size().x.ceil() + 6.0;
            let letters =
                if active { RichText::new(label).strong().color(theme::TEXT) } else { RichText::new(label).color(theme::TEXT_DIM) };
            let width = if active { ui.available_width() } else { (ui.available_width() / (parts.len() - i) as f32 - 22.0).max(16.0) };
            let response = ui.add_sized([width.min(natural).max(1.0), 22.0], egui::Label::new(letters).truncate().sense(Sense::click()));
            // A file dropped on the path moves up to that folder.
            if drop_into(&self.root, &response, dir, actions) {
                dnd::mark(ui.painter(), response.rect, true);
            }
            if response.on_hover_text(dir.display().to_string()).clicked() {
                self.navigate(dir.to_path_buf());
            }
        }
        // Keep the search and actions pinned to the right, not next to a short folder name.
        ui.allocate_space(vec2(ui.available_width().max(0.0), 0.0));
    }

    fn folders(&mut self, ui: &mut egui::Ui, nodes: &[Node], actions: &mut Vec<Action>) {
        let rows = tree_rows(nodes, &self.expanded, true);
        ui.spacing_mut().item_spacing.y = 0.0;
        // A short dock may have e.g. 34 points for 23-point rows. Centre *whole*
        // rows so the neighbouring folder's clipped icon is not another hit target.
        let room = ui.available_height().max(0.0);
        let capacity = ((room / ROW).floor() as usize).max(1);
        let height = (capacity as f32 * ROW).min(room);
        ui.add_space((room - height) * 0.5);
        let key = ui.make_persistent_id("folder-window");
        let previous = ui.data_mut(|data| data.get_temp::<(usize, f32)>(key));
        let mut tree =
            egui::ScrollArea::vertical().min_scrolled_height(0.0).max_height(height).id_salt("asset-dir-tree").auto_shrink([false, false]);
        let reveal = self.folder_anchor.is_some();
        if reveal || previous.is_some_and(|(count, _)| capacity < count) {
            let path = self.folder_anchor.as_ref().unwrap_or(&self.current_dir);
            let row = rows.iter().position(|(n, _)| n.path == *path).map_or(0, |i| i + 1);
            // Preserve a deliberate scroll away from the selected directory.
            let visible = previous.is_some_and(|(count, first)| (first..first + count as f32).contains(&(row as f32)));
            if reveal || visible {
                let top = row.saturating_sub(capacity / 2).min((rows.len() + 1).saturating_sub(capacity));
                tree = tree.vertical_scroll_offset(top as f32 * ROW);
            }
            if self.pending_scan.is_none() && !self.needs_scan {
                self.folder_anchor = None;
            }
        }
        let shown = tree.show_rows(ui, ROW, rows.len() + 1, |ui, range| {
            dnd::autoscroll(ui, ui.clip_rect());
            for i in range {
                let (dir, caption, depth, branches) = if i == 0 {
                    (self.root.clone(), self.title.as_str(), 0, false)
                } else {
                    let (node, depth) = rows[i - 1];
                    (node.path.clone(), node.name.as_str(), depth + 1, node.children.first().is_some_and(|n| n.dir))
                };
                let selected = self.current_dir == dir;
                let expanded = self.expanded.contains(&dir);
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                let painter = ui.painter_at(rect);
                let x = rect.left() + 4.0 + (depth as f32 * 11.0).min(rect.width() * 0.32);
                paint_selection(&painter, rect, selected, resp.hovered());
                if branches {
                    theme::symbol(
                        &painter,
                        egui::pos2(x + 5.5, rect.center().y),
                        if expanded { icon::CARET_DOWN } else { icon::CARET_RIGHT },
                        11.0,
                        theme::TEXT_DIM,
                    );
                }
                let offset = if i == 0 { 2.0 } else { 14.0 };
                theme::symbol(
                    &painter,
                    egui::pos2(x + offset + 8.0, rect.center().y),
                    if selected || expanded { icon::FOLDER_OPEN } else { icon::FOLDER },
                    16.0,
                    if selected { theme::ACCENT } else { theme::TEXT_DIM },
                );
                resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, caption));
                let label = egui::Rect::from_min_max(egui::pos2(x + offset + 21.0, rect.top()), rect.right_bottom());
                file_caption(&painter, label, caption, if selected { Color32::WHITE } else { theme::TEXT });
                if resp.has_focus() {
                    theme::focus_ring(ui, rect);
                }
                if drop_into(&self.root, &resp, &dir, actions) {
                    dnd::mark(&painter, rect, true);
                    if branches && !expanded && dnd::dwell(ui.ctx(), resp.id, 0.6) {
                        self.expanded.insert(dir.clone());
                    }
                }
                if resp.clicked() {
                    if branches && resp.interact_pointer_pos().is_some_and(|point| point.x < x + 14.0) {
                        if !self.expanded.remove(&dir) {
                            self.expanded.insert(dir.clone());
                        }
                    } else {
                        self.navigate(dir.clone());
                        self.folder_anchor = None;
                    }
                }
                resp.on_hover_text(project_path(&self.root, &dir)).context_menu(|ui| {
                    ui.weak(project_path(&self.root, &dir));
                    ui.separator();
                    if dir != self.root {
                        self.shortcuts.pin_button(ui, &dir);
                    }
                    dir_menu(ui, &self.root, &dir, actions)
                });
            }
        });
        ui.data_mut(|data| data.insert_temp(key, (capacity, shown.state.offset.y / ROW)));
    }

    fn files(&mut self, ui: &mut egui::Ui, nodes: &[Node], search: Option<&mut Search>, focus: egui::Id, actions: &mut Vec<Action>) {
        let w = ui.available_width().max(1.0);
        let bounds = ui.available_rect_before_wrap();
        let show_preview = bounds.height() >= 154.0;
        let h = (bounds.height() - if show_preview { 30. } else { 0. }).max(0.);
        let reset_scroll = search.as_ref().is_some_and(|s| s.scroll_top);
        let (files, id) = if let Some(search) = search {
            search.scroll_top = false;
            (Files::Results(search, nodes), ui.make_persistent_id("matching-assets"))
        } else if self.grid_mode {
            (Files::Cards(grid_items(nodes, &self.root, &self.current_dir)), ui.make_persistent_id(("cards", &self.current_dir)))
        } else {
            (Files::Tree(tree_rows(nodes, &self.expanded, false)), ui.make_persistent_id("project-tree"))
        };
        let auto_width = 144.;
        let auto_cols = ((w - 12.) / auto_width).floor().max(1.) as usize;
        let auto_rows = files.len().div_ceil(auto_cols).max(1);
        let available_per_row = (h + 4.) / auto_rows as f32;
        let fits = w >= 320. && available_per_row >= 48.;
        let cards = match &files {
            Files::Cards(nodes) => match self.folder_view {
                FolderView::Cards => true,
                FolderView::List => false,
                FolderView::Auto => {
                    // Use tiles when a small folder fits without scrolling. Keep dense
                    // text lists in narrow docks and thumbnail grids for visual assets.
                    let sample = &nodes[..nodes.len().min(24)];
                    fits || sample.iter().filter(|n| !n.dir && matches!(file_icon(n, false).0, icon::IMAGE | icon::MODEL)).count() * 2
                        > sample.len()
                }
            },
            _ => false,
        };
        let view = id.with((self.index_version, &self.filter, self.expanded.len()));
        self.sync_selection(&files, view);
        let surface = ui.interact(bounds, id.with("surface"), Sense::hover());
        let gap = if cards { 4.0 } else { 0.0 };
        let (card_width, card_height) = if cards && self.folder_view == FolderView::Auto && fits {
            let height = (available_per_row - 4.).floor();
            (auto_width, height.min(if height < 80. { 58. } else { 94. }))
        } else {
            self.card_size.dimensions(h)
        };
        let cols = if cards { ((w - 12.0) / card_width).floor().max(1.0) as usize } else { 1 };
        let item_width = ((w - 12.0 + gap) / cols as f32 - gap).max(1.0);
        // Only the card itself becomes denser. The path, selection and folder tree do not depend on height.
        let row_height = if cards { card_height } else { ROW };
        let stride = row_height + gap;
        self.key_navigation(ui, focus, &files, cols, actions);
        let has_focus = Self::files_focused(ui, focus);
        let keyboard_menu = has_focus && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
        if keyboard_menu {
            let item = self.selected.as_deref().and_then(|path| files.index(path)).map(|i| files.at(i).0);
            self.open_file_menu(&surface, bounds.left_top() + vec2(12., 12.), item);
        }
        if files.len() == 0 {
            let blank = ui.interact(bounds, id.with("empty-folder"), Sense::click());
            if blank.secondary_clicked() {
                self.open_file_menu(&surface, blank.interact_pointer_pos().unwrap_or(bounds.center()), None);
            } else if blank.clicked() {
                self.select_only(None);
                self.focus_files = true;
            }
            if drop_into(&self.root, &surface, &self.current_dir, actions) {
                dnd::mark(&ui.painter_at(bounds), bounds.shrink(1.), false);
            }
            self.empty(ui, matches!(files, Files::Results(..)), actions);
            self.show_file_menu(&surface, &files, actions);
            return;
        }
        let offset = self.scroll_offset(&files, id, cols, stride, h);
        let mut area = egui::ScrollArea::vertical().max_height(h).min_scrolled_height(0.0).id_salt(id).auto_shrink([false, false]);
        if let Some(y) = reset_scroll.then_some(0.0).or(offset) {
            area = area.vertical_scroll_offset(y);
        }
        ui.spacing_mut().item_spacing.y = gap;
        let rows = files.len().div_ceil(cols);
        let mut preview = None;
        let mut enter = None;
        let out = area.show_rows(ui, row_height, rows, |ui, range| {
            let origin = ui.next_widget_position() - vec2(0., range.start as f32 * stride);
            dnd::autoscroll(ui, bounds);
            let mut canvas = bounds.intersect(ui.clip_rect());
            canvas.max.y = canvas.max.y.min(bounds.top() + h);
            canvas.max.x = canvas.max.x.min(bounds.right() - 12.);
            let blank = ui.interact(canvas, id.with("unused"), Sense::click_and_drag());
            if blank.secondary_clicked() {
                self.open_file_menu(&surface, blank.interact_pointer_pos().unwrap_or(canvas.center()), None);
            }
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for index in row * cols..((row + 1) * cols).min(files.len()) {
                        let (node, depth) = files.at(index);
                        let (rect, response) = ui.allocate_exact_size(vec2(item_width, row_height), Sense::click_and_drag());
                        let selected = self.selection.contains(&node.path);
                        let current = self.selected.as_ref() == Some(&node.path);
                        let active = current && has_focus || response.has_focus();
                        if current {
                            preview = Some(node);
                        }
                        let painter = ui.painter_at(rect);
                        let relative = project_path(&self.root, &node.path);
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, &relative)
                        });
                        if ui.is_rect_visible(rect) && (cards || current || response.hovered()) {
                            self.thumbnails.request(ui.ctx(), &self.root, node);
                        }
                        let pinned = self.shortcuts.pinned(&node.path);
                        if cards {
                            card(&painter, rect, node, selected, response.hovered(), self.thumbnails.get(&node.path), pinned);
                        } else {
                            let tree = matches!(files, Files::Tree(_));
                            paint_selection(&painter, rect, selected, response.hovered());
                            let open = node.dir && self.expanded.contains(&node.path);
                            let mut x = rect.left() + 6.0 + (depth as f32 * INDENT).min(rect.width() * 0.4);
                            let y = rect.center().y;
                            if tree {
                                if node.dir {
                                    theme::symbol(
                                        &painter,
                                        egui::pos2(x + 5.5, y),
                                        if open { icon::CARET_DOWN } else { icon::CARET_RIGHT },
                                        11.0,
                                        theme::TEXT_DIM,
                                    );
                                }
                                x += 14.0;
                            }
                            let (glyph, color) = file_icon(node, open);
                            theme::symbol(&painter, egui::pos2(x + 8.0, y), glyph, 16.0, color);
                            let mut label = egui::Rect::from_min_max(
                                egui::pos2(x + 22.0, rect.top()),
                                rect.right_bottom() - vec2(if pinned { 20. } else { 0. }, 0.),
                            );
                            if label.width() > 385. {
                                let kind = description(node);
                                let meta = egui::Rect::from_min_max(egui::pos2(label.right() - 112., rect.top()), label.max);
                                painter.with_clip_rect(meta).text(
                                    meta.right_center() - vec2(6., 0.),
                                    Align2::RIGHT_CENTER,
                                    kind,
                                    FontId::proportional(11.5),
                                    theme::TEXT_FAINT,
                                );
                                label.max.x = meta.left() - 8.;
                            }
                            file_caption(
                                &painter,
                                label,
                                if matches!(files, Files::Results(..)) { &relative } else { &node.name },
                                if node.dimmed { theme::TEXT_DIM } else { theme::TEXT },
                            );
                        }
                        if pinned {
                            theme::symbol(&painter, egui::pos2(rect.right() - 11., rect.top() + 11.), icon::MARKER, 15., theme::ACCENT);
                        }
                        if let Some(color) = self.marks.get(&node.path) {
                            painter.circle_filled(rect.left_top() + vec2(5., 5.), 3., *color);
                        }
                        if active {
                            theme::focus_ring(ui, rect);
                        }
                        if self.fading(&node.path) {
                            painter.rect_filled(rect, 1., theme::PANEL.gamma_multiply(0.55));
                        }
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            self.start_drag(ui.ctx(), node);
                        }
                        if node.dir && drop_into(&self.root, &response, &node.path, actions) {
                            dnd::mark(&painter, rect, true);
                            // Resting on a folder opens it, so a drop can go deeper.
                            if dnd::dwell(ui.ctx(), response.id, 0.8) {
                                enter = Some(node.path.clone());
                            }
                        }
                        let click_id = id.with("plain-click");
                        if response.secondary_clicked() {
                            ui.data_mut(|d| d.remove::<(std::path::PathBuf, f64)>(click_id));
                            self.open_file_menu(&surface, response.interact_pointer_pos().unwrap_or(rect.center()), Some(node));
                        } else if response.clicked() {
                            let modifiers = ui.input(|i| i.modifiers);
                            let caret = node.dir
                                && matches!(files, Files::Tree(_))
                                && response
                                    .interact_pointer_pos()
                                    .is_some_and(|p| p.x < rect.left() + 20. + (depth as f32 * INDENT).min(rect.width() * 0.4));
                            self.focus_files = true;
                            // egui labels a quick pair after a different row as a
                            // triple click. Pair only successive plain presses on
                            // this path, consuming each pair once.
                            let plain = !modifiers.command && !modifiers.shift && !caret;
                            let now = ui.input(|i| i.time);
                            let delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
                            let previous = ui.data_mut(|d| d.remove_temp::<(std::path::PathBuf, f64)>(click_id));
                            let paired = current
                                && (response.double_clicked() || response.triple_clicked())
                                && previous.is_some_and(|(path, at)| path == node.path && now - at <= delay);
                            if plain && !paired {
                                ui.data_mut(|d| d.insert_temp(click_id, (node.path.clone(), now)));
                            }
                            if caret {
                                if !self.expanded.remove(&node.path) {
                                    self.expanded.insert(node.path.clone());
                                }
                            } else if plain && (self.single_click || paired) {
                                self.activate(node, actions);
                            } else {
                                self.select_index(&files, index, modifiers);
                                if matches!(files, Files::Tree(_)) && self.selected.as_ref() == Some(&node.path) {
                                    self.current_dir =
                                        if node.dir { node.path.clone() } else { node.path.parent().unwrap_or(&self.root).to_owned() };
                                }
                            }
                        }
                        response.on_hover_ui(|ui| {
                            ui.label(relative);
                            if !node.dir {
                                self.thumbnails.tooltip(ui, &node.path);
                            }
                            if !self.single_click {
                                ui.weak(t("asset_cards.select_hint"));
                            }
                            ui.weak(t("asset_cards.multi_hint"));
                            if crate::scene::hierarchy::prefab_game_path(&self.root, &node.path).is_some() {
                                ui.weak(t("asset_browser.drag"));
                            } else {
                                ui.weak(t("asset_browser.nav"));
                            }
                        });
                    }
                });
            }
            self.marquee(&blank, &files, canvas, Grid { origin, columns: cols, width: item_width, stride, gap });
        });
        // A file row or the empty space: the folder that is open.
        if drop_into(&self.root, &surface, &self.current_dir, actions) {
            dnd::mark(&ui.painter_at(bounds), bounds.shrink(1.), false);
        }
        self.scroll_anchor = Some(ScrollAnchor { id, cols, stride, offset: out.state.offset.y, height: out.inner_rect.height() });
        self.show_file_menu(&surface, &files, actions);
        if show_preview {
            let strip = egui::Rect::from_min_max(bounds.left_bottom() - vec2(0., 28.), bounds.max);
            let painter = ui.painter_at(strip);
            painter.line_segment([strip.left_top(), strip.right_top()], (1., theme::RAISED));
            if self.selection.len() > 1 {
                file_caption(&painter, strip.shrink(4.), &tf("asset_cards.selected", &[("n", &self.selection.len())]), theme::ACCENT);
            } else if let Some(node) = preview {
                let image = egui::Rect::from_center_size(strip.left_center() + vec2(16., 0.), vec2(24., 24.));
                if let Some(preview) = self.thumbnails.get(&node.path) {
                    preview.paint(&painter, image);
                } else {
                    let (glyph, color) = file_icon(node, false);
                    theme::symbol(&painter, image.center(), glyph, 18., color);
                }
                let label = egui::Rect::from_min_max(strip.min + vec2(34., 0.), strip.max);
                let caption = format!("{} · {}", description(node), project_path(&self.root, &node.path));
                file_caption(&painter, label, &caption, theme::TEXT);
            } else {
                file_caption(&painter, strip.shrink(4.), &tf("asset_browser.count", &[("n", &files.len())]), theme::TEXT_DIM);
            }
            ui.advance_cursor_after_rect(strip);
        }
        if let Some(dir) = enter {
            if matches!(files, Files::Tree(_)) {
                self.expanded.insert(dir);
            } else {
                self.navigate(dir);
            }
        }
    }

    /// Ctrl and the wheel change the size of the cards, like in a file manager.
    fn wheel_zoom(&mut self, ui: &egui::Ui) {
        let zoom = ui.input(|i| i.zoom_delta());
        let slot = egui::Id::new("project-card-zoom");
        let total = ui.data(|d| d.get_temp::<f32>(slot)).unwrap_or(1.) * zoom;
        let next = match self.card_size {
            _ if (0.87..1.15).contains(&total) => None,
            CardSize::Compact if total > 1. => Some(CardSize::Regular),
            CardSize::Regular if total > 1. => Some(CardSize::Large),
            CardSize::Large if total < 1. => Some(CardSize::Regular),
            CardSize::Regular if total < 1. => Some(CardSize::Compact),
            _ => None,
        };
        if let Some(size) = next {
            self.card_size = size;
            self.folder_view = FolderView::Cards;
        }
        let keep = if (0.87..1.15).contains(&total) { total } else { 1. };
        ui.data_mut(|d| d.insert_temp(slot, keep));
    }

    fn empty(&mut self, ui: &mut egui::Ui, searching: bool, actions: &mut Vec<Action>) {
        let idle = self.pending_scan.is_none();
        ui.horizontal_wrapped(|ui| {
            if !idle {
                ui.spinner();
                ui.weak(t("explorer.indexing"));
            } else if searching {
                theme::symbol_label(ui, icon::SEARCH, 17., theme::TEXT_FAINT);
                ui.weak(t("asset_browser.no_results"));
                if ui.button(t("asset_browser.clear")).clicked() {
                    self.filter.clear();
                    self.focus_search = true;
                }
            } else if self.scan_issue.is_none() {
                theme::symbol_label(ui, icon::FOLDER_OPEN, 20., FOLDER_COLOR);
                ui.weak(t("asset_browser.empty"));
                if theme::command_button(ui, icon::FILE_TEXT, t("explorer.new_file"), false, t("menu.new_file")).clicked() {
                    actions.push(Action::NewFile(self.current_dir.clone()));
                }
                if theme::command_button(ui, icon::FOLDER_PLUS, t("menu.new_folder"), false, t("menu.new_folder")).clicked() {
                    actions.push(Action::NewFolder(self.current_dir.clone()));
                }
            }
        });
    }
}

fn paint_selection(p: &egui::Painter, r: egui::Rect, selected: bool, hovered: bool) {
    if selected {
        p.rect_filled(r, 1., theme::SELECT);
        p.rect_filled(egui::Rect::from_min_size(r.min + vec2(0.0, 3.0), vec2(3.0, r.height() - 6.0)), 1.0, theme::ACCENT);
    } else if hovered {
        p.rect_filled(r, 1., theme::RAISED);
    }
}

fn card(p: &egui::Painter, r: egui::Rect, node: &Node, selected: bool, hovered: bool, preview: Option<&Preview>, pinned: bool) {
    let fill = if selected {
        theme::SELECT
    } else if hovered {
        theme::RAISED
    } else {
        theme::SURFACE
    };
    let edge = if selected { theme::ACCENT } else { theme::BORDER };
    p.rect(r, 2., fill, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    let detailed = r.height() >= 42.0;
    let stacked = r.height() >= 80. && r.width() >= 112.;
    let size = if stacked {
        (r.height() * 0.46).min(56.)
    } else if detailed {
        28.0
    } else {
        19.0
    };
    let picture = if stacked {
        egui::Rect::from_min_max(r.left_top() + vec2(4., 4.), r.right_bottom() - vec2(4., 26.))
    } else {
        let side = if detailed { r.height() - 10. } else { size };
        egui::Rect::from_center_size(r.left_center() + vec2(7. + side * 0.5, 0.), vec2(side, side))
    };
    let center = picture.center();
    if let Some(preview) = preview {
        preview.paint(p, picture);
    } else if node.dir {
        // A tab, a page and a front cover use the same path at either density. No disk reads on the UI thread.
        let f = |x, y, w, h| egui::Rect::from_min_size(center + vec2(x, y) * size, vec2(w, h) * size);
        let color = if node.dimmed { theme::TEXT_FAINT } else { FOLDER_COLOR };
        p.rect_filled(f(-0.49, -0.39, 0.43, 0.32), 2.0, color.gamma_multiply(0.80));
        p.rect_filled(f(-0.49, -0.29, 0.98, 0.64), 2.0, color.gamma_multiply(0.80));
        if !node.children.is_empty() {
            p.rect_filled(f(-0.39, -0.21, 0.78, 0.35), 1.0, Color32::from_rgb(255, 235, 195));
        }
        p.rect_filled(f(-0.49, -0.11, 0.98, 0.50), 2.0, color);
        if stacked && r.width() > 104. {
            p.text(
                r.right_top() + vec2(if pinned { -25. } else { -7. }, 6.),
                Align2::RIGHT_TOP,
                node.children.len().to_string(),
                FontId::monospace(11.),
                theme::TEXT_DIM,
            );
        }
    } else {
        let (glyph, color) = file_icon(node, false);
        if stacked {
            let page = egui::Rect::from_center_size(center, vec2(size * 0.84, size));
            p.rect(page, 3., color.gamma_multiply(0.09), egui::Stroke::new(1., color.gamma_multiply(0.46)), egui::StrokeKind::Inside);
            theme::symbol(p, center - vec2(0., size * 0.12), glyph, size * 0.53, color);
            if let Some(ext) = node.path.extension().and_then(|v| v.to_str()).filter(|v| v.len() <= 5) {
                p.text(
                    page.center_bottom() - vec2(0., 2.),
                    Align2::CENTER_BOTTOM,
                    ext.to_ascii_uppercase(),
                    FontId::monospace((size * 0.22).clamp(8., 11.)),
                    color,
                );
            }
        } else {
            p.rect_filled(egui::Rect::from_center_size(center, vec2(size, size)), theme::RADIUS, color.gamma_multiply(0.12));
            theme::symbol(p, center, glyph, size * 0.79, color);
        }
    }
    if stacked {
        p.rect_filled(
            egui::Rect::from_min_max(r.left_bottom() + vec2(1., -25.), r.right_bottom() - vec2(1., 1.)),
            1.,
            if selected || hovered { fill } else { theme::PANEL },
        );
        let mut label = egui::Rect::from_min_max(r.left_bottom() + vec2(8., -25.), r.right_bottom() - vec2(7., 2.));
        if preview.is_some() {
            let (glyph, color) = file_icon(node, false);
            theme::symbol(p, label.left_center() + vec2(7., 0.), glyph, 14., color);
            label.min.x += 19.;
        }
        file_caption(p, label, &node.name, if node.dimmed { theme::TEXT_DIM } else { theme::TEXT });
        return;
    }
    let label = egui::Rect::from_min_max(
        egui::pos2(picture.right() + 7., r.top() + 2.0),
        r.right_bottom() - vec2(if pinned { 22. } else { 6. }, 2.0),
    );
    let caption = if detailed { egui::Rect::from_min_max(label.min, egui::pos2(label.right(), r.center().y + 4.0)) } else { label };
    file_caption(p, caption, &node.name, if node.dimmed { theme::TEXT_DIM } else { theme::TEXT });
    if detailed {
        p.with_clip_rect(label).text(
            egui::pos2(label.left(), r.center().y + 9.0),
            Align2::LEFT_CENTER,
            description(node),
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );
    }
}

fn description(node: &Node) -> String {
    if node.dir {
        return tf("asset_browser.count", &[("n", &node.children.len())]);
    }
    let (glyph, _) = file_icon(node, false);
    let key = match glyph {
        icon::SCENE => "menu.scene",
        icon::PREFAB => "asset_browser.prefab",
        icon::SCRIPT => "asset_browser.script",
        icon::SOUND => "asset_browser.sound",
        icon::MODEL => "asset_browser.model",
        icon::IMAGE => "asset_browser.texture",
        icon::SHADER => "asset_browser.shader",
        _ => {
            return node
                .path
                .extension()
                .map(|ext| ext.to_string_lossy().to_uppercase())
                .unwrap_or_else(|| t("asset_browser.file").to_owned());
        }
    };
    t(key).into()
}

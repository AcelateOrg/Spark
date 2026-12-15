//! Project-local shortcuts. Only items requested in this browser are recent;
//! opening the menu neither launches a file nor changes the current folder.
use super::{Explorer, Path, PathBuf, RichText, egui, icon, indexed, project_path, t, theme};
use crate::settings::BrowserPreferences;

#[derive(Default)]
pub(super) struct Shortcuts {
    favorites: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    // Do not surface or act on restored paths until a worker has indexed them.
    pending: Option<BrowserPreferences>,
}

impl Shortcuts {
    pub(super) fn remember(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(BrowserPreferences::MAX_FILES);
    }

    pub(super) fn pinned(&self, path: &Path) -> bool {
        self.favorites.iter().any(|p| p == path)
    }

    fn toggle(&mut self, path: &Path) {
        if self.pinned(path) {
            self.favorites.retain(|p| p != path);
        } else if self.favorites.len() < BrowserPreferences::MAX_FAVORITES {
            self.favorites.insert(0, path.to_owned());
        }
    }

    pub(super) fn pin_button(&mut self, ui: &mut egui::Ui, path: &Path) {
        let label = if self.pinned(path) { t("asset_cards.unpin") } else { t("asset_cards.pin") };
        let enabled = self.pinned(path) || self.favorites.len() < BrowserPreferences::MAX_FAVORITES;
        if ui.add_enabled(enabled, egui::Button::new(label)).on_disabled_hover_text(t("asset_cards.full")).clicked() {
            self.toggle(path);
            ui.close();
        }
    }

    pub(super) fn pin_selection(&mut self, ui: &mut egui::Ui, paths: &std::collections::HashSet<PathBuf>) {
        let missing = paths.iter().filter(|p| !self.pinned(p)).count();
        let label = if missing == 0 { t("asset_cards.unpin") } else { t("asset_cards.pin") };
        let enabled = self.favorites.len() + missing <= BrowserPreferences::MAX_FAVORITES;
        if ui.add_enabled(enabled, egui::Button::new(label)).on_disabled_hover_text(t("asset_cards.full")).clicked() {
            if missing == 0 {
                self.favorites.retain(|p| !paths.contains(p));
            } else {
                let mut additions: Vec<_> = paths.iter().filter(|p| !self.pinned(p)).cloned().collect();
                additions.sort();
                self.favorites.splice(..0, additions);
            }
            ui.close();
        }
    }

    pub(super) fn prune(&mut self, nodes: &[super::Node], root: &Path) {
        if let Some(stored) = self.pending.take() {
            for (paths, keys, limit) in [
                (&mut self.favorites, stored.favorites, BrowserPreferences::MAX_FAVORITES),
                (&mut self.recent, stored.recent_files, BrowserPreferences::MAX_FILES),
            ] {
                for key in keys {
                    let path = root.join(key);
                    if paths.len() < limit && !paths.contains(&path) {
                        paths.push(path);
                    }
                }
            }
        }
        self.favorites.retain(|p| indexed(nodes, root, p).is_some());
        self.recent.retain(|p| indexed(nodes, root, p).is_some_and(|node| !node.dir));
    }
}

impl Explorer {
    pub(in crate::workspace) fn restore_browser(&mut self, preferences: &BrowserPreferences) {
        let mut stored = preferences.clone();
        stored.sanitize();
        self.card_size = stored.card_size;
        self.folder_view = stored.folder_view;
        self.single_click = stored.single_click;
        self.shortcuts = Shortcuts { pending: Some(stored), ..Default::default() };
        if self.index_version != 0 && self.scan_issue.is_none() && !self.needs_scan && self.pending_scan.is_none() {
            self.shortcuts.prune(&self.nodes, &self.root);
        }
    }

    pub(in crate::workspace) fn browser_preferences(&self) -> BrowserPreferences {
        let relative = |path: &Path| {
            let key = path.strip_prefix(&self.root).ok()?.to_str()?;
            Some(key.replace(std::path::MAIN_SEPARATOR, "/"))
        };
        let mut prefs = BrowserPreferences {
            card_size: self.card_size,
            folder_view: self.folder_view,
            single_click: self.single_click,
            favorites: self.shortcuts.favorites.iter().map(PathBuf::as_path).filter_map(relative).collect(),
            recent_files: self.shortcuts.recent.iter().map(PathBuf::as_path).filter_map(relative).collect(),
        };
        // A folded Project tab may not have run its first scan before quitting.
        if let Some(pending) = &self.shortcuts.pending {
            prefs.favorites.extend_from_slice(&pending.favorites);
            prefs.recent_files.extend_from_slice(&pending.recent_files);
        }
        prefs.sanitize();
        prefs
    }

    pub(super) fn quick_access(&mut self, ui: &mut egui::Ui) {
        let width = (ui.ctx().content_rect().width() - 32.).clamp(136., 300.);
        ui.set_width(width);
        let selected = self.selected.as_deref().filter(|p| indexed(&self.nodes, &self.root, p).is_some());
        let target = selected.unwrap_or(&self.current_dir);
        if target != self.root {
            ui.add(egui::Label::new(RichText::new(project_path(&self.root, target)).strong()).truncate());
            self.shortcuts.pin_button(ui, target);
            if ui.button(t("explorer.copy_path")).clicked() {
                ui.ctx().copy_text(project_path(&self.root, target));
            }
            ui.separator();
        }
        let mut picked = None;
        egui::ScrollArea::vertical().max_height(240.).show(ui, |ui| {
            for (heading, empty, paths) in [
                (t("asset_cards.favorites"), t("asset_cards.pin_hint"), &self.shortcuts.favorites),
                (t("asset_cards.recent"), t("asset_cards.recent_empty"), &self.shortcuts.recent),
            ] {
                ui.small(heading);
                if paths.is_empty() {
                    ui.weak(empty);
                }
                for path in paths {
                    let relative = project_path(&self.root, path);
                    let active = Some(path.as_path()) == selected;
                    if ui
                        .add_sized([width - 14., 22.], egui::Button::selectable(active, &relative).truncate())
                        .on_hover_text(&relative)
                        .clicked()
                    {
                        picked = Some(path.clone());
                    }
                }
            }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            theme::symbol_label(ui, icon::INFO, 14., theme::TEXT_DIM);
            ui.small(t("asset_cards.session"));
        });
        if let Some(path) = picked {
            // Resolve through this scan, not stale Node references or native file associations.
            self.jump_to_shortcut(&path);
            ui.close();
        }
    }

    fn jump_to_shortcut(&mut self, path: &Path) {
        let Some(node) = indexed(&self.nodes, &self.root, path) else { return };
        if node.dir {
            self.navigate(path.to_owned());
        } else {
            self.locate(path);
            self.focus_files = true;
        }
    }
}

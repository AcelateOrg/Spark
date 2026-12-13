//! Document context lives in the shared Inspector. When it is pinned to
//! something else, the very same content is available as a compact popover.

use std::path::{Component, Path};

use super::super::{Action, Tab, problems::Problems};
use super::{
    Document, Documents, api,
    index::{Index, Kind},
    navigation,
};
use crate::i18n::{t, tf};
use crate::syntax::Lang;
use crate::theme::{self, icon};
use eframe::egui::{self, RichText};

pub(in crate::workspace) fn inspector_ui(
    ui: &mut egui::Ui,
    path: &Path,
    root: &Path,
    docs: &mut Documents,
    problems: &Problems,
    actions: &mut Vec<Action>,
) {
    if let Some(doc) = docs.get_mut(path).filter(|d| !d.is_tilemap()) {
        ui.push_id(("code-context", path), |ui| panel(ui, doc, root, problems, actions, false));
    }
}

fn section(label: &str, count: usize, open: bool, search: bool) -> egui::CollapsingHeader {
    let title = if count == 0 { label.to_owned() } else { format!("{label}  {count}") };
    egui::CollapsingHeader::new(RichText::new(title).strong().size(13.0))
        .id_salt((label, count != 0))
        .default_open(open)
        .open(search.then_some(true))
}

fn line_row(ui: &mut egui::Ui, line: u32, current: usize, title: &str, color: egui::Color32) -> egui::Response {
    let number = RichText::new(line.to_string()).monospace().size(12.0).color(theme::TEXT_DIM);
    let button =
        egui::Button::selectable(line as usize == current, RichText::new(title).size(13.0).color(color)).right_text(number).truncate();
    ui.add_sized([ui.available_width(), 24.0], button)
}

fn file_menu(ui: &mut egui::Ui, doc: &Document, root: &Path, problems: &Problems, actions: &mut Vec<Action>) {
    let relative = doc.path.strip_prefix(root).unwrap_or(&doc.path).display().to_string();
    ui.set_max_width((ui.ctx().content_rect().width() - 60.0).clamp(150.0, 360.0));
    ui.add(egui::Label::new(RichText::new(&relative).strong()).truncate()).on_hover_text(doc.path.display().to_string());
    if ui.button(t("code_tools.reveal")).clicked() {
        actions.push(Action::Locate(doc.path.clone()));
        ui.close();
    }
    if ui.button(t("code_tools.copy_path")).clicked() {
        ui.ctx().copy_text(relative);
        ui.close();
    }
    if doc.lang == Lang::Luau {
        ui.separator();
        if ui
            .add_enabled(
                !problems.checking && !doc.conflict && !doc.has_recovery(),
                egui::Button::new(t("code_context.check_disk")).shortcut_text("Ctrl+Enter"),
            )
            .on_hover_text(t("code_tools.check"))
            .clicked()
        {
            actions.push(Action::CheckDocument(doc.path.clone()));
            ui.close();
        }
        if ui.button(tf("code_context.ask_line", &[("n", &doc.cursor.0)])).clicked() {
            crate::ai::panel::ask_script(ui, root, &doc.path, doc.cursor.0);
            ui.close();
        }
    }
}

fn diagnostics(ui: &mut egui::Ui, doc: &Document, root: &Path, problems: &Problems, actions: &mut Vec<Action>, jump: &mut Option<u32>) {
    let local = problems.items().iter().filter(|p| navigation::matches(p, root, &doc.path));
    let count = local.clone().count();
    section(t("code_context.diagnostics"), count, count > 0, false).show_unindented(ui, |ui| {
        if problems.checking {
            ui.label(t("problems.checking"));
        } else if doc.requires_review() {
            ui.colored_label(theme::WARN, t("problems.unsaved"));
        } else if count == 0 {
            let state = if problems.last_check.is_some() { t("code_context.none_here") } else { t("problems.not_checked") };
            ui.label(RichText::new(state).size(12.0).color(theme::TEXT_DIM));
        }
        for item in local {
            let message = item.message.lines().find(|line| !line.starts_with("in ")).unwrap_or(&item.message);
            if let Some(line) = item.line.filter(|n| *n > 0) {
                if line_row(ui, line, doc.cursor.0, message, theme::ERROR).on_hover_text(&item.message).clicked() {
                    *jump = Some(line);
                }
            } else {
                ui.add(egui::Label::new(RichText::new(message).color(theme::ERROR)).wrap());
            }
        }
        if ui.link(t("code_context.all_problems")).clicked() {
            actions.push(Action::ShowTab(Tab::Problems));
        }
    });
}

/// A script may contain an absolute path, a link to another root or something
/// that would dispatch to an external application. Only open a real local scene.
fn scene_action(root: &Path, value: &str) -> Option<Action> {
    let path = Path::new(value);
    if value.contains(':')
        || !path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        || !crate::scene::document::is_scene_file(path)
    {
        return None;
    }
    let full = root.join(path).canonicalize().ok()?;
    let relative = full.strip_prefix(root.canonicalize().ok()?).ok()?;
    if !full.is_file() || !crate::scene::document::is_scene_file(&full) {
        return None;
    }
    Some(Action::OpenFile(root.join(relative)))
}

fn links(ui: &mut egui::Ui, index: &Index, doc: &Document, root: &Path, actions: &mut Vec<Action>, jump: &mut Option<u32>) {
    if index.links.is_empty() {
        return;
    }
    section(t("code_context.scene_links"), index.links.len(), true, false).show_unindented(ui, |ui| {
        for link in &index.links {
            ui.horizontal(|ui| {
                let (glyph, hint) = match link.kind {
                    Kind::Object => (icon::SELECT, t("code_context.select_node")),
                    Kind::Scene => (icon::SCENE, t("code_context.open_scene")),
                    Kind::Prefab => (icon::PREFAB, t("code_context.open_prefab")),
                };
                if theme::icon_button(ui, glyph, false, hint).clicked() {
                    actions.push(match link.kind {
                        Kind::Object => Action::SceneSelectByName(link.name.clone()),
                        Kind::Scene | Kind::Prefab => {
                            scene_action(root, &link.name).unwrap_or_else(|| Action::Toast(true, t("code_context.invalid_scene").into()))
                        }
                    });
                }
                if line_row(ui, link.line, doc.cursor.0, &link.name, theme::TEXT)
                    .on_hover_text(format!("{}  ·  {}", link.name, t("code_context.go_to_use")))
                    .clicked()
                {
                    *jump = Some(link.line);
                }
            });
        }
    });
}

/// Resolve the project's own copy on click: a game may ship a different
/// revision of the manual. A missing page must not create files or navigate
/// to an unrelated basename. Opening still uses Workspace's text-file guard.
fn open_guide(root: &Path, page: &str, name: &str) -> Action {
    let path = Path::new("docs/api").join(format!("{page}.md"));
    let target = root.join(&path);
    let resolve = || -> Option<Action> {
        let full = target.canonicalize().ok()?;
        if !full.starts_with(root.canonicalize().ok()?) || full.extension()?.to_str()? != "md" {
            return None;
        }
        let metadata = full.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > super::MAX_TEXT_FILE {
            return None;
        }
        let source = std::fs::read_to_string(full).ok()?;
        Some(Action::OpenAt(path.clone(), api::guide_line(&source, name)))
    };
    resolve().unwrap_or_else(|| Action::Toast(true, tf("code_tools.unavailable", &[("path", &path.display())])))
}

fn reference(
    ui: &mut egui::Ui,
    index: &Index,
    query: &str,
    current: usize,
    jump: &mut Option<u32>,
    root: &Path,
    actions: &mut Vec<Action>,
) -> bool {
    let catalog = api::catalog();
    let q = query.replace("self.object:", "object:").replace("self.object.", "object.");
    let mut hits = index.calls.keys().copied().filter(|name| name.to_lowercase().contains(&q)).collect::<Vec<_>>();
    if !query.is_empty() {
        hits.extend(
            catalog.keys().filter(|name| !index.calls.contains_key(name.as_str()) && name.to_lowercase().contains(&q)).map(String::as_str),
        );
    }
    if hits.is_empty() && !query.is_empty() {
        return false;
    }
    section(t("code_context.api"), hits.len(), !hits.is_empty(), !query.is_empty()).show_unindented(ui, |ui| {
        if hits.is_empty() {
            ui.label(RichText::new(t("code_context.api_hint")).size(12.0).color(theme::TEXT_DIM));
        }
        for name in hits {
            let Some(entry) = catalog.get(name) else { continue };
            let header = egui::CollapsingHeader::new(RichText::new(name).monospace().size(13.0).color(theme::INFO)).id_salt(("api", name));
            header
                .show_unindented(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&entry.signature).monospace().size(13.0)).wrap().selectable(true));
                    if !entry.doc.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&entry.doc).color(theme::TEXT_DIM).size(12.0)).wrap().selectable(true));
                    }
                    if let Some(page) = entry.page
                        && ui.link(t("code_context.open_guide")).on_hover_text(format!("docs/api/{page}.md")).clicked()
                    {
                        actions.push(open_guide(root, page, name));
                    }
                    if let Some(&line) = index.calls.get(name)
                        && line_row(ui, line, current, t("code_context.go_to_use"), theme::INFO).clicked()
                    {
                        *jump = Some(line);
                    }
                })
                .header_response
                .on_hover_text(&entry.signature);
        }
    });
    true
}

pub(super) fn panel(ui: &mut egui::Ui, doc: &mut Document, root: &Path, problems: &Problems, actions: &mut Vec<Action>, popup: bool) {
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.spacing_mut().indent = 10.0;
    let changed = ui
        .horizontal(|ui| {
            let width = (ui.available_width() - 42.0).max(28.0);
            let hint = if doc.lang == Lang::Luau { t("code_context.filter") } else { t("code_context.filter_symbols") };
            let changed = theme::search_field(ui, &mut doc.navigation.filter, hint, width).changed();
            ui.menu_button(icon::MENU, |ui| file_menu(ui, doc, root, problems, actions)).response.on_hover_text(t("code_tools.commands"));
            changed
        })
        .inner;
    let query = doc.navigation.filter.trim().to_lowercase();
    let searching = !query.is_empty();
    let mut jump = None;
    let before = actions.len();
    let height = if popup { (ui.ctx().content_rect().height() * 0.5).clamp(100.0, 440.0) } else { ui.available_height().max(0.0) };
    let mut scroll = egui::ScrollArea::vertical().id_salt(("code-context-scroll", &doc.path));
    if changed {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.min_scrolled_height(0.0).max_height(height).auto_shrink([false, false]).show(ui, |ui| {
        let index = &doc.navigation.index;
        let symbols = index.symbols.iter().filter(|s| !searching || s.name.to_lowercase().contains(&query));
        let count = symbols.clone().count();
        if !searching || count > 0 {
            section(t("code_context.structure"), count, true, searching).show_unindented(ui, |ui| {
                if count == 0 {
                    ui.label(RichText::new(t("code_context.no_symbols")).size(12.0).color(theme::TEXT_DIM));
                }
                for symbol in symbols {
                    if line_row(ui, symbol.line, doc.cursor.0, &symbol.label, theme::TEXT).on_hover_text(&symbol.label).clicked() {
                        jump = Some(symbol.line);
                    }
                }
            });
        }
        if !searching {
            diagnostics(ui, doc, root, problems, actions, &mut jump);
            links(ui, index, doc, root, actions, &mut jump);
        }
        let has_api = doc.lang == Lang::Luau && reference(ui, index, &query, doc.cursor.0, &mut jump, root, actions);
        if searching && count == 0 && !has_api {
            ui.label(RichText::new(t("code_context.no_match")).size(12.0).color(theme::TEXT_DIM));
        }
    });
    if let Some(line) = jump {
        doc.navigation.selection = None;
        doc.goto = Some(line);
        ui.ctx().request_repaint();
    }
    if popup && (jump.is_some() || actions.len() > before) {
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::highlight;

    #[test]
    fn narrow_inspector_selects_a_symbol_and_a_diagnostic_in_the_live_buffer() {
        let ctx = egui::Context::default();
        let root = Path::new("example");
        let path = root.join("main.luau");
        let source = "-- игра\nfunction update(dt)\n    crash()\nend";
        let mut docs = Documents::default();
        let mut doc = Document::loaded(&path, source.into(), None);
        doc.navigation.index = Index::build(source, Lang::Luau, &highlight(Lang::Luau, source));
        docs.docs.insert(path.clone(), doc);
        let mut problems = Problems::default();
        problems.set_runtime(Some("main.luau:3: crash"));
        let draw = |docs: &mut Documents, events| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 315.0));
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() }, |ui| {
                inspector_ui(ui, &path, root, docs, &problems, &mut actions);
            });
            out.textures_delta.clear();
            assert!(actions.is_empty(), "navigation must not reopen a document from disk");
            out.shapes
        };
        draw(&mut docs, vec![]);
        for (label, line) in [("update(dt)", 2), ("main.luau:3: crash", 3)] {
            let shapes = draw(&mut docs, vec![]);
            let pos = shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == label && s.clip_rect.contains_rect(text.visual_bounding_rect()) => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing visible source row {label}"));
            let press =
                |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
            draw(&mut docs, vec![egui::Event::PointerMoved(pos), press(true)]);
            draw(&mut docs, vec![press(false)]);
            let doc = docs.get_mut(&path).unwrap();
            assert_eq!(doc.goto.take(), Some(line));
            assert_eq!(doc.text, source);
        }
    }
}

//! The command palette (Ctrl+K) and the "Insert object" picker (Ctrl+Shift+A): one search box over a list of
//! [`Entry`]s, each of which is a workspace [`Action`]. The workspace builds the entries (commands it can run now,
//! project files, scene nodes, things to insert); this module only filters, ranks and draws them.
//!
//! Ranking is a small fuzzy match ([`fuzzy_score`]): the letters of the query in order, with bonuses for a match at
//! the start of a word and for runs of consecutive letters, so `pl` finds "Point light" before "Sample".

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Key, RichText, Sense, vec2};

use super::Action;
use super::game::Platform;
use crate::i18n::t;
use crate::theme::{
    self,
    dialog::{self, Sheet},
    icon,
};

/// What the palette is searching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Commands, files and scene nodes.
    Commands,
    /// Objects and prefabs to add to the open scene.
    Insert,
    /// Project files only.
    Files,
    /// Lines of text in the project's files.
    Text,
}

/// The group an entry is listed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Command,
    Node,
    File,
    Shape,
    Light,
    Other,
    Prefab,
    /// A line found by the text search: already filtered, in file order.
    Text,
}

impl Group {
    fn caption(self) -> &'static str {
        match self {
            Group::Command => t("palette.commands"),
            Group::Node => t("palette.nodes"),
            Group::File => t("palette.files"),
            Group::Shape => t("insert.shapes"),
            Group::Light => t("insert.lights"),
            Group::Other => t("insert.other"),
            Group::Prefab => t("insert.prefabs"),
            Group::Text => t("search.title"),
        }
    }
}

/// One line of the palette.
#[derive(Clone, Debug)]
pub struct Entry {
    pub icon: &'static str,
    pub color: Color32,
    pub label: String,
    /// Right-aligned, dim: a shortcut, a folder, a description.
    pub detail: String,
    pub group: Group,
    pub action: Action,
}

impl Entry {
    pub fn new(icon: &'static str, color: Color32, label: impl Into<String>, group: Group, action: Action) -> Self {
        Self { icon, color, label: label.into(), detail: String::new(), group, action }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
}

/// How well `needle` matches `hay`: `None` when its letters are not all in `hay` in order. Higher is better.
pub fn fuzzy_score(needle: &str, hay: &str) -> Option<i32> {
    let needle: Vec<char> = needle.trim().to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if needle.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = hay.to_lowercase().chars().collect();
    let mut score = 0;
    let mut at = 0;
    let mut last: Option<usize> = None;
    for &c in &needle {
        let found = (at..hay.len()).find(|&i| hay[i] == c)?;
        let word_start = found == 0 || !hay[found - 1].is_alphanumeric();
        score += 1;
        if word_start {
            score += 8;
        }
        match last {
            Some(l) if l + 1 == found => score += 5,
            Some(l) => score -= ((found - l - 1) as i32).min(6),
            None => score -= (found as i32).min(10),
        }
        last = Some(found);
        at = found + 1;
    }
    // Shorter labels win among equal matches ("Run" before "Run with devtools").
    Some(score * 4 - hay.len() as i32 / 8)
}

/// The entries that match the query, best first; an empty query keeps the given order.
pub fn rank(entries: &[Entry], query: &str) -> Vec<usize> {
    if query.trim().is_empty() || entries.first().is_some_and(|e| e.group == Group::Text) {
        return (0..entries.len()).collect();
    }
    let normalized = query.trim().replace('\\', "/").to_lowercase();
    let (kind, term) = crate::project_index::parts(&normalized);
    let term = term.trim_start_matches("./");
    let mut scored: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            if let Some(kind) = kind
                && (e.group != Group::File || super::file_kind(Path::new(&e.label)) != kind)
            {
                return None;
            }
            if e.group == Group::File {
                let full = if e.detail.is_empty() { e.label.to_lowercase() } else { format!("{}/{}", e.detail, e.label).to_lowercase() };
                let priority = crate::project_index::priority(&full, term);
                if priority < 2 {
                    return Some((i32::MAX - i32::from(priority), i));
                }
                if kind.is_some() || term.contains('/') {
                    return fuzzy_score(term, &full).map(|score| (score, i));
                }
            }
            // Only match a complete binding: F5 must not also offer Shift+F5 or Ctrl+F5.
            if e.group == Group::Command && !e.detail.is_empty() && e.detail.eq_ignore_ascii_case(query.trim()) {
                return Some((i32::MAX, i));
            }
            let aliases = match &e.action {
                Action::Cmd(cmd) => {
                    let other = crate::i18n::Lang::ALL.iter().map(|lang| crate::i18n::t_in(*lang, cmd.spec().label));
                    return other.filter_map(|name| fuzzy_score(query, name)).max().map(|score| (score, i));
                }
                Action::ShowTab(super::Tab::Inspector) => "inspector properties инспектор свойства",
                Action::ShowTab(super::Tab::Hierarchy) => "hierarchy scene tree иерархия дерево узлы",
                Action::ShowTab(super::Tab::Explorer) => "project assets explorer ресурсы проект",
                Action::ShowTab(super::Tab::Problems) => "problems diagnostics ошибки проблемы",
                Action::ShowTab(super::Tab::Console) => "console logs консоль журнал",
                Action::ShowTab(super::Tab::SceneView) => "scene viewport сцена",
                Action::ShowTab(super::Tab::Viewport) => "game игра",
                Action::ShowTab(super::Tab::Profiler) => "profiler профайлер",
                Action::ShowTab(super::Tab::Timeline) => "timeline sequence cutscene таймлайн катсцена анимация",
                Action::ShowTab(super::Tab::Debug) => "debug отладка",
                Action::ShowTab(super::Tab::Packages) => "packages store assets library install магазин ресурсов пакеты библиотека",
                Action::ShowTab(super::Tab::Collab) => {
                    "collaborate together multiplayer session host join invite chat совместная работа вместе сеанс пригласить чат"
                }
                Action::ShowTab(super::Tab::Git) => "git commit branch merge version control гит коммит ветка слияние версии",
                Action::ShowTab(super::Tab::Debugger) => "debugger breakpoints отладчик точки останова",
                Action::Build(Platform::Desktop) => "build export сборка",
                Action::Build(Platform::Browser) => "build export web browser html сборка браузер веб",
                Action::AddComponent => "add component добавить компонент",
                _ => "",
            };
            let label = fuzzy_score(query, &e.label).max(fuzzy_score(query, aliases));
            // Files also match by their folder; the label match counts more.
            let detail = match e.group {
                Group::File if query.contains(['/', '\\']) => {
                    let full = format!("{}/{}", e.detail, e.label);
                    fuzzy_score(&query.replace('\\', "/"), &full)
                }
                Group::File | Group::Node | Group::Prefab => fuzzy_score(query, &e.detail).map(|s| s / 2),
                _ => None,
            };
            label.max(detail).map(|s| (s, i))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i)| i).collect()
}

/// Bounded listing for the Assistant's explicit file request. The palette
/// itself uses the existing background Project index, not this directory walk.
pub fn project_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || matches!(name.as_str(), "dist" | "target" | "screenshots" | "node_modules") {
                continue;
            }
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_symlink() || engine::file_tx::is_guard_name(&name) {
                continue;
            }
            if kind.is_dir() {
                if depth < 8 {
                    dirs.push((p, depth + 1));
                }
            } else if kind.is_file() && out.len() < 5000 {
                out.push(p.strip_prefix(root).map(Path::to_path_buf).unwrap_or(p));
            }
        }
    }
    out.sort();
    out
}

/// A large project may have thousands of items. Index and rank them once, not on
/// every mouse move or frame while a running game is visible behind the sheet.
#[derive(PartialEq, Eq)]
pub(super) struct Source {
    pub index: u64,
    pub revision: Option<(PathBuf, u64)>,
    pub transport: super::game::GameState,
}

#[derive(Default)]
pub struct Palette {
    mode: Option<Mode>,
    query: String,
    scope: Option<Group>,
    selected: usize,
    focus: bool,
    source: Option<Source>,
    entries: Vec<Entry>,
    shown: Vec<usize>,
    rerank: bool,
}

impl Palette {
    pub fn open(&mut self, mode: Mode) {
        *self = Self { mode: Some(mode), focus: true, ..Default::default() };
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn mode(&self) -> Option<Mode> {
        self.mode
    }

    pub(super) fn stale(&self, source: &Source) -> bool {
        self.source.as_ref() != Some(source)
    }

    pub(super) fn refresh(&mut self, source: Source, entries: Vec<Entry>) {
        self.source = Some(source);
        self.entries = entries;
        self.rerank = true;
    }

    fn scopes(&mut self, ui: &mut egui::Ui, mode: Mode) -> bool {
        let groups: &[Group] = match mode {
            Mode::Commands => &[Group::Command, Group::Node, Group::File],
            Mode::Files | Mode::Text => return false,
            Mode::Insert => &[Group::Shape, Group::Light, Group::Other, Group::Prefab],
        };
        let mut clicked = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for scope in std::iter::once(None).chain(groups.iter().copied().map(Some)) {
                let name = scope.map_or_else(|| t("palette.all"), Group::caption);
                if ui.selectable_label(scope == self.scope, name).clicked() {
                    self.scope = scope;
                    clicked = true;
                }
            }
        });
        clicked
    }

    pub fn ui(&mut self, ctx: &egui::Context, status: Option<&str>) -> Option<Action> {
        let mode = self.mode?;
        let (glyph, title, hint) = match mode {
            Mode::Commands => (icon::COMMAND, t("palette.title"), t("palette.hint")),
            Mode::Files => (icon::SEARCH, t("cmd.quick_open"), t("palette.files_hint")),
            Mode::Text => (icon::SEARCH, t("cmd.project_search"), t("search.hint")),
            Mode::Insert => (icon::PLUS, t("insert.title"), t("insert.hint")),
        };
        let id = egui::Id::new(("palette", mode as u8));
        let result = Sheet::new(glyph, title, 580.0).show(ctx, id, |ui| {
            let before = self.query.clone();
            let focused = ctx.memory(|m| m.focused());
            let keys = ui.input(|i| {
                (
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::PageUp),
                    i.key_pressed(Key::PageDown),
                    i.key_pressed(Key::Enter),
                )
            });
            let search = theme::search_field(ui, &mut self.query, hint, ui.available_width());
            let has_keys = focused == Some(search.id);
            if self.focus {
                search.request_focus();
                self.focus = false;
            }
            ui.add_space(3.0);
            let switched = self.scopes(ui, mode);
            if switched {
                search.request_focus();
            }
            ui.add_space(3.0);
            // The input must be processed before ranking: pasting and pressing
            // Enter in one frame must not execute a command from a prior search.
            let reset = self.rerank || switched || before != self.query;
            if reset {
                self.shown = rank(&self.entries, &self.query);
                if let Some(scope) = self.scope {
                    self.shown.retain(|&i| self.entries[i].group == scope);
                }
                self.selected = 0;
                self.rerank = false;
            }
            let mut action = None;
            let count = self.shown.len();
            const ROW: f32 = 31.0;
            let row_pitch = ROW + ui.spacing().item_spacing.y;
            let height = dialog::body_height(ui, 410.0);
            let (up, down, page_up, page_down, enter) = keys;
            let navigate = has_keys && (up || down || page_up || page_down);
            if count == 0 {
                ui.add_space(8.0);
                if status.is_none() {
                    ui.label(RichText::new(t("palette.nothing")).color(theme::TEXT_DIM));
                }
                if has_keys && enter {
                    search.request_focus();
                }
            } else {
                if navigate {
                    let step = (height / row_pitch).floor().max(1.0) as usize;
                    if up {
                        self.selected = (self.selected + count - 1) % count;
                    }
                    if down {
                        self.selected = (self.selected + 1) % count;
                    }
                    if page_up {
                        self.selected = self.selected.saturating_sub(step);
                    }
                    if page_down {
                        self.selected = (self.selected + step).min(count - 1);
                    }
                }
                let mut area = egui::ScrollArea::vertical().id_salt("palette-results").max_height(height).auto_shrink([false, true]);
                if reset || navigate {
                    let offset = (self.selected as f32 + 0.5) * row_pitch - height * 0.5;
                    area = area.vertical_scroll_offset(offset.max(0.0));
                }
                area.show_rows(ui, ROW, count, |ui, rows| {
                    for row in rows {
                        let entry = &self.entries[self.shown[row]];
                        let response = entry_row(ui, entry, row == self.selected, ROW);
                        if !reset && !navigate && response.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                            self.selected = row;
                        }
                        if response.clicked() {
                            action = Some(entry.action.clone());
                        }
                    }
                });
                if has_keys && enter && !switched {
                    action = Some(self.entries[self.shown[self.selected]].action.clone());
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                let cursor = if count == 0 { 0 } else { self.selected + 1 };
                ui.label(RichText::new(format!("{cursor} / {count}")).size(12.0).color(theme::ACCENT));
                ui.add(
                    egui::Label::new(RichText::new(status.unwrap_or_else(|| t("palette.keys"))).size(12.0).color(theme::TEXT_DIM))
                        .truncate(),
                );
            });
            action
        });
        if result.as_ref().is_none_or(Option::is_some) {
            self.close();
        }
        result.flatten()
    }
}

fn entry_row(ui: &mut egui::Ui, e: &Entry, selected: bool, height: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, CornerRadius::same(3), theme::SELECT);
            painter.rect_filled(
                egui::Rect::from_min_size(rect.min + vec2(0.0, 7.0), vec2(3.0, rect.height() - 14.0)),
                CornerRadius::same(2),
                theme::ACCENT,
            );
        }
        let y = rect.center().y;
        theme::symbol(painter, egui::pos2(rect.left() + 20.0, y), e.icon, 16.0, e.color);
        let label_color = if selected { Color32::WHITE } else { theme::TEXT };
        let detail = if e.detail.is_empty() { e.group.caption() } else { &e.detail };
        let detail_galley = painter.layout_no_wrap(detail.to_owned(), FontId::proportional(12.0), theme::TEXT_DIM);
        let detail_width = detail_galley.size().x.min(rect.width() * 0.45);
        let label_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 38.0, rect.top()),
            egui::pos2(rect.right() - detail_width - 16.0, rect.bottom()),
        );
        painter.with_clip_rect(label_rect).text(
            egui::pos2(label_rect.left(), y),
            Align2::LEFT_CENTER,
            &e.label,
            FontId::proportional(14.0),
            label_color,
        );
        let detail_rect = egui::Rect::from_min_max(
            egui::pos2(rect.right() - detail_width - 10.0, rect.top()),
            egui::pos2(rect.right() - 10.0, rect.bottom()),
        );
        if e.group == Group::Command && !e.detail.is_empty() && detail_width == detail_galley.size().x {
            let chip = egui::Rect::from_center_size(detail_rect.center(), vec2(detail_width + 10., 20.));
            painter.rect_filled(chip, 3., if selected { theme::PANEL } else { theme::INPUT_BG });
            painter.rect_stroke(chip, 3., (1., theme::BORDER), egui::StrokeKind::Inside);
        }
        painter.with_clip_rect(detail_rect).galley(
            egui::pos2(detail_rect.left(), y - detail_galley.size().y * 0.5),
            detail_galley,
            theme::TEXT_DIM,
        );
    }
    if response.has_focus() {
        theme::focus_ring(ui, rect);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
        ui.strong(&e.label);
        if !e.detail.is_empty() {
            ui.label(&e.detail);
        }
    })
}

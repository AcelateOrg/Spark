//! The command palette (Ctrl+K) and the "Insert object" picker (Ctrl+Shift+A): one search box over a list of
//! [`Entry`]s, each of which is a workspace [`Action`]. The workspace builds the entries (commands it can run now,
//! project files, scene nodes, things to insert); this module only filters, ranks and draws them.
//!
//! Ranking is a small fuzzy match ([`fuzzy_score`]): the letters of the query in order, with bonuses for a match at
//! the start of a word and for runs of consecutive letters, so `pl` finds "Point light" before "Sample".

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Key, RichText, Sense, vec2};

use super::Action;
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
    if query.trim().is_empty() {
        return (0..entries.len()).collect();
    }
    let mut scored: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let label = fuzzy_score(query, &e.label);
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
            Mode::Insert => (icon::PLUS, t("insert.title"), t("insert.hint")),
        };
        let id = egui::Id::new(("palette", mode == Mode::Insert));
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
            painter.rect_filled(rect, CornerRadius::same(6), theme::SELECT);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str, group: Group) -> Entry {
        Entry::new(icon::FILE, theme::TEXT, label, group, Action::Check)
    }

    #[test]
    fn letters_must_come_in_order() {
        assert!(fuzzy_score("pl", "Point light").is_some());
        assert!(fuzzy_score("pt", "Point light").is_some_and(|s| s < fuzzy_score("pl", "Point light").unwrap()), "a gap scores less");
        assert!(fuzzy_score("lp", "Point light").is_none(), "out of order");
        assert!(fuzzy_score("xyz", "Point light").is_none());
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert_eq!(fuzzy_score("  ", "anything"), Some(0));
    }

    #[test]
    fn word_starts_and_runs_rank_first() {
        let point_light = fuzzy_score("pl", "Point light").unwrap();
        let sample = fuzzy_score("pl", "Sample").unwrap();
        assert!(point_light > sample, "{point_light} > {sample}");
        let run = fuzzy_score("run", "Run").unwrap();
        let devtools = fuzzy_score("run", "Run with devtools").unwrap();
        assert!(run > devtools, "{run} > {devtools}");
        assert!(fuzzy_score("ПЛ", "плоскость").is_some(), "Cyrillic, any case");
    }

    #[test]
    fn ranking_keeps_the_order_without_a_query_and_filters_with_one() {
        let entries = [entry("Save all", Group::Command), entry("Sphere", Group::Shape), entry("Stop", Group::Command)];
        assert_eq!(rank(&entries, ""), vec![0, 1, 2]);
        assert_eq!(rank(&entries, "sph"), vec![1]);
        assert_eq!(rank(&entries, "st")[0], 2, "Stop is the best match for 'st'");
    }

    #[test]
    fn paste_and_enter_run_only_the_new_match_in_a_large_palette() {
        let ctx = egui::Context::default();
        let mut palette = Palette::default();
        palette.open(Mode::Commands);
        let mut entries = vec![entry("Check", Group::Command); 5001];
        entries.push(
            Entry::new(icon::FILE, theme::TEXT, "порт.luau", Group::File, Action::OpenFile(PathBuf::from("src/порт.luau"))).detail("src"),
        );
        palette.refresh(Source { index: 1, revision: None, transport: super::super::game::GameState::Stopped }, entries);
        let mut draw = |events| {
            let mut action = None;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(910.7, 512.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |_| {
                if let Some(chosen) = palette.ui(&ctx, None) {
                    action = Some(chosen);
                }
                dialog::finish_frame(&ctx);
            });
            output.textures_delta.clear();
            action
        };
        assert!(draw(Vec::new()).is_none());
        assert!(draw(Vec::new()).is_none());
        let enter =
            egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let picked = draw(vec![egui::Event::Paste(r"src\ПОРТ".into()), enter]);
        assert!(matches!(picked, Some(Action::OpenFile(path)) if path == Path::new("src/порт.luau")));
        assert!(palette.mode().is_none());
    }

    #[test]
    fn files_match_by_folder_too() {
        let mut e = entry("main.luau", Group::File);
        e.detail = "src/player".into();
        assert_eq!(rank(&[e], "player"), vec![0]);
    }

    #[test]
    fn the_file_list_skips_hidden_and_generated_folders() {
        let root = std::env::temp_dir().join(format!("spark-palette-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["src", ".git", "dist"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("a.luau"), "").unwrap();
        }
        std::fs::write(root.join("main.luau"), "").unwrap();
        let files = project_files(&root);
        assert_eq!(files, vec![PathBuf::from("main.luau"), PathBuf::from("src").join("a.luau")]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

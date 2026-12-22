//! Literal matches in saved project sources. This is separate from semantic module navigation.
use super::{Action, Path, egui, t, theme};
use std::path::PathBuf;

#[derive(Default)]
struct Matches {
    lines: Vec<(PathBuf, u32, String)>,
    incomplete: bool,
}
pub(super) struct Search {
    work: Option<std::thread::JoinHandle<Matches>>,
    results: Matches,
}
impl Search {
    pub(super) fn start(ctx: &egui::Context, root: &Path, query: String) -> Self {
        let index = crate::project_index::Snapshot::read(ctx, root);
        let root = root.to_owned();
        let ctx = ctx.clone();
        let work = std::thread::Builder::new()
            .name("spark-find-in-project".into())
            .spawn(move || {
                let mut found = Matches::default();
                let Some(index) = index else {
                    found.incomplete = true;
                    return found;
                };
                found.incomplete = index.incomplete;
                let Ok(base) = root.canonicalize() else {
                    found.incomplete = true;
                    return found;
                };
                let mut sources = index.paths.iter().collect::<Vec<_>>();
                sources.sort_by_key(|path| match path.rsplit('.').next() {
                    Some("luau" | "lua" | "wgsl") => 0,
                    Some("md" | "txt") => 2,
                    _ => 1,
                });
                for path in sources {
                    let ext = Path::new(path).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
                    if !matches!(ext.as_str(), "luau" | "lua" | "wgsl" | "toml" | "json" | "scene" | "prefab" | "md" | "txt") {
                        continue;
                    }
                    let file = root.join(path);
                    if !file.canonicalize().is_ok_and(|p| p.starts_with(&base))
                        || !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= 4 * 1024 * 1024)
                    {
                        found.incomplete = true;
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&file) else {
                        found.incomplete = true;
                        continue;
                    };
                    for (i, line) in text.lines().enumerate() {
                        if line.contains(&query) {
                            if found.lines.len() == 500 {
                                found.incomplete = true;
                                return found;
                            }
                            found.lines.push((PathBuf::from(path), i as u32 + 1, line.trim().chars().take(160).collect()));
                        }
                    }
                }
                ctx.request_repaint();
                found
            })
            .ok();
        Self { work, results: Matches { incomplete: true, ..Default::default() } }
    }
    pub(super) fn busy(&self) -> bool {
        self.work.is_some()
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        if self.work.as_ref().is_some_and(|job| !job.is_finished()) {
            ui.spinner();
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(70));
            return None;
        }
        if let Some(job) = self.work.take()
            && let Ok(rows) = job.join()
        {
            self.results = rows;
        }
        let hits = &self.results.lines;
        ui.small(format!("{} · {}", t("studio.search_scope"), hits.len()));
        if self.results.incomplete {
            ui.colored_label(theme::WARN, t("studio.search_partial"));
        }
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt("saved-text")
            .max_height((ui.available_height() * 0.32).min(180.))
            .min_scrolled_height(24.)
            .show_rows(ui, 24., hits.len(), |ui, range| {
                for i in range {
                    let (file, line, text) = &hits[i];
                    let label = format!("{}:{line}   {text}", file.display());
                    if ui
                        .add_sized([ui.available_width(), 24.], egui::Button::new(&label).right_text("").truncate().frame(false))
                        .on_hover_text(label)
                        .clicked()
                    {
                        open = Some(Action::OpenAt(file.clone(), *line));
                    }
                }
            });
        open
    }
}

//! A preview of the default export, never a build or a request to save the workspace.

use super::Action;
use std::path::Path;
use std::time::Instant;

use eframe::egui::{self, RichText};
use serde::Deserialize;

use crate::i18n::{t, tf};
use crate::process::{Job, JobState};
use crate::theme::icon;

const LIMIT: usize = 100;

#[derive(Deserialize)]
struct Paths {
    count: usize,
    paths: Vec<String>,
}

#[derive(Deserialize)]
struct Selection {
    files: Paths,
    skipped_links: Paths,
}

#[derive(Deserialize)]
struct Finding {
    code: String,
    file: String,
    line: Option<u32>,
    target: Option<String>,
    cause: String,
    repair: String,
}

impl Finding {
    fn description(&self) -> (String, String) {
        let local = match (self.code.as_str(), self.target.as_deref()) {
            ("SPK-1606", Some(path)) => Some(("export.excluded", "export.include_hint", path)),
            ("SPK-1103", Some(path)) => Some(("export.missing", "export.missing_hint", path)),
            _ => None,
        };
        match local {
            Some((cause, repair, path)) => (tf(cause, &[("path", &path)]), t(repair).to_string()),
            None => (self.cause.clone(), self.repair.clone()),
        }
    }

    fn location(&self) -> String {
        match self.line {
            Some(line) => format!("{} · {}:{line}", self.code, self.file),
            None => format!("{} · {}", self.code, self.file),
        }
    }
}

#[derive(Deserialize)]
struct Report {
    ok: bool,
    exit_code: i32,
    errors: usize,
    findings: usize,
    items: Vec<Finding>,
    export_plan: Selection,
}

impl Report {
    fn parse(stdout: &str, state: JobState) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Reply {
            Unavailable { error: String },
            Plan(Report),
        }

        // Exit 1 may still contain the full selection and actionable diagnostics.
        // An older CLI, a missing plan or a crashed process must never look like a pass.
        match serde_json::from_str::<Reply>(stdout) {
            Ok(Reply::Unavailable { error }) => Err(error),
            Ok(Reply::Plan(report))
                if state == JobState::Exited(Some(report.exit_code))
                    && report.ok == (report.errors == 0)
                    && matches!((report.ok, report.exit_code), (true, 0) | (false, 1)) =>
            {
                Ok(report)
            }
            _ => Err(t("export.invalid").into()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Files,
    Links,
    Findings,
}

enum State {
    Reading(Job),
    Done(Result<Report, String>),
}

pub(super) struct Preview {
    filter: String,
    pub(super) stale: bool,
    state: State,
    section: Section,
    drafts: bool,
}

impl Preview {
    pub(super) fn new(job: Result<Job, String>, drafts: bool) -> Self {
        let state = match job {
            Ok(job) => State::Reading(job),
            Err(error) => State::Done(Err(error)),
        };
        Self { state, section: Section::Files, drafts, filter: String::new(), stale: false }
    }

    pub(super) fn loading(&self) -> bool {
        matches!(self.state, State::Reading(_))
    }

    /// The job's output stays in this dialog, never in the game log.
    pub(super) fn ui(&mut self, ui: &mut egui::Ui, clock: &Instant, root: &Path, actions: &mut Vec<Action>) -> bool {
        use crate::theme::dialog::{self, Actions, Choice};
        ui.horizontal_wrapped(|ui| {
            if self.stale {
                ui.colored_label(crate::theme::WARN, t("studio.plan_stale"));
            } else {
                ui.label(t("export.disk"));
            }
            if ui.button(t("studio.refresh_plan")).clicked() {
                actions.push(Action::PreviewExport);
            }
        });
        if matches!(actions.last(), Some(Action::PreviewExport)) {
            return true;
        }
        if self.drafts {
            ui.colored_label(ui.visuals().warn_fg_color, format!("{} {}", icon::WARN, t("export.drafts")));
        }
        let fresh = self.loading();
        if let State::Reading(job) = &mut self.state
            && let (_, Some(status)) = job.poll(clock)
        {
            let report = Report::parse(job.stdout(), status);
            if report.as_ref().is_ok_and(|r| r.findings != 0) {
                self.section = Section::Findings;
            }
            self.state = State::Done(report);
            ui.ctx().request_discard("center the completed export preview");
        }
        let State::Done(result) = &self.state else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t("export.reading"));
            });
            ui.separator();
            return ui.button(t("common.cancel")).clicked();
        };

        let previous = self.section;
        if let Ok(report) = result {
            let plan = &report.export_plan;
            if self.stale {
                ui.weak(t("export.disk"));
            } else if report.ok {
                crate::theme::panel_header(ui, icon::CHECK, t("export.valid"), "", crate::theme::OK);
            } else {
                ui.colored_label(ui.visuals().error_fg_color, tf("export.blocked", &[("count", &report.errors)]));
            }
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.section, Section::Files, tf("export.files", &[("count", &plan.files.count)]));
                ui.selectable_value(&mut self.section, Section::Links, tf("export.links", &[("count", &plan.skipped_links.count)]));
                ui.selectable_value(&mut self.section, Section::Findings, tf("export.findings", &[("count", &report.findings)]));
            });
        }
        ui.separator();
        let search = crate::theme::search_field(ui, &mut self.filter, t("studio.output_filter"), ui.available_width());
        let filter = self.filter.trim().to_lowercase();
        let mut scroll = egui::ScrollArea::vertical()
            .min_scrolled_height(20.)
            .id_salt("export-results")
            .auto_shrink([false, result.is_err()])
            .max_height(dialog::body_height(ui, 384.0));
        if search.changed() || fresh || previous != self.section {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let before = actions.len();
        match result {
            Ok(report) => report.list(scroll, ui, self.section, root, actions, &filter),
            Err(error) => {
                scroll.show(ui, |ui| {
                    ui.colored_label(ui.visuals().error_fg_color, t("export.unavailable"));
                    text(ui, error);
                });
            }
        }
        Actions::new(t("dialog.done")).required().show(ui) == Choice::Primary || actions.len() > before
    }
}

fn text(ui: &mut egui::Ui, value: &str) {
    ui.add(egui::Label::new(value).wrap().selectable(true));
}

impl Report {
    fn list(&self, scroll: egui::ScrollArea, ui: &mut egui::Ui, section: Section, root: &Path, actions: &mut Vec<Action>, filter: &str) {
        let paths = match section {
            Section::Files => Some(&self.export_plan.files),
            Section::Links => Some(&self.export_plan.skipped_links),
            Section::Findings => None,
        };
        let (count, shown) = paths.map_or((self.findings, self.items.len()), |p| (p.count, p.paths.len()));
        let shown = if paths.is_some() { shown } else { shown.min(LIMIT) };
        if count == 0 {
            ui.label(t("export.empty"));
        } else if count > shown {
            ui.strong(tf("export.truncated", &[("shown", &shown), ("count", &count)]));
        }
        if let Some(paths) = paths {
            let matches: Vec<_> = paths.paths.iter().filter(|p| filter.is_empty() || p.to_lowercase().contains(filter)).collect();
            if matches.is_empty() {
                crate::theme::empty_state(ui, icon::FOLDER, t(if count == 0 { "sections.empty_export" } else { "export.empty" }));
                return;
            }
            let height = ui.spacing().interact_size.y.max(24.);
            scroll.show_rows(ui, height, matches.len(), |ui, rows| {
                for &path in &matches[rows] {
                    if section == Section::Files {
                        let (glyph, _) = super::explorer::path_icon(Path::new(path));
                        let button = egui::Button::new(RichText::new(format!("{glyph}   {path}")).color(crate::theme::TEXT))
                            .right_text(icon::FOLDER_OPEN)
                            .frame(false)
                            .truncate();
                        if ui
                            .add_sized([ui.available_width(), height], button)
                            .on_hover_text(format!("{}: {path}", t("export.locate")))
                            .clicked()
                            && let Ok(file) = engine::vfs::jail(root, path)
                        {
                            actions.push(Action::Locate(file));
                        }
                    } else {
                        ui.add_sized([ui.available_width(), height], egui::Label::new(path).truncate()).on_hover_text(path);
                    }
                }
            });
        } else {
            if count == 0 {
                crate::theme::empty_state(ui, icon::CHECK, t("sections.no_findings"));
                return;
            }
            scroll.show(ui, |ui| {
                for (index, item) in self
                    .items
                    .iter()
                    .take(shown)
                    .filter(|i| filter.is_empty() || format!("{} {:?}", i.location(), i.description()).to_lowercase().contains(filter))
                    .enumerate()
                {
                    if index > 0 {
                        ui.separator();
                    }
                    ui.add(egui::Label::new(RichText::new(item.location()).strong()).wrap().selectable(true));
                    let (cause, repair) = item.description();
                    text(ui, &cause);
                    text(ui, &tf("export.repair", &[("repair", &repair)]));
                    ui.horizontal_wrapped(|ui| {
                        if let Ok(source) = engine::vfs::jail(root, &item.file)
                            && super::explorer::is_text_file(&source)
                            && ui.button(format!("{}  {}", icon::CODE, t("export.source"))).clicked()
                        {
                            actions.push(Action::OpenAt(source, item.line.unwrap_or(1)));
                        }
                        if item.code == "SPK-1606" {
                            if let Some(target) = item.target.as_deref().and_then(|path| engine::vfs::jail(root, path).ok())
                                && ui.button(format!("{}  {}", icon::SEARCH, t("export.locate"))).clicked()
                            {
                                actions.push(Action::Locate(target));
                            }
                            if ui.button(t("export.manifest")).clicked() {
                                actions.push(Action::OpenAt(root.join("game.toml"), 1));
                            }
                        }
                    });
                }
            });
        }
    }
}

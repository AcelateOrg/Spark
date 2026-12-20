//! A single review of the exact dirty paths for any explicit disk-backed run.
//! Save-on-run is the default choice, not a way around conflicts or draft recovery.
use super::{Action, Dialog, Workspace};
use crate::i18n::t;
use crate::theme::dialog::{self, Actions, Choice};
use crate::toasts::Toasts;
use eframe::egui;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Play,
    First,
    Snapshot,
    Restart,
    External,
    Reload,
    Check,
    Build,
}

impl Target {
    fn from_action(action: &Action, playing: bool) -> Option<Self> {
        Some(match action {
            Action::TogglePlay if !playing => Self::Play,
            Action::FirstFrame if !playing => Self::First,
            Action::ReloadViewport if playing => Self::Restart,
            Action::ReloadViewport => Self::Snapshot,
            Action::Run | Action::Restart => Self::External,
            Action::Reload => Self::Reload,
            Action::Check => Self::Check,
            Action::Build => Self::Build,
            _ => return None,
        })
    }

    fn action(self) -> Action {
        match self {
            Self::Play => Action::TogglePlay,
            Self::First => Action::FirstFrame,
            Self::Restart | Self::Snapshot => Action::ReloadViewport,
            Self::External => Action::Run,
            Self::Reload => Action::Reload,
            Self::Check => Action::Check,
            Self::Build => Action::Build,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LaunchReview {
    target: Target,
    pub(super) files: Vec<PathBuf>,
    pub(super) save: bool,
}

impl LaunchReview {
    pub(super) fn title(&self) -> &'static str {
        t(match self.target {
            Target::Play => "game.run",
            Target::First => "game.first_frame",
            Target::Snapshot => "viewport.capture",
            Target::Restart => "game.restart",
            Target::External => "game.run_devtools",
            Target::Reload => "game.reload",
            Target::Check => "game.check",
            Target::Build => "game.build",
        })
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, root: &Path, actions: &mut Vec<Action>) -> bool {
        dialog::body(ui, 280., |ui| {
            if self.target == Target::Snapshot {
                ui.label(t("viewport.capture_hint"));
            }
            if self.target == Target::Build {
                self.save = true;
            } else {
                ui.radio_value(&mut self.save, true, t("studio.save_run"));
                ui.radio_value(&mut self.save, false, t("studio.disk"));
            }
            ui.strong(t(if self.save { "launch.will_save" } else { "launch.from_disk" }));
            if !self.save {
                ui.label(t("launch.excluded"));
            }
            for path in &self.files {
                ui.add(egui::Label::new(path.strip_prefix(root).unwrap_or(path).display().to_string()).wrap());
            }
        });
        let confirm = if self.target == Target::Build { t("studio.save_build") } else { self.title() };
        match Actions::new(confirm).show(ui) {
            Choice::Primary => actions.push(Action::ConfirmLaunch(self.clone())),
            Choice::Cancel => {}
            Choice::Secondary | Choice::None => return false,
        }
        true
    }
}

impl Workspace {
    pub(super) fn review_launch(&mut self, action: Action, default_save: bool) -> Option<(Action, bool)> {
        let (action, prior) = match action {
            Action::ConfirmLaunch(review) => (review.target.action(), Some(review)),
            action => (action, None),
        };
        let Some(target) = Target::from_action(&action, self.viewport.play_active()) else {
            // A confirmed Play must never toggle a session that started behind the sheet.
            return prior.is_none().then_some((action, default_save));
        };
        if self.dialog.is_some() || prior.as_ref().is_some_and(|p| p.target != target) {
            return None;
        }
        if target == Target::Check && self.game.is_checking() {
            return Some((action, default_save));
        }
        let mut files: Vec<_> = self.docs.iter().filter(|d| d.is_dirty()).map(|d| d.path.clone()).collect();
        if let Some(scene) = self.scene.as_ref().filter(|s| s.is_dirty() || self.material_preview.pending()) {
            files.push(scene.path().to_owned());
        }
        if files.is_empty() {
            return Some((action, default_save));
        }
        files.sort();
        files.dedup();
        if let Some(previous) = prior
            && files == previous.files
        {
            return Some((action, previous.save));
        }
        // A newly dirty tab was never offered for saving. Ask again for the new set.
        self.open_dialog(Dialog::Launch(LaunchReview { target, files, save: target == Target::Build || default_save }));
        None
    }

    pub(super) fn prepare_play(&mut self, save: bool, toasts: &mut Toasts) -> bool {
        if !save {
            return true;
        }
        if self.docs.iter().any(|d| d.is_dirty() && d.has_recovery()) {
            toasts.warning(t("code_tools.resolve_first"));
            return false;
        }
        self.save_all(toasts)
    }
}

//! What the Git panel asks of the window: saved documents, words about the result, colors in the project tree.

use eframe::egui;

use super::super::{Tab, Workspace, tab_visible};
use super::run::{Kind, Task};
use crate::i18n::t;
use crate::toasts::Toasts;

impl Workspace {
    pub(in crate::workspace) fn git_task(&mut self, task: Task, toasts: &mut Toasts) {
        // Git works with the files: what is only in an open document would be left behind or overwritten.
        if task.needs_saved() && self.has_unsaved() && !self.save_all(toasts) {
            return;
        }
        self.git.queue.push(task);
    }

    /// Once per frame, before anything is drawn.
    pub(in crate::workspace) fn poll_git(&mut self, ctx: &egui::Context, toasts: &mut Toasts) {
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)))) {
            self.git.touch();
        }
        let (done, changed) = self.git.poll();
        if changed {
            self.explorer.marks = self.git.marks(&self.project.root);
        }
        for answer in done {
            let conflicts = answer.status.iter().flatten().any(|s| s.files.iter().any(|f| f.kind == Kind::Conflict));
            match (&answer.task, &answer.result) {
                (Task::Pull | Task::Merge(_), _) if conflicts => {
                    toasts.warning(t("git.conflicts"));
                    self.show_tab(Tab::Git);
                }
                (_, Err(_)) => {
                    toasts.error(t("git.failed"));
                    self.show_tab(Tab::Git);
                }
                (Task::Commit { .. }, _) => toasts.success(t("git.done_commit")),
                (Task::Pull, _) => toasts.success(t("git.done_pull")),
                (Task::Push, _) => toasts.success(t("git.done_push")),
                _ => {}
            }
        }
        if self.git.due(tab_visible(&self.dock, &Tab::Git)) && crate::os::has_git() {
            self.git.queue.push(Task::Refresh);
        }
        if !self.git.queue.is_empty() {
            self.git.start(&self.project.root, ctx);
        }
    }
}

//! The workspace side of [`crate::extensions`]: when they run, their menu, and what they ask for.

use eframe::egui;

use super::{Action, Dialog, Tab, Workspace};
use crate::extensions::{self, Request};
use crate::i18n::{t, tf};
use crate::process::{JobKind, editor_line};
use crate::theme::{self, icon};
use crate::toasts::{Kind, Toasts};

impl Workspace {
    /// Once a frame, before anything is drawn.
    pub(super) fn run_extensions(&mut self, ctx: &egui::Context, toasts: &mut Toasts) -> Vec<Action> {
        if self.extensions.asks()
            && self.dialog.is_none()
            && !self.extensions_asked
            && std::env::var_os("SPARK_EDITOR_SCREENSHOT").is_none()
        {
            self.extensions_asked = true;
            self.open_dialog(Dialog::Extensions(self.extensions.files().to_vec()));
        }
        if let Some(next) = self.extensions.tick(&mut self.scene, self.viewport.play_active()) {
            ctx.request_repaint_after(next);
        }
        self.extensions.settings(&mut self.local.state.extension_settings);
        let mut actions = Vec::new();
        for request in self.extensions.take() {
            match request {
                Request::Toast(kind, text) => toasts.push(kind, text),
                Request::Log(level, text) => self.console.push(editor_line(JobKind::Run, level, text, &self.clock)),
                Request::Open(path, Some(line)) => actions.push(Action::OpenAt(path, line)),
                Request::Open(path, None) => actions.push(Action::OpenFile(path)),
                Request::Save => actions.push(Action::SaveAll),
                Request::Play(play) => {
                    if play != self.viewport.play_active() {
                        actions.push(Action::TogglePlay);
                    }
                }
            }
        }
        actions
    }

    pub(super) fn trust_extensions(&mut self, yes: bool) {
        self.local.state.extensions = Some(yes);
        self.extensions.trust(yes, &self.local.state.extension_settings);
    }

    pub(super) fn reload_extensions(&mut self, toasts: &mut Toasts) {
        self.extensions.reload(&self.local.state.extension_settings);
        toasts.push(Kind::Info, tf("extensions.reloaded", &[("count", &self.extensions.files().len())]));
    }

    pub(super) fn new_extension(&mut self) {
        let dir = self.project.root.join("tools");
        let name = (1..)
            .map(|n| if n == 1 { format!("my_tool{}", extensions::SUFFIX) } else { format!("my_tool_{n}{}", extensions::SUFFIX) })
            .find(|name| !dir.join(name).exists())
            .unwrap_or_default();
        // Writing an extension by hand is an answer to the question whether they may run.
        if self.extensions.files().is_empty() {
            self.trust_extensions(true);
        }
        self.open_dialog(Dialog::NewFile { dir, name, error: None });
    }

    pub(super) fn extensions_menu(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let mut item = |ui: &mut egui::Ui, glyph: &str, label: &str, keys: &str, enabled: bool, action: Action| {
            if theme::menu_action(ui, glyph, label, keys, enabled).clicked() {
                actions.push(action);
                ui.close();
            }
        };
        ui.set_min_width(210.);
        let commands = self.extensions.commands();
        for command in commands.iter().filter(|c| c.group.is_none()) {
            item(ui, command.icon, &command.key.1, &command.keys, true, Action::ExtensionCommand(command.key.clone()));
        }
        let mut groups: Vec<&str> = commands.iter().filter_map(|c| c.group.as_deref()).collect();
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            ui.menu_button(group, |ui| {
                ui.set_min_width(190.);
                for command in commands.iter().filter(|c| c.group.as_deref() == Some(group)) {
                    item(ui, command.icon, &command.key.1, &command.keys, true, Action::ExtensionCommand(command.key.clone()));
                }
            });
        }
        let panels = self.extensions.panels();
        if !commands.is_empty() && !panels.is_empty() {
            ui.separator();
        }
        for (key, glyph, title) in &panels {
            item(ui, glyph, title, "", true, Action::ShowTab(Tab::Extension(key.clone())));
        }
        if !commands.is_empty() || !panels.is_empty() {
            ui.separator();
        }
        item(ui, icon::PLUS, t("extensions.new"), "", true, Action::NewExtension);
        let found = !self.extensions.files().is_empty();
        if self.extensions.running() {
            item(ui, icon::RELOAD, t("extensions.reload"), "", found, Action::ReloadExtensions);
        }
        if found {
            let (glyph, label) =
                if self.extensions.running() { (icon::STOP, t("extensions.disable")) } else { (icon::RUN, t("extensions.enable")) };
            item(ui, glyph, label, "", true, Action::TrustExtensions(!self.extensions.running()));
            ui.menu_button(t("extensions.files"), |ui| {
                for file in self.extensions.files() {
                    item(ui, icon::SCRIPT, file, "", true, Action::OpenFile(self.project.root.join(file)));
                }
            });
        }
    }

    /// Steps of a screenshot run: `extensions` lets them run, `panel:<title>` and `command:<name>` use them.
    pub(super) fn extension_step(&mut self, step: &str) {
        if step == "extensions" {
            self.trust_extensions(true);
        } else if step == "extensions_ask" {
            self.open_dialog(Dialog::Extensions(self.extensions.files().to_vec()));
        } else if let Some(title) = step.strip_prefix("panel:") {
            if let Some((key, ..)) = self.extensions.panels().into_iter().find(|p| p.2 == title) {
                self.show_tab(Tab::Extension(key));
            }
        } else if let Some(name) = step.strip_prefix("command:")
            && let Some(command) = self.extensions.commands().into_iter().find(|c| c.key.1 == name)
        {
            self.extensions.run(&command.key, self.scene.as_mut());
        }
    }
}

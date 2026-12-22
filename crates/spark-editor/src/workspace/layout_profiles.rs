//! View → Panel layouts. Choosing a layout and changing the catalog are separate
//! commands: applying never writes files, and deleting never resets the workspace.
mod dock;
mod fit;

use eframe::egui::{self, RichText, Ui, vec2};

use super::{Action, Dialog, Workspace, dialogs};
use crate::app::AppAction;
use crate::i18n::{t, tf};
use crate::settings::Settings;
use crate::theme::{
    self,
    dialog::{self, Actions, Choice, Sheet},
    icon,
};
use crate::toasts::Toasts;

pub(super) use fit::Fit;

pub(super) fn menu(ui: &mut Ui, profiles: &toml::Table, current: Option<&toml::Value>, actions: &mut Vec<Action>) {
    let mut command = None;
    ui.set_max_width(288.0);
    ui.add(egui::Label::new(RichText::new(t("layouts.scope")).small().color(theme::TEXT_DIM)).wrap());
    if !profiles.is_empty() {
        if current.is_some_and(|snapshot| !profiles.values().any(|p| p == snapshot)) {
            ui.small(t("studio.layout_custom"));
        }
        egui::ScrollArea::vertical().id_salt("saved-layouts").max_height(190.0).auto_shrink([false, true]).show(ui, |ui| {
            for name in profiles.keys() {
                let active = current.is_some() && current == profiles.get(name);
                if ui.add(egui::Button::selectable(active, name).truncate()).on_hover_text(name).clicked() {
                    command = Some(Action::ApplyLayout(name.clone()));
                }
            }
        });
        ui.separator();
    }
    if ui.button(t("layouts.save_as")).clicked() {
        command = Some(Action::SaveLayoutAs);
    }
    if !profiles.is_empty() && ui.button(t("layouts.manage")).clicked() {
        command = Some(Action::ManageLayouts);
    }
    ui.separator();
    if ui.button(t("menu.reset_layout")).clicked() {
        command = Some(Action::ResetLayout);
    }
    if let Some(action) = command {
        actions.push(action);
        ui.close();
    }
}

pub(super) enum Form {
    List,
    Name { old: Option<String>, value: String, focus: bool },
    Replace(String),
    Delete(String),
}

impl Form {
    pub(super) fn open(create: bool) -> Self {
        if create { Self::Name { old: None, value: String::new(), focus: true } } else { Self::List }
    }

    pub(super) fn sheet(&self) -> Sheet {
        let basic = |title| Sheet::new(icon::LAYOUT, title, 510.0).context(t("layouts.scope"));
        match self {
            Self::List => basic(t("layouts.title")),
            Self::Name { old, .. } => basic(if old.is_some() { t("layouts.rename") } else { t("layouts.save") }),
            Self::Delete(name) => Sheet::new(icon::TRASH, t("layouts.delete"), 452.0).warning().context(name),
            Self::Replace(name) => Sheet::new(icon::SAVE, t("layouts.replace"), 452.0).warning().context(name),
        }
    }

    fn name_error(profiles: &toml::Table, value: &str, old: Option<&str>) -> Option<&'static str> {
        let folded = value.to_lowercase();
        if value.is_empty() || value.chars().count() > 48 || value.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')) {
            Some(t("layouts.bad_name"))
        } else if profiles.keys().any(|key| Some(key.as_str()) != old && key.to_lowercase() == folded) {
            Some(t("layouts.taken"))
        } else {
            None
        }
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, settings: &Settings, actions: &mut Vec<Action>, current: Option<&toml::Value>) -> bool {
        // A scrolled catalog and the following name field should not share scroll or keyboard state.
        let page = std::mem::discriminant(&*self);
        ui.push_id(page, |ui| self.page(ui, &settings.layout_profiles, actions, current)).inner
    }

    fn page(&mut self, ui: &mut Ui, profiles: &toml::Table, actions: &mut Vec<Action>, current: Option<&toml::Value>) -> bool {
        let choice = match self {
            Self::List => {
                let mut next = None;
                let mut selected = None;
                dialog::body(ui, 300.0, |ui| {
                    for key in profiles.keys() {
                        ui.push_id(key, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let title = (ui.available_width() - theme::command_width(ui, t("preferences.apply")) - 96.0).max(28.0);
                                let row = ui.add_sized(vec2(title, 28.0), egui::Button::new(key).truncate()).on_hover_text(key);
                                let apply = ui.button(t("preferences.apply"));
                                if row.clicked() || apply.clicked() {
                                    selected = Some(key.clone());
                                }
                                if theme::icon_button(ui, icon::TEXT_T, false, t("layouts.rename")).clicked() {
                                    next = Some(Self::Name { old: Some(key.clone()), value: key.clone(), focus: true });
                                }
                                if theme::icon_button(ui, icon::SAVE, false, t("layouts.replace")).clicked() {
                                    next = Some(Self::Replace(key.clone()));
                                }
                                if theme::tool_button(ui, icon::TRASH, "", theme::ERROR, t("layouts.delete")).clicked() {
                                    next = Some(Self::Delete(key.clone()));
                                }
                            });
                        });
                    }
                });
                let choice = Actions::new(t("layouts.save_as")).show(ui);
                if let Some(key) = selected {
                    actions.push(Action::ApplyLayout(key));
                    return true;
                }
                if choice == Choice::Primary {
                    next = Some(Self::open(true));
                }
                if let Some(form) = next {
                    *self = form;
                    ui.ctx().request_repaint();
                }
                return choice == Choice::Cancel;
            }
            Self::Name { old, value, focus } => {
                let mut enabled = false;
                let enter = dialog::body(ui, 190.0, |ui| {
                    if let Some(snapshot) = old.as_ref().and_then(|key| profiles.get(key)).or(current) {
                        dock::preview(ui, snapshot);
                    }
                    let label = ui.label(t("layouts.name"));
                    let field = dialogs::name_field(ui, value, std::mem::take(focus), false).labelled_by(label.id);
                    let name = value.trim();
                    let error = Self::name_error(profiles, name, old.as_deref());
                    enabled = error.is_none() && old.as_deref() != Some(name);
                    if let Some(message) = error.filter(|_| !value.is_empty()) {
                        ui.add(egui::Label::new(RichText::new(message).color(theme::ERROR)).wrap());
                    } else {
                        ui.add(egui::Label::new(RichText::new(t("layouts.hint")).color(theme::TEXT_DIM)).wrap());
                    }
                    field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                });
                let label = if old.is_some() { t("dialog.rename_ok") } else { t("dialog.save") };
                match Actions::new(label).enabled(enabled).show(ui) {
                    Choice::None if enabled && enter => Choice::Primary,
                    other => other,
                }
            }
            Self::Delete(name) | Self::Replace(name) => {
                let name = name.clone();
                let deleting = matches!(self, Self::Delete(_));
                let message = if deleting {
                    tf("layouts.delete_confirm", &[("name", &name)])
                } else {
                    tf("layouts.replace_confirm", &[("name", &name)])
                };
                dialog::body(ui, 190.0, |ui| {
                    if let Some(snapshot) = profiles.get(&name) {
                        dock::preview(ui, snapshot);
                    }
                    ui.add(egui::Label::new(message).wrap());
                });
                if deleting {
                    Actions::new(t("layouts.delete")).destructive().show(ui)
                } else {
                    Actions::new(t("layouts.replace_ok")).show(ui)
                }
            }
        };
        if choice == Choice::Primary {
            // The dispatch path checks that the dialog survived Escape or a backdrop click.
            actions.push(Action::ConfirmLayout);
        }
        choice == Choice::Cancel
    }
}

impl Workspace {
    pub(super) fn confirm_layout(&mut self, settings: &mut Settings, toasts: &mut Toasts) -> Option<AppAction> {
        let Some(Dialog::Layouts(form)) = &self.dialog else { return None };
        let profiles = &mut settings.layout_profiles;
        match form {
            Form::List => return None,
            Form::Delete(key) => {
                profiles.remove(key)?;
            }
            Form::Name { old: Some(old), value, .. } => {
                let key = value.trim();
                if Form::name_error(profiles, key, Some(old)).is_some() {
                    return None;
                }
                let profile = profiles.remove(old)?;
                profiles.insert(key.to_owned(), profile);
            }
            Form::Name { old: None, value, .. } | Form::Replace(value) => {
                let key = value.trim();
                if matches!(form, Form::Replace(_)) {
                    profiles.get(key)?;
                } else if Form::name_error(profiles, key, None).is_some() {
                    return None;
                }
                let Some(profile) = self.layout_snapshot() else {
                    toasts.warning(t("layouts.unsupported"));
                    return None;
                };
                profiles.insert(key.to_owned(), profile);
            }
        }
        self.dialog = None;
        Some(AppAction::SettingsChanged)
    }
}

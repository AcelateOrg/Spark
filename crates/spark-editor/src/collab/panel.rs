//! The "Collaborate" panel.

use eframe::egui::{self, RichText};
use spark_collab::State;

use super::{Collab, Deed, colour, state_text};
use crate::i18n::{t, tf};
use crate::scene::document::SceneDocument;
use crate::settings::Settings;
use crate::theme::{self, icon};

impl Collab {
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, settings: &Settings, doc: Option<&SceneDocument>) -> Option<Deed> {
        self.fill(settings);
        if self.live.is_none() {
            return self.start_ui(ui);
        }
        self.unread = 0;
        let mut deed = None;
        let wide = ui.available_width() > 620.0;
        if wide {
            let half = (ui.available_width() * 0.46).clamp(280.0, 520.0);
            egui::Panel::left("collab-people")
                .default_size(half)
                .size_range(240.0..=800.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin { right: 8, ..Default::default() }))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.people_ui(ui, doc, &mut deed));
                });
            egui::CentralPanel::default()
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 8, ..Default::default() }))
                .show(ui, |ui| self.chat_ui(ui, &mut deed));
        } else {
            self.people_ui(ui, doc, &mut deed);
            ui.separator();
            self.chat_ui(ui, &mut deed);
        }
        deed
    }

    fn start_ui(&mut self, ui: &mut egui::Ui) -> Option<Deed> {
        let mut deed = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if let Some(text) = &self.farewell {
                ui.add(egui::Label::new(RichText::new(text).color(theme::INFO)).wrap());
                ui.add_space(4.0);
            }
            self.error_line(ui);
            ui.add(egui::Label::new(RichText::new(t("collab.intro")).color(theme::TEXT_DIM)).wrap());
            ui.add_space(6.0);
            ui.set_max_width(ui.available_width().min(1100.0));
            // Side by side both ways fit into the drawer without scrolling.
            if ui.available_width() > 800.0 {
                ui.spacing_mut().item_spacing.x = 24.0;
                ui.columns(2, |columns| {
                    for (i, ui) in columns.iter_mut().enumerate() {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        // Columns stretch what is in them; here everything keeps its own width.
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| match i {
                            0 => self.host_ui(ui, &mut deed),
                            _ => self.join_ui(ui, &mut deed),
                        });
                    }
                });
            } else {
                self.host_ui(ui, &mut deed);
                ui.add_space(8.0);
                self.join_ui(ui, &mut deed);
            }
        });
        deed
    }

    fn host_ui(&mut self, ui: &mut egui::Ui, deed: &mut Option<Deed>) {
        theme::subsection(ui, t("collab.host_title"));
        theme::form_row(ui, t("collab.name"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.form.name).desired_width(240.0).char_limit(40));
        });
        theme::form_row(ui, t("collab.password"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.form.password).desired_width(240.0).char_limit(64));
        });
        // Rarely needed: the settings that are there fit most people.
        let open = self.form.network;
        let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
        let title = RichText::new(format!("{caret}  {}", t("collab.network"))).color(theme::TEXT_DIM);
        if ui.add(egui::Button::new(title).frame(false)).clicked() {
            self.form.network = !open;
        }
        if open {
            self.network_ui(ui);
        }
        ui.add_space(2.0);
        if ui.add(theme::primary_button(t("collab.host"))).clicked() {
            *deed = Some(Deed::Host);
        }
    }

    fn network_ui(&mut self, ui: &mut egui::Ui) {
        theme::form_row(ui, t("collab.port"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.form.port).desired_width(80.0).char_limit(5)).on_hover_text(t("collab.port_hint"));
        });
        theme::form_row(ui, t("collab.local"), |ui| {
            theme::switch(ui, &mut self.form.local, false, "", t("collab.local")).on_hover_text(t("collab.local_hint"));
        });
        if self.form.local {
            return;
        }
        theme::form_row(ui, t("collab.open_port"), |ui| {
            theme::switch(ui, &mut self.form.open_port, false, "", t("collab.open_port")).on_hover_text(t("collab.open_port_hint"));
        });
        theme::form_row(ui, t("collab.server"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.form.server).desired_width(240.0).hint_text("host:7790").char_limit(200))
                .on_hover_text(t("collab.server_hint"));
        });
    }

    fn join_ui(&mut self, ui: &mut egui::Ui, deed: &mut Option<Deed>) {
        theme::subsection(ui, t("collab.join_title"));
        theme::form_row(ui, t("collab.invite"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.form.invite).desired_width(f32::INFINITY).hint_text("spark-collab://…"));
        });
        ui.add(egui::Label::new(RichText::new(t("collab.join_hint")).color(theme::TEXT_DIM)).wrap());
        ui.add_space(2.0);
        if ui.add_enabled(!self.form.invite.trim().is_empty(), theme::primary_button(t("collab.join"))).clicked() {
            *deed = Some(Deed::Join);
        }
    }

    fn error_line(&self, ui: &mut egui::Ui) {
        if let Some(error) = &self.form.error {
            ui.add(egui::Label::new(RichText::new(error).color(theme::ERROR)).wrap().selectable(true));
            ui.add_space(4.0);
        }
    }

    fn people_ui(&mut self, ui: &mut egui::Ui, doc: Option<&SceneDocument>, deed: &mut Option<Deed>) {
        let Some(live) = &self.live else { return };
        ui.horizontal(|ui| {
            let tint = match live.state {
                State::Ready => theme::OK,
                State::Offline => theme::ERROR,
                _ => theme::WARN,
            };
            theme::symbol_label(ui, icon::PEOPLE, 16.0, tint);
            ui.label(RichText::new(state_text(&live.state)).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = t(if live.hosting { "collab.stop" } else { "collab.leave" });
                if ui.button(label).clicked() {
                    *deed = Some(Deed::Leave);
                }
            });
        });
        if let State::Receiving { done, all } = live.state {
            ui.add(egui::ProgressBar::new(done as f32 / all.max(1) as f32).desired_height(6.0));
        }
        let role = if live.hosting { t("collab.you_host") } else { t("collab.you_joined") };
        ui.add(egui::Label::new(RichText::new(role).color(theme::TEXT_DIM)).wrap());
        if live.invite.is_some() {
            ui.horizontal_wrapped(|ui| {
                if theme::command_button(ui, icon::COPY, t("collab.copy_invite"), false, t("collab.copy_hint")).clicked() {
                    *deed = Some(Deed::CopyInvite);
                }
            });
            if !self.form.local {
                let (tint, text) = reach_text(&live.reach);
                ui.add(egui::Label::new(RichText::new(text).color(tint)).wrap());
                // What failed, also when another way is open.
                let failed = [&live.reach.router, &live.reach.server];
                for why in failed.into_iter().filter_map(|r| r.as_ref()?.as_ref().err()) {
                    ui.add(egui::Label::new(RichText::new(why).color(theme::TEXT_FAINT)).wrap().selectable(true));
                }
            }
        }
        ui.add_space(6.0);
        theme::subsection(ui, t("collab.people"));
        for person in &live.people {
            let presence = live.presence.get(&person.id).map(|(p, _)| p);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 5.0, colour(person.colour));
                let me = person.id == live.me;
                let name = if me { format!("{} {}", person.name, t("collab.you")) } else { person.name.clone() };
                ui.label(RichText::new(name).color(theme::TEXT));
                if let Some(scene) = presence.and_then(|p| p.scene.as_deref()) {
                    let short = scene.rsplit('/').next().unwrap_or(scene);
                    ui.add(egui::Label::new(RichText::new(short).color(theme::TEXT_FAINT)).truncate()).on_hover_text(scene);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if me {
                        return;
                    }
                    if live.hosting && theme::icon_button(ui, icon::CLOSE, false, t("collab.kick")).clicked() {
                        *deed = Some(Deed::Kick(person.id));
                    }
                    let seen = presence.is_some_and(|p| p.camera.is_some());
                    ui.add_enabled_ui(seen, |ui| {
                        let on = self.follow == Some(person.id);
                        if theme::icon_button(ui, icon::EYE, on, t("collab.follow")).clicked() {
                            *deed = Some(Deed::Follow(person.id));
                        }
                        if theme::icon_button(ui, icon::CAMERA, false, t("collab.visit")).clicked() {
                            *deed = Some(Deed::Visit(person.id));
                        }
                    });
                });
            });
        }
        let Some(doc) = doc.filter(|d| d.is_shared()) else { return };
        ui.add_space(6.0);
        theme::subsection(ui, t("collab.document"));
        let waiting = doc.unconfirmed();
        if waiting > 0 && live.state == State::Offline {
            ui.label(RichText::new(tf("collab.waiting", &[("count", &waiting)])).color(theme::WARN));
        }
        let chosen = doc.selection();
        let locked = !chosen.is_empty() && chosen.iter().all(|id| doc.locked_by_me(id));
        ui.add_enabled_ui(!chosen.is_empty(), |ui| {
            let (glyph, label) = if locked { (icon::LOCK, "collab.unlock") } else { (icon::LOCK_OPEN, "collab.lock") };
            if theme::command_button(ui, glyph, t(label), locked, t("collab.lock_hint")).clicked() {
                *deed = Some(Deed::Lock(!locked));
            }
        });
    }

    fn chat_ui(&mut self, ui: &mut egui::Ui, deed: &mut Option<Deed>) {
        let row = 30.0;
        let height = (ui.available_height() - row).max(60.0);
        egui::ScrollArea::vertical().auto_shrink(false).max_height(height).stick_to_bottom(true).show(ui, |ui| {
            if self.chat.is_empty() {
                ui.label(RichText::new(t("collab.chat_empty")).color(theme::TEXT_FAINT));
            }
            for line in &self.chat {
                ui.horizontal_wrapped(|ui| match &line.who {
                    Some((name, tint)) => {
                        ui.label(RichText::new(name).color(*tint).strong());
                        ui.add(egui::Label::new(&line.text).wrap().selectable(true));
                    }
                    None => _ = ui.label(RichText::new(&line.text).color(theme::TEXT_FAINT)),
                });
            }
        });
        ui.horizontal(|ui| {
            let field = egui::TextEdit::singleline(&mut self.message).hint_text(t("collab.say")).char_limit(1000);
            let field = ui.add_sized([ui.available_width() - 34.0, 24.0], field);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let sent = theme::icon_button(ui, icon::SEND, false, t("collab.send")).clicked();
            if (enter || sent) && !self.message.trim().is_empty() {
                *deed = Some(Deed::Say(std::mem::take(&mut self.message)));
                field.request_focus();
            }
        });
    }

    /// The form of the welcome screen: receives a project into a folder. `None` = still at it.
    pub(crate) fn receive_ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings) -> Option<bool> {
        use crate::theme::dialog::{Actions, Choice, body};
        self.fill(settings);
        let on = self.live.is_some();
        body(ui, 320.0, |ui| {
            self.error_line(ui);
            ui.add(egui::Label::new(t("collab.receive_body")).wrap());
            ui.add_space(6.0);
            ui.add_enabled_ui(!on, |ui| {
                theme::form_row(ui, t("collab.name"), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.form.name).desired_width(f32::INFINITY).char_limit(40));
                });
                theme::form_row(ui, t("collab.invite"), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.form.invite).desired_width(f32::INFINITY).hint_text("spark-collab://…"));
                });
                theme::form_row(ui, t("collab.folder"), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::icon_button(ui, icon::FOLDER_OPEN, false, t("collab.choose_folder")).clicked()
                            && let Some(dir) = rfd::FileDialog::new().set_directory(settings.projects_dir()).pick_folder()
                        {
                            self.form.folder = dir.display().to_string();
                        }
                        ui.add(egui::TextEdit::singleline(&mut self.form.folder).desired_width(f32::INFINITY));
                    });
                });
            });
            if let Some(live) = &self.live {
                ui.add_space(6.0);
                ui.label(state_text(&live.state));
                if let State::Receiving { done, all } = live.state {
                    ui.add(egui::ProgressBar::new(done as f32 / all.max(1) as f32).desired_height(6.0));
                }
            }
        });
        let ready = !on && !self.form.invite.trim().is_empty() && !self.form.folder.trim().is_empty();
        match Actions::new(t("collab.join")).enabled(ready).show(ui) {
            Choice::Primary => Some(true),
            Choice::Cancel => Some(false),
            _ => None,
        }
    }

    pub(crate) fn invite_text(&self) -> Option<&str> {
        self.live.as_ref()?.invite.as_deref()
    }

    /// For the screenshot mode.
    pub(crate) fn receive_into(&mut self, folder: &str, settings: &mut Settings, ctx: &egui::Context) {
        self.form.folder = folder.to_owned();
        self.receive(settings, ctx);
    }

    /// Joins from the welcome screen.
    pub(crate) fn receive(&mut self, settings: &mut Settings, ctx: &egui::Context) {
        let Some(invite) = self.invite() else { return };
        let folder = self.folder();
        let result = if folder.is_absolute() {
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())
        } else {
            Err(t("collab.bad_folder").into())
        };
        match result {
            Ok(()) => self.join(&folder, invite, settings, ctx),
            Err(why) => self.form.error = Some(why),
        }
    }
}

/// Who can use the invite now.
fn reach_text(reach: &spark_collab::Reach) -> (egui::Color32, &'static str) {
    let is = |way: &Option<Result<String, String>>| way.as_ref().is_some_and(Result::is_ok);
    if is(&reach.server) {
        (theme::OK, t("collab.reach_all"))
    } else if is(&reach.router) {
        (theme::OK, t("collab.reach_port"))
    } else if reach.asking {
        (theme::TEXT_FAINT, t("collab.reach_asking"))
    } else {
        (theme::WARN, t("collab.reach_local"))
    }
}

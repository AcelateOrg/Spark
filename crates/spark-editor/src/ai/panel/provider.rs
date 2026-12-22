//! Connection settings occupy the panel only while editing. A long model id or
//! missing credentials must not displace the conversation or cover the composer.

use super::{AssistantPanel, EFFORTS, MODELS};
use crate::ai::openai;
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use eframe::egui::{self, RichText};

impl AssistantPanel {
    pub(super) fn provider_ui(&mut self, ui: &mut egui::Ui, credentials: Result<(), &str>) {
        ui.horizontal(|ui| {
            if ui.button(format!("{}  {}", icon::ARROW_LEFT, t("ai.to_chat"))).clicked() {
                self.show_endpoint = false;
                self.focus_input = true;
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("ai-setup").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width((ui.available_width() - 8.0).max(1.0));
            ui.spacing_mut().item_spacing.y = 6.0;
            theme::section_bar(ui, icon::SETTINGS, t("ai.provider"));
            let names = ["Claude", t("ai.openai")];
            ui.horizontal_wrapped(|ui| {
                let w = ((ui.available_width() - 6.) * 0.5).max(90.);
                for (index, name) in names.into_iter().enumerate() {
                    if ui
                        .add_sized([w, 30.], egui::Button::selectable(index == self.provider, name).truncate())
                        .on_hover_text(name)
                        .clicked()
                    {
                        self.provider = index;
                    }
                }
            });
            if self.provider == 0 {
                theme::caption(ui, t("ai.model"));
                let custom = t("ai.custom_model");
                let title = MODELS.get(self.model).copied().unwrap_or(custom);
                egui::ComboBox::from_id_salt("ai-model").width(ui.available_width()).truncate().selected_text(title).show_ui(ui, |ui| {
                    for (i, m) in MODELS.iter().enumerate() {
                        ui.selectable_value(&mut self.model, i, *m);
                    }
                    ui.selectable_value(&mut self.model, MODELS.len(), custom);
                });
                if self.model < MODELS.len() {
                    theme::caption(ui, t("ai.effort"));
                    egui::ComboBox::from_id_salt("ai-effort").width(ui.available_width()).truncate().selected_text(self.effort()).show_ui(
                        ui,
                        |ui| {
                            for (i, e) in EFFORTS.iter().enumerate() {
                                ui.selectable_value(&mut self.effort, i, *e);
                            }
                        },
                    );
                } else {
                    ui.add(egui::TextEdit::singleline(&mut self.custom_model).hint_text(t("ai.model_hint")).desired_width(f32::INFINITY));
                    if !self.model_ready() {
                        ui.colored_label(theme::WARN, t("ai.model_hint"));
                    }
                }
            } else {
                self.endpoint_ui(ui);
            }
            ui.separator();
            match credentials {
                Ok(()) if self.provider == 1 => {
                    let var = self.endpoint.key_var.trim();
                    let var = if var.is_empty() { openai::KEY_VAR } else { var };
                    ui.colored_label(theme::OK, tf("ai.key_found", &[("var", &var)]));
                }
                Ok(()) => {
                    ui.colored_label(theme::OK, t("ai.credentials_found"));
                }
                Err(why) => {
                    ui.add(egui::Label::new(RichText::new(why).color(theme::WARN)).wrap());
                    if self.provider == 0 {
                        ui.monospace("ant auth login");
                        ui.small(t("ai.setup_or"));
                        ui.monospace("ANTHROPIC_API_KEY");
                    }
                }
            }
            ui.add(egui::Label::new(RichText::new(t("ai.provider_scope")).small().color(theme::TEXT_DIM)).wrap());
        });
    }

    fn endpoint_ui(&mut self, ui: &mut egui::Ui) {
        theme::caption(ui, t("ai.presets"));
        ui.horizontal_wrapped(|ui| {
            for (i, preset) in openai::PRESETS.iter().enumerate() {
                if ui.small_button(preset.name).clicked() {
                    let key_var = self.endpoint.key_var.clone();
                    self.endpoint = openai::Endpoint { key_var, ..openai::Endpoint::preset(i) };
                }
            }
        });
        for (label, value) in [
            ("Base URL", &mut self.endpoint.base_url),
            (t("ai.model"), &mut self.endpoint.model),
            (t("ai.key_var"), &mut self.endpoint.key_var),
        ] {
            ui.label(RichText::new(label).small().color(theme::TEXT_DIM));
            ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
        }
        ui.add(egui::Label::new(RichText::new(t("ai.key_hint")).small().color(theme::TEXT_DIM)).wrap());
    }
}

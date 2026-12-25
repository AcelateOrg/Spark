//! What only a person can decide: whose version of a file or an edit stays.

use eframe::egui::{self, RichText};
use spark_collab::Difference;

use crate::i18n::t;
use crate::theme::dialog::{self, Actions, Choice, Sheet};
use crate::theme::{self, icon};

#[derive(Clone, Debug)]
pub enum Answer {
    /// Files and whether the own version stays.
    Files(Vec<(String, bool)>),
    /// Edits made without a connection: `true` = they are sent.
    Offline(bool),
    /// Rather not join.
    Leave,
}

pub(crate) enum Question {
    /// Files that differed when the person joined, and whether the own one is kept.
    Differences(Vec<(Difference, bool)>),
    Clash(String),
    Offline,
}

impl Question {
    pub fn differences(list: Vec<Difference>) -> Self {
        Self::Differences(list.into_iter().map(|d| (d, false)).collect())
    }

    pub fn clash(path: String) -> Self {
        Self::Clash(path)
    }

    pub fn sheet(&self) -> Sheet {
        let title = match self {
            Self::Differences(_) => t("collab.differences"),
            Self::Clash(_) => t("collab.clash"),
            Self::Offline => t("collab.offline_title"),
        };
        Sheet::new(icon::WARN, title, 600.0).warning()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Answer> {
        match self {
            Self::Differences(list) => {
                dialog::body(ui, 380.0, |ui| {
                    ui.add(egui::Label::new(t("collab.differences_body")).wrap());
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for (label, mine) in [("collab.all_theirs", false), ("collab.all_mine", true)] {
                            if ui.button(t(label)).clicked() {
                                list.iter_mut().for_each(|(_, keep)| *keep = mine);
                            }
                        }
                    });
                    ui.add_space(4.0);
                    for (file, mine) in list.iter_mut() {
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.selectable_value(mine, true, format!("{} · {}", t("collab.mine"), crate::i18n::file_size(file.mine)));
                                ui.selectable_value(
                                    mine,
                                    false,
                                    format!("{} · {}", t("collab.theirs"), crate::i18n::file_size(file.theirs)),
                                );
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(&file.path).truncate()).on_hover_text(&file.path);
                                });
                            });
                        });
                    }
                });
                match Actions::new(t("collab.apply")).show(ui) {
                    Choice::Primary => Some(Answer::Files(list.iter().map(|(file, mine)| (file.path.clone(), *mine)).collect())),
                    Choice::Cancel => Some(Answer::Leave),
                    _ => None,
                }
            }
            Self::Clash(path) => {
                dialog::body(ui, 240.0, |ui| {
                    ui.add(egui::Label::new(RichText::new(&*path).color(theme::TEXT).strong()).wrap());
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(t("collab.clash_body")).wrap());
                });
                match Actions::new(t("collab.keep_mine")).discard(t("collab.take_theirs")).required().show(ui) {
                    Choice::Primary => Some(Answer::Files(vec![(path.clone(), true)])),
                    Choice::Secondary => Some(Answer::Files(vec![(path.clone(), false)])),
                    _ => None,
                }
            }
            Self::Offline => {
                dialog::body(ui, 240.0, |ui| {
                    ui.add(egui::Label::new(t("collab.offline_body")).wrap());
                });
                match Actions::new(t("collab.offline_send")).discard(t("collab.offline_drop")).required().show(ui) {
                    Choice::Primary => Some(Answer::Offline(true)),
                    Choice::Secondary => Some(Answer::Offline(false)),
                    _ => None,
                }
            }
        }
    }
}

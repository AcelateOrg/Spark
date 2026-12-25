//! Files shown as what they describe and not as text: an interface, a data table. The code tab owns the text, its drafts and
//! the save; a view reads that text and writes it anew.

use std::path::Path;

use eframe::egui;

use super::data_table::{self, DataEditor};
use super::interface::{self, InterfaceEditor};
use super::shader_graph::{self, GraphEditor};

pub(super) trait FileView {
    fn as_text(&self) -> bool;
    fn set_as_text(&mut self, on: bool);
    /// Icon and name of the kind of file.
    fn badge(&self) -> (&'static str, &'static str);
    /// Selects a part by its name.
    fn select(&mut self, id: &str, text: &str);
    fn history(&mut self, redo: bool, text: &mut String);
    /// Other files of the project are different now.
    fn files_changed(&mut self);
    /// False means the ordinary code editor should draw this frame.
    fn ui(&mut self, ui: &mut egui::Ui, root: &Path, text: &mut String) -> bool;
    /// The panel at the side: the inspector, or the list of what is in the file.
    fn panel(&mut self, ui: &mut egui::Ui, inspector: bool, text: &mut String);
}

pub(super) fn has_view(path: &Path) -> bool {
    interface::is_interface(path) || data_table::is_data(path) || shader_graph::is_graph(path)
}

pub(super) fn view_of(path: &Path) -> Option<Box<dyn FileView>> {
    if interface::is_interface(path) {
        return Some(Box::<InterfaceEditor>::default());
    }
    if shader_graph::is_graph(path) {
        return Some(Box::<GraphEditor>::default());
    }
    data_table::is_data(path).then(|| Box::<DataEditor>::default() as Box<dyn FileView>)
}

/// What a new file starts with.
pub(super) fn empty(path: &Path) -> String {
    if interface::is_interface(path) {
        interface::empty()
    } else if data_table::is_data(path) {
        data_table::empty()
    } else if shader_graph::is_graph(path) {
        shader_graph::empty()
    } else if crate::extensions::is_extension(path) {
        crate::extensions::TEMPLATE.to_owned()
    } else {
        String::new()
    }
}

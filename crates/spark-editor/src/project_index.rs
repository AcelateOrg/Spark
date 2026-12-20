//! One immutable set of project-relative names from Explorer's background index.
use eframe::egui;
use std::{path::Path, sync::Arc};

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pub paths: Arc<Vec<String>>,
    pub incomplete: bool,
}
impl Snapshot {
    fn id(root: &Path) -> egui::Id {
        egui::Id::new(("project-files-snapshot", root))
    }
    pub fn publish(ctx: &egui::Context, root: &Path, paths: Vec<String>, incomplete: bool) {
        ctx.data_mut(|d| d.insert_temp(Self::id(root), Self { paths: Arc::new(paths), incomplete }));
    }
    pub fn read(ctx: &egui::Context, root: &Path) -> Option<Self> {
        ctx.data(|d| d.get_temp(Self::id(root)))
    }
}

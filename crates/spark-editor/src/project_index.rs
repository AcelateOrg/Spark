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

/// Only a leading type: token is special. The remainder is one literal name or path, including spaces.
pub(crate) fn parts(input: &str) -> (Option<&str>, &str) {
    let input = input.trim();
    let (first, rest) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    if let Some((prefix, kind)) = first.split_once(':')
        && prefix.eq_ignore_ascii_case("type")
        && !kind.is_empty()
        && kind.bytes().all(|b| b.is_ascii_alphabetic())
    {
        let kind = if kind.eq_ignore_ascii_case("texture") { "image" } else { kind };
        (Some(kind), rest.trim_start())
    } else {
        (None, input)
    }
}

/// Exact path, then exact filename, then partial matches. Both arguments are folded.
pub(crate) fn priority(path: &str, query: &str) -> u8 {
    if path == query {
        0
    } else if path.rsplit('/').next() == Some(query) {
        1
    } else {
        2
    }
}

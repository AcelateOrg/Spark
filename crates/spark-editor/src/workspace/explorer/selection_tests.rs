//! Drive egui rather than testing a second implementation of click dispatch.
use super::{Action, Explorer, FolderView, Node, Search, egui, t, vec2};
use egui::{Event, Key, Modifiers, PointerButton, Pos2};

struct Browser {
    ctx: egui::Context,
    files: Explorer,
    height: f32,
    shapes: Vec<(String, Pos2)>,
    actions: Vec<Action>,
}

impl Browser {
    fn new(count: usize) -> Self {
        let root = std::env::temp_dir().join("spark-selection-fixture");
        let mut files = Explorer::new(&root, "Demo");
        files.needs_scan = false;
        files.sidebar = false;
        files.nodes = (0..count)
            .map(|i| {
                let name = format!("file-{i:02}.luau");
                Node { path: root.join(&name), name, dimmed: false, dir: false, children: Vec::new() }
            })
            .collect();
        files.search = Search::build(&root, &files.nodes);
        let mut b = Self { ctx: egui::Context::default(), files, height: 480., shapes: Vec::new(), actions: Vec::new() };
        let _ = b.frame(vec![]);
        let _ = b.frame(vec![]);
        b
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(840., self.height));
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut out = self.ctx.run_ui(input, |ui| self.files.ui(ui, false, &mut self.actions));
        self.shapes = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(text) if s.clip_rect.intersect(screen).contains_rect(text.visual_bounding_rect()) => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect().center()))
                }
                _ => None,
            })
            .collect();
        out.textures_delta.clear();
        out
    }

    fn pos(&self, index: usize) -> Pos2 {
        let name = &self.files.nodes[index].name;
        self.shapes.iter().find(|(s, _)| s == name).unwrap_or_else(|| panic!("missing visible {name}: {:?}", self.shapes)).1
    }

    fn click(&mut self, index: usize, modifiers: Modifiers, button: PointerButton) {
        let pos = self.pos(index);
        let press = |pressed| Event::PointerButton { pos, button, pressed, modifiers };
        let _ = self.frame(vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(pos), press(true)]);
        let _ = self.frame(vec![press(false)]);
        let _ = self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        let _ = self.frame(vec![Event::ModifiersChanged(modifiers), event(true)]);
        let _ = self.frame(vec![event(false), Event::ModifiersChanged(Modifiers::NONE)]);
    }
}

#[test]
fn short_source_dock_preserves_density_and_only_explicit_activation_opens_a_document() {
    let mut b = Browser::new(12);
    b.height = 200.;
    let _ = b.frame(vec![]);
    assert!(b.pos(4).y < 200.);
    b.height = 100.;
    let _ = b.frame(vec![]);
    assert!(b.pos(0).y < 100.);
    b.height = 480.;
    let _ = b.frame(vec![]);
    for i in 0..10 {
        b.click(i, Modifiers::NONE, PointerButton::Primary);
        assert_eq!(b.files.selected.as_ref(), Some(&b.files.nodes[i].path));
        assert!(b.actions.is_empty());
    }
    b.key(Key::Enter, Modifiers::NONE);
    assert!(matches!(b.actions.as_slice(), [Action::OpenFile(path)] if path == &b.files.nodes[9].path));
    b.actions.clear();
    b.click(1, Modifiers::NONE, PointerButton::Primary);
    b.click(1, Modifiers::NONE, PointerButton::Primary);
    assert!(matches!(b.actions.as_slice(), [Action::OpenFile(path)] if path == &b.files.nodes[1].path));
}

#[test]
fn context_menu_targets_the_ten_remaining_files_and_never_acts_on_one_behind_the_group() {
    let mut b = Browser::new(12);
    b.click(0, Modifiers::NONE, PointerButton::Primary);
    b.click(11, Modifiers::SHIFT, PointerButton::Primary);
    assert_eq!(b.files.selection.len(), 12);
    for i in [3, 5] {
        b.click(i, Modifiers::COMMAND, PointerButton::Primary);
    }
    let before = b.files.selection.clone();
    assert_eq!(before.len(), 10);
    b.click(2, Modifiers::NONE, PointerButton::Secondary);
    assert_eq!(b.files.selection, before);
    assert!(egui::Popup::is_any_open(&b.ctx));
    assert!(b.shapes.iter().any(|(s, _)| s == t("explorer.copy_path")));
    b.key(Key::Escape, Modifiers::NONE);
    assert!(!egui::Popup::is_any_open(&b.ctx));
    for key in [Key::Delete, Key::F2, Key::Enter] {
        b.key(key, Modifiers::NONE);
    }
    assert!(b.actions.is_empty());
    b.key(Key::F10, Modifiers::SHIFT);
    assert!(egui::Popup::is_any_open(&b.ctx));
    assert_eq!(b.files.selection, before);
    b.key(Key::Escape, Modifiers::NONE);
    let output = b.frame(vec![Event::Copy]);
    let expected = (0..12).filter(|i| ![3, 5].contains(i)).map(|i| format!("file-{i:02}.luau")).collect::<Vec<_>>().join("\n");
    assert!(output.platform_output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == &expected)));
    b.click(3, Modifiers::NONE, PointerButton::Secondary);
    assert_eq!(b.files.selection.len(), 1);
    assert_eq!(b.files.selected.as_ref(), Some(&b.files.nodes[3].path));
    assert!(b.actions.is_empty());
}

#[test]
fn select_all_uses_filtered_virtual_rows_and_does_not_consume_text_shortcuts() {
    let mut b = Browser::new(80);
    b.files.filter = "file-0".into();
    b.files.focus_files();
    let _ = b.frame(vec![]);
    b.key(Key::A, Modifiers::COMMAND);
    assert_eq!(b.files.selection.len(), 10);
    b.key(Key::Home, Modifiers::NONE);
    b.key(Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(b.files.selection.len(), 2);
    b.files.focus_search();
    let _ = b.frame(vec![]);
    b.key(Key::A, Modifiers::COMMAND);
    assert_eq!(b.files.selection.len(), 2);
    b.key(Key::Delete, Modifiers::NONE);
    assert!(b.files.filter.is_empty());
    assert!(b.actions.is_empty());
}

#[test]
fn marquee_starts_on_blank_canvas_but_a_card_drag_keeps_its_asset_payload() {
    let mut b = Browser::new(4);
    b.files.folder_view = FolderView::Cards;
    let _ = b.frame(vec![]);
    let _ = b.frame(vec![]);
    let first = b.pos(0);
    let last = b.pos(3);
    let blank = last + vec2(0., 90.);
    let press = |pos, pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
    let _ = b.frame(vec![Event::PointerMoved(blank), press(blank, true)]);
    let _ = b.frame(vec![Event::PointerMoved(first)]);
    let _ = b.frame(vec![press(first, false)]);
    assert_eq!(b.files.selection.len(), 4);
    let _ = b.frame(vec![Event::PointerMoved(first), press(first, true)]);
    let _ = b.frame(vec![Event::PointerMoved(last)]);
    let payload = egui::DragAndDrop::take_payload::<crate::scene::AssetDrag>(&b.ctx).expect("asset drag");
    assert_eq!(payload.0, b.files.nodes[0].path);
    assert!(b.actions.is_empty());
}

#[test]
fn decoded_image_cards_copy_the_ten_paths_targeted_by_the_visible_group_menu() {
    use crate::preview::fixtures;
    use std::time::{Duration, Instant};
    let root = fixtures::temp_dir("image-selection");
    let mut b = Browser::new(0);
    b.files = Explorer::new(&root, "Demo");
    b.files.needs_scan = false;
    b.files.sidebar = false;
    b.files.nodes = (0..12)
        .map(|i| {
            let name = format!("img-{i:02}.png");
            let path = fixtures::png(&root, &name, 8 + i, 12);
            Node { name, path, dir: false, dimmed: false, children: Vec::new() }
        })
        .collect();
    b.files.search = Search::build(&root, &b.files.nodes);
    let start = Instant::now();
    loop {
        let _ = b.frame(vec![]);
        if b.files.nodes.iter().all(|n| b.files.thumbnails.get(&n.path).is_some()) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "not all previews loaded: {:?}", b.shapes);
        std::thread::yield_now();
    }
    b.click(0, Modifiers::NONE, PointerButton::Primary);
    b.click(11, Modifiers::SHIFT, PointerButton::Primary);
    assert_eq!(b.files.selection.len(), 12);
    for i in [3, 5] {
        b.click(i, Modifiers::COMMAND, PointerButton::Primary);
    }
    b.click(2, Modifiers::NONE, PointerButton::Secondary);
    assert_eq!(b.files.selection.len(), 10);
    let count = super::tf("asset_cards.selected", &[("n", &10)]);
    assert!(b.shapes.iter().any(|(s, _)| s == &count));
    let pos = b.shapes.iter().find(|(s, _)| s == t("explorer.copy_path")).expect("menu copy").1;
    let press = |pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
    let _ = b.frame(vec![Event::PointerMoved(pos), press(true)]);
    let out = b.frame(vec![press(false)]);
    let expected = (0..12).filter(|i| ![3, 5].contains(i)).map(|i| format!("img-{i:02}.png")).collect::<Vec<_>>().join("\n");
    assert!(out.platform_output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == &expected)));
    assert!(b.actions.is_empty());
    drop(b);
    let _ = std::fs::remove_dir_all(&root);
}

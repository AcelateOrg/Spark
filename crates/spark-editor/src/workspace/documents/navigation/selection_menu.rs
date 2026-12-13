//! Bind the context menu to a specific buffer version and Unicode selection.
//! No menu command is ever delivered through the global keyboard shortcut path.
use super::{CCursorRange, Edit, Key, Lang, Modifiers, Navigation, Path, byte_range, egui, picker, selection, t};
use egui::text_edit::TextEditOutput;

pub(in crate::workspace::documents) struct Source<'a> {
    pub root: &'a Path,
    pub path: &'a Path,
    pub text: &'a str,
    pub lang: Lang,
    pub revision: Option<u64>,
}

#[derive(Clone)]
struct Target {
    at: egui::Pos2,
    range: CCursorRange,
    bytes: std::ops::Range<usize>,
    revision: Option<u64>,
}

#[derive(Clone, Copy)]
enum Command {
    Cut,
    Copy,
    Paste,
    All,
    Ask,
    Navigate(Edit),
}

fn commands(ui: &mut egui::Ui, source: &Source<'_>, target: &Target) -> Option<Command> {
    let selected = !target.bytes.is_empty();
    let mut chosen = None;
    let mut item = |ui: &mut egui::Ui, label, keys: &str, enabled, command| {
        let response = ui.add_enabled(enabled, egui::Button::new(t(label)).shortcut_text(keys));
        if response.clicked() {
            chosen = Some(command);
            ui.close();
        }
        response
    };
    item(ui, "code_context.cut", "Ctrl+X", selected, Command::Cut);
    item(ui, "code_context.copy", "Ctrl+C", selected, Command::Copy);
    item(ui, "code_context.paste", "Ctrl+V", true, Command::Paste);
    item(ui, "code_context.select_all", "Ctrl+A", true, Command::All);
    ui.separator();
    item(ui, "code_context.find", "Ctrl+F", true, Command::Navigate(Edit::Find));
    item(ui, "code_context.line", "Ctrl+G", true, Command::Navigate(Edit::Line));
    if matches!(source.lang, Lang::Luau | Lang::Wgsl) {
        item(ui, "code_context.definition", "F12", true, Command::Navigate(Edit::Jump(picker::Request::Definition)));
        item(ui, "code_context.uses", "Shift+F12", true, Command::Navigate(Edit::Jump(picker::Request::Uses)));
    }
    if source.lang.line_comment().is_some() {
        item(ui, "code_context.comment", "Ctrl+/", true, Command::Navigate(Edit::Comment));
    }
    if source.lang == Lang::Luau {
        let fits = selected && target.bytes.len() <= 16 * 1024;
        item(ui, "code_context.ask_selection", "", fits, Command::Ask).on_disabled_hover_text(t("code_context.ask_limit"));
    }
    chosen
}

fn store(ui: &egui::Ui, output: &mut TextEditOutput, range: CCursorRange) {
    output.cursor_range = Some(range);
    output.state.cursor.set_char_range(Some(range));
    output.state.clone().store(ui.ctx(), output.response.id);
}

pub(in crate::workspace::documents) fn show(
    ui: &mut egui::Ui,
    output: &mut TextEditOutput,
    before: Option<CCursorRange>,
    navigation: &mut Navigation,
    source: Source<'_>,
) {
    let response = output.response.response.clone();
    if !ui.is_enabled() || navigation.picker.is_some() {
        return;
    }
    let id = response.id.with("selection-menu");
    let keyboard =
        response.has_focus() && !egui::Popup::is_any_open(ui.ctx()) && ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::F10));
    let secondary = response.secondary_clicked();
    if ((before.is_some() && response.hovered()) || secondary)
        && let Some(point) = response.interact_pointer_pos().or_else(|| ui.ctx().pointer_latest_pos())
    {
        let old = before.unwrap_or_else(|| super::current_selection(ui, response.id));
        let cursor = output.galley.cursor_from_pos(point - output.galley_pos);
        let range = if old.as_sorted_char_range().contains(&cursor.index) { old } else { CCursorRange::one(cursor) };
        store(ui, output, range);
    }

    if secondary || keyboard {
        let range = output.state.cursor.char_range().unwrap_or_else(|| selection(0, 0));
        let caret = output.galley_pos + output.galley.pos_from_cursor(range.primary).left_bottom().to_vec2();
        let at = if keyboard { output.text_clip_rect.clamp(caret) } else { response.interact_pointer_pos().unwrap_or(caret) };
        let target = Target { at, range, bytes: byte_range(source.text, range), revision: source.revision };
        ui.data_mut(|data| data.insert_temp(id, target));
        egui::Popup::open_id(ui.ctx(), id);
        response.surrender_focus();
    }
    if !egui::Popup::is_id_open(ui.ctx(), id) {
        return;
    }
    let Some(target) = ui.data(|data| data.get_temp::<Target>(id)) else { return };
    if source.revision != target.revision || ui.input(|i| i.key_pressed(Key::Escape)) {
        egui::Popup::close_id(ui.ctx(), id);
        if source.revision == target.revision {
            store(ui, output, target.range);
            response.request_focus();
        }
        return;
    }
    // TextEdit collapses its range while it does not own IME focus. The menu
    // owns input temporarily; keep the exact saved endpoints (and direction)
    // in the editor state throughout, not just on the opening frame.
    store(ui, output, target.range);
    let command = egui::Popup::menu(&response)
        .id(id)
        .at_position(target.at)
        .open_memory(None)
        .show(|ui| commands(ui, &source, &target))
        .and_then(|result| result.inner);
    let Some(command) = command else { return };
    response.request_focus();
    match command {
        Command::Copy => ui.ctx().copy_text(source.text[target.bytes].to_owned()),
        Command::Cut => navigation.input = Some(egui::Event::Cut),
        Command::Paste => ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste),
        Command::All => store(ui, output, selection(0, source.text.chars().count())),
        Command::Navigate(edit) => navigation.pending = Some(edit),
        Command::Ask => {
            let span = target.bytes;
            let line = source.text[..span.start].bytes().filter(|&b| b == b'\n').count() + 1;
            crate::ai::panel::ask_fragment(ui, source.root, source.path, line, &source.text[span]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::documents::{Document, editor_ui};
    use egui::{Event, PointerButton, text::CCursor};

    #[test]
    fn context_preserves_multiline_unicode_and_retargets_an_outside_click() {
        let root = Path::new("game");
        let path = root.join("main.luau");
        let original = "-- Привет, мир\n-- Строка два\n-- Дальше";
        let mut doc = Document::loaded(&path, original.to_owned(), None);
        let id = egui::Id::new(("code-editor", &path));
        let ctx = egui::Context::default();
        let drafts = crate::drafts::Drafts::at(None);
        let draw = |doc: &mut Document, events| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(920., 560.));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                editor_ui(ui, doc, root, &drafts, 14.);
            });
            out.textures_delta.clear();
            out
        };
        let _ = draw(&mut doc, vec![]);
        let initial = draw(&mut doc, vec![]);
        let at = |i| {
            initial
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == original => {
                        Some(t.pos + t.galley.pos_from_cursor(CCursor::new(i)).center().to_vec2())
                    }
                    _ => None,
                })
                .expect("visible code")
        };
        let click = |doc: &mut Document, pos, button| {
            let event = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
            let _ = draw(doc, vec![Event::PointerMoved(pos), event(true)]);
            draw(doc, vec![event(false)])
        };
        let range = selection(3, "-- Привет, мир\n-- Строка".chars().count());
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap();
        state.cursor.set_char_range(Some(range));
        state.store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        let selected = || egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap();
        let _ = click(&mut doc, at(7), PointerButton::Secondary);
        let shown = draw(&mut doc, vec![]);
        assert!(egui::Popup::is_any_open(&ctx));
        assert_eq!(selected().as_sorted_char_range(), range.as_sorted_char_range());
        let copy = shown
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == t("code_context.copy") => Some(text.visual_bounding_rect().center()),
                _ => None,
            })
            .expect("visible copy action");
        let out = click(&mut doc, copy, PointerButton::Primary);
        assert!(
            out.platform_output
                .commands
                .iter()
                .any(|cmd| { matches!(cmd, egui::OutputCommand::CopyText(text) if text == "Привет, мир\n-- Строка") })
        );

        let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let _ = draw(&mut doc, vec![key(Key::F10, Modifiers::SHIFT)]);
        assert!(egui::Popup::is_any_open(&ctx));
        let _ = draw(&mut doc, vec![key(Key::Escape, Modifiers::NONE)]);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(selected().as_sorted_char_range(), range.as_sorted_char_range());
        let _ = click(&mut doc, at(1), PointerButton::Secondary);
        assert!(selected().is_empty());
        assert_eq!(selected().primary.index.0, 1);
        assert_eq!(doc.text, original);
    }

    #[test]
    fn copy_uses_the_same_unicode_range_for_pointer_and_keyboard_selection() {
        let root = Path::new("game");
        let path = root.join("main.luau");
        let original = "Привет\nСтрока";
        let drafts = crate::drafts::Drafts::at(None);
        for gesture in ["drag", "shift", "double-click", "select-all"] {
            let mut doc = Document::loaded(&path, original.to_owned(), None);
            let ctx = egui::Context::default();
            let mut draw = |events| {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 540.));
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                    editor_ui(ui, &mut doc, root, &drafts, 14.);
                });
                out.textures_delta.clear();
                out
            };
            let _ = draw(vec![]);
            let initial = draw(vec![]);
            let at = |i| {
                initial
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == original => {
                            Some(t.pos + t.galley.pos_from_cursor(CCursor::new(i)).center().to_vec2())
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let key = |key, modifiers| {
                [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
            };
            let count = original.chars().count();
            let start = at(if gesture == "double-click" { 2 } else { 0 });
            let _ = draw(vec![Event::PointerMoved(start), button(start, true)]);
            let end = if gesture == "drag" { at(count) } else { start };
            if gesture == "drag" {
                let _ = draw(vec![Event::PointerMoved(end)]);
            }
            let _ = draw(vec![button(end, false)]);
            match gesture {
                "shift" => {
                    for _ in 0..count {
                        let _ = draw(key(Key::ArrowRight, Modifiers::SHIFT));
                    }
                }
                "double-click" => {
                    let _ = draw(vec![button(start, true)]);
                    let _ = draw(vec![button(start, false)]);
                }
                "select-all" => {
                    let _ = draw(key(Key::A, Modifiers::COMMAND));
                }
                _ => {}
            }
            let expected = if gesture == "double-click" { "Привет" } else { original };
            let copied = draw(vec![Event::Copy]);
            let has_text = |out: &egui::FullOutput| {
                out.platform_output.commands.iter().any(|cmd| matches!(cmd,egui::OutputCommand::CopyText(text) if text==expected))
            };
            assert!(has_text(&copied), "{gesture}: {:?}", copied.platform_output.commands);
            let _ = draw(key(Key::F10, Modifiers::SHIFT));
            let menu = draw(vec![]);
            let pos = menu
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t1) if t1.galley.text() == t("code_context.copy") => Some(t1.visual_bounding_rect().center()),
                    _ => None,
                })
                .unwrap();
            let _ = draw(vec![Event::PointerMoved(pos), button(pos, true)]);
            let copied = draw(vec![button(pos, false)]);
            assert!(has_text(&copied), "{gesture}: menu copied {:?}", copied.platform_output.commands);
            assert_eq!(doc.text, original);
        }
    }
}

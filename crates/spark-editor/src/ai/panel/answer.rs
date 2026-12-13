//! Render only local markup. Parsing a reply never resolves a file, reads the project,
//! opens an external URL or reinterprets markup in code blocks.
use super::Route;
use crate::i18n::{t, tf};
use crate::syntax::{self, Lang};
use crate::theme::{self, icon};
use eframe::egui::{self, FontId, RichText, TextFormat, text::LayoutJob};

/// A code sample is a slice of the original response. Strip just the separator
/// belonging to the closing fence, not indentation, tabs, blank lines or CRLFs.
fn strip_eol(line: &str) -> &str {
    line.strip_suffix("\r\n").or_else(|| line.strip_suffix('\n')).unwrap_or(line)
}

fn fence(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start_matches(' ');
    let mark = line.chars().next()?;
    if !matches!(mark, '`' | '~') {
        return None;
    }
    let rest = line.trim_start_matches(mark);
    let len = line.len() - rest.len();
    (len >= 3).then_some((&line[..len], rest.trim()))
}

/// Recognise 1-based Luau source references, including Markdown's #L notation.
/// Every actual click is rechecked against the current project by the workspace.
fn location(target: &str) -> Option<(&str, u32)> {
    let (path, line) = if let Some((path, digits)) = target.rsplit_once("#L").or_else(|| target.rsplit_once(':')) {
        if !digits.bytes().all(|n| n.is_ascii_digit()) {
            return None;
        }
        (path, digits.parse::<u32>().ok()?)
    } else {
        (target, 1)
    };
    let path = path.strip_prefix("./").unwrap_or(path);
    if line == 0
        || !matches!(path.rsplit_once('.')?.1, "lua" | "luau")
        || path.contains([':', '#', '?', '%'])
        || path.chars().any(char::is_control)
        || path.split(['/', '\\']).any(|s| s.is_empty() || s.starts_with('.') || s.trim() != s)
    {
        return None;
    }
    Some((path, line))
}

fn copy_menu(response: egui::Response, answer: &str, code: Option<&str>) {
    response.context_menu(|ui| {
        if let Some(code) = code
            && ui.button(t("ai.copy_code")).clicked()
        {
            ui.ctx().copy_text(code.to_owned());
            ui.close();
        }
        if ui.button(t("ai.copy_answer")).clicked() {
            ui.ctx().copy_text(answer.to_owned());
            ui.close();
        }
    });
}

fn code_block(ui: &mut egui::Ui, answer: &str, language: &str, source: &str) {
    let language = language.split_whitespace().next().unwrap_or("");
    let lang = match language.to_ascii_lowercase().as_str() {
        "luau" | "lua" => Lang::Luau,
        "wgsl" => Lang::Wgsl,
        "toml" => Lang::Toml,
        _ => Lang::Plain,
    };
    egui::Frame::new().fill(theme::INPUT_BG).corner_radius(theme::RADIUS).inner_margin(7).show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.small_button(format!("{}  {}", icon::COPY, t("ai.copy_code"))).clicked() {
                ui.ctx().copy_text(source.to_owned());
            }
            ui.add(egui::Label::new(RichText::new(language).small().color(theme::TEXT_DIM)).truncate());
        });
        // Line endings affect layout but never the clipboard.
        let display = source.replace("\r\n", "\n");
        let mut job = LayoutJob::default();
        for (range, token) in syntax::highlight(lang, &display) {
            job.append(&display[range], 0., TextFormat::simple(FontId::monospace(12.5), theme::token_color(token)));
        }
        copy_menu(ui.add(egui::Label::new(job).wrap().selectable(true)), answer, Some(source));
    });
}

/// Keep labels and project references in the same wrapping row. Unrecognised markup
/// stays text; only an explicit click on a source location emits a route.
fn prose(ui: &mut egui::Ui, answer: &str, line: &str, route: &mut impl FnMut(Route)) {
    if line.trim().is_empty() {
        ui.add_space(2.);
        return;
    }
    let heading = ["### ", "## ", "# "].into_iter().find_map(|prefix| line.strip_prefix(prefix));
    let mut rest = heading.unwrap_or(line);
    let mut job = LayoutJob::default();
    let normal = TextFormat::simple(FontId::proportional(if heading.is_some() { 16. } else { 14. }), theme::TEXT);
    if let Some(body) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        job.append("•  ", 0., normal.clone());
        rest = body;
    }
    let flush = |ui: &mut egui::Ui, job: &mut LayoutJob| {
        if !job.text.is_empty() {
            copy_menu(ui.add(egui::Label::new(std::mem::take(job)).wrap().selectable(true)), answer, None);
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        ui.style_mut().interaction.selectable_labels = true;
        while !rest.is_empty() {
            // Bound look-ahead on malformed or incomplete Markdown during streaming.
            let head = &rest[..rest.floor_char_boundary(2048)];
            let word = rest.split_inclusive(char::is_whitespace).next().unwrap();
            let plain = word.trim_end_matches(|c: char| c.is_whitespace() || ",.;!?".contains(c));
            let (label, target, used, style) = if let Some((name, suffix)) = head.strip_prefix('[').and_then(|s| s.split_once("]("))
                && let Some((target, _)) = suffix.split_once(')')
                && location(target).is_some()
            {
                (name, target, name.len() + target.len() + 4, normal.clone())
            } else if let Some((value, _)) = head.strip_prefix('`').and_then(|s| s.split_once('`')) {
                let mut mono = TextFormat::simple(FontId::monospace(13.), theme::INFO);
                mono.background = theme::INPUT_BG;
                (value, value, value.len() + 2, mono)
            } else if let Some((value, _)) = head.strip_prefix("**").and_then(|s| s.split_once("**")) {
                (value, value, value.len() + 4, TextFormat::simple(FontId::proportional(14.5), theme::ACCENT))
            } else if !plain.is_empty() && location(plain).is_some() {
                (plain, plain, plain.len(), normal.clone())
            } else {
                job.append(word, 0., normal.clone());
                rest = &rest[word.len()..];
                continue;
            };
            rest = &rest[used..];
            if let Some((path, line)) = location(target) {
                flush(ui, &mut job);
                let caption = if label.is_empty() || label == target { target.to_owned() } else { format!("{label} ({target})") };
                let response = ui.link(caption).on_hover_text(tf("console.open_at", &[("file", &path), ("line", &line)]));
                if response.clicked() {
                    route(Route::File { path: path.to_owned(), line });
                }
                copy_menu(response, answer, None);
            } else {
                job.append(label, 0., style);
            }
        }
        flush(ui, &mut job);
    });
}

pub(super) fn render(ui: &mut egui::Ui, answer: &str, route: &mut impl FnMut(Route)) {
    let mut open: Option<(&str, &str, usize)> = None;
    let mut offset = 0;
    for raw in answer.split_inclusive('\n') {
        let line = strip_eol(raw);
        let delimiter = fence(line);
        if let Some((mark, language, start)) = open {
            if delimiter.is_some_and(|(ticks, tail)| ticks.starts_with(mark) && tail.is_empty()) {
                code_block(ui, answer, language, strip_eol(&answer[start..offset]));
                open = None;
            }
        } else if let Some((mark, language)) = delimiter {
            open = Some((mark, language, offset + raw.len()));
        } else {
            prose(ui, answer, line, route);
        }
        offset += raw.len();
    }
    if let Some((_, language, start)) = open {
        code_block(ui, answer, language, &answer[start..]);
    }
    let copy = RichText::new(format!("{}  {}", icon::COPY, t("ai.copy_answer"))).small().color(theme::TEXT_DIM);
    if ui.add(egui::Button::new(copy).frame(false).wrap()).clicked() {
        ui.ctx().copy_text(answer.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, OutputCommand, PointerButton, Pos2};

    #[test]
    fn copy_and_open_are_explicit_and_never_reshape_a_three_line_luau_sample() {
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let source = "  local x = 1  \r\n\t-- рычаг ```\r\nreturn x\t";
        let answer = format!("### **Шаг** 1\n[Код](src/рычаг.luau#L31)\n```luau\r\n{source}\r\n```\n{}", "д".repeat(240));
        let mut routes = vec![];
        let mut render_frame = |events: Vec<Event>| {
            let input = egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(220., 900.))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.set_width(220.);
                render(ui, &answer, &mut |event| routes.push(event));
                assert!(ui.min_rect().width() <= 221., "{:?}", ui.min_rect());
            });
            out.textures_delta.clear();
            out
        };
        let _ = render_frame(vec![]);
        let initial = render_frame(vec![]);
        let find = |part: &str| {
            initial
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text().contains(part) => Some(text.visual_bounding_rect().center()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {part}"))
        };
        let mut click = |part: &str| {
            let pos = find(part);
            let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let _ = render_frame(vec![Event::PointerMoved(pos), button(true)]);
            render_frame(vec![button(false)]).platform_output.commands
        };
        let copied = click(t("ai.copy_code"));
        assert!(copied.iter().any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == source)));
        let copied = click(t("ai.copy_answer"));
        assert!(copied.iter().any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == &answer)));
        let opened = click("src/рычаг.luau#L31");
        assert!(!opened.iter().any(|cmd| matches!(cmd, OutputCommand::OpenUrl(_))));
        assert!(matches!(routes.as_slice(), [Route::File{ path,line:31 }] if path == "src/рычаг.luau"));
    }

    #[test]
    fn only_project_relative_source_locations_are_links() {
        assert_eq!(location("./scripts/turn.luau:17"), Some(("scripts/turn.luau", 17)));
        assert_eq!(location("src/два слова.lua#L11"), Some(("src/два слова.lua", 11)));
        for plain in [
            "x.luau:0",
            "x.lua:4.2",
            "../x.luau",
            "/etc/file.lua",
            "https://host/foo.luau:1",
            "a/.private/file.lua",
            "C:\\work\\main.lua",
            "a.txt:4",
            "src/a.lua?b.lua",
            "file.luau:4294967296",
        ] {
            assert_eq!(location(plain), None, "{plain}");
        }
    }
}

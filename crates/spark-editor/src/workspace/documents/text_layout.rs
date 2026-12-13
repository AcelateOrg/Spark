//! A code document never wraps. Reuse unchanged runs of complete rows rather than
//! hashing and shaping every paragraph again after a single key. Keep one full
//! text buffer and one galley so selection, IME, history and navigation still use
//! egui's native character offsets.
use super::{Arc, FontId, LayoutJob, egui, theme};
use egui::Galley;

const ROWS: usize = 128;

#[derive(Default)]
pub(super) struct Cache {
    marker: Option<Arc<Galley>>,
    blocks: Vec<Arc<Galley>>,
}

impl Cache {
    /// A galley holds UVs into a particular font texture. The fonts cache
    /// releases this tiny marker when rebuilt (or after a hidden tab skipped a
    /// frame). Never reuse the old rows after that, even at the same DPI.
    pub(super) fn same_fonts(&mut self, ui: &egui::Ui, font: &FontId) -> bool {
        let marker = ui.fonts_mut(|f| f.layout_no_wrap("AaЯ".to_owned(), font.clone(), theme::TEXT));
        if self.marker.as_ref().is_some_and(|last| Arc::ptr_eq(last, &marker)) {
            return true;
        }
        self.marker = Some(marker);
        self.blocks.clear();
        false
    }

    pub(super) fn shape(&mut self, ui: &egui::Ui, job: LayoutJob) -> Arc<Galley> {
        if job.text.len() < 8192 || job.text.match_indices('\n').nth(ROWS).is_none() {
            self.blocks.clear();
            return ui.fonts_mut(|f| f.layout_job(job));
        }
        let mut start = 0;
        let mut section = 0;
        let breaks = job.text.match_indices('\n').skip(ROWS - 1).step_by(ROWS).map(|(i, _)| i);
        // Joining galleys restores one newline at each boundary. Never strip
        // the final newline: egui gives it a real, editable blank last row.
        let ends = breaks.filter(|&i| i + 1 < job.text.len()).chain([job.text.len()]);
        let mut blocks = Vec::with_capacity(self.blocks.len());
        for (index, end) in ends.enumerate() {
            let text = &job.text[start..end];
            while section < job.sections.len() && job.sections[section].byte_range.end.0 <= start {
                section += 1;
            }
            let mut last = section;
            while last < job.sections.len() && job.sections[last].byte_range.start.0 < end {
                last += 1;
            }
            let sections = &job.sections[section..last];
            let clipped = |value: usize| value.clamp(start, end) - start;
            // A block can be unchanged as text but now inside a long Luau
            // string or comment. Compare the fully lexed styles as well.
            let cached = self.blocks.get(index).filter(|old| {
                old.text() == text
                    && old.job.sections.len() == sections.len()
                    && old
                        .job
                        .sections
                        .iter()
                        .zip(sections)
                        .all(|(a, b)| a.byte_range.end.0 == clipped(b.byte_range.end.0) && a.format == b.format)
            });
            if let Some(old) = cached {
                blocks.push(old.clone());
            } else {
                let mut part = LayoutJob::default();
                part.text.push_str(text);
                part.wrap.max_width = f32::INFINITY;
                part.sections.reserve(sections.len());
                for s in sections {
                    let mut local = s.clone();
                    local.byte_range.start.0 = clipped(s.byte_range.start.0);
                    local.byte_range.end.0 = clipped(s.byte_range.end.0);
                    part.sections.push(local);
                }
                blocks.push(ui.fonts_mut(|f| f.layout_job(part)));
            }
            start = end + 1;
        }
        self.blocks = blocks;
        Arc::new(Galley::concat(Arc::new(job), &self.blocks, ui.ctx().pixels_per_point()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{Lang, highlight};
    use egui::text::CCursor;

    #[test]
    fn block_layout_tracks_multiline_color_blank_rows_unicode_and_font_resets() {
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        let mut draw = |text: &str, size: f32, valid: bool, reuse: Option<bool>| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let font = FontId::monospace(size);
                assert_eq!(cache.same_fonts(ui, &font), valid);
                let old = cache.blocks.get(1).cloned();
                let job = super::super::layout_job(text, highlight(Lang::Luau, text), &font);
                let expected = ui.fonts_mut(|f| f.layout_job(job.clone()));
                let actual = cache.shape(ui, job);
                if let Some(reuse) = reuse {
                    assert_eq!(Arc::ptr_eq(&old.unwrap(), &cache.blocks[1]), reuse);
                }
                assert_eq!(actual.text(), text);
                assert_eq!(actual.rows.len(), expected.rows.len());
                for (i, (a, b)) in actual.rows.iter().zip(&expected.rows).enumerate() {
                    assert!(a == b, "different text geometry at row {i}: {:?} vs {:?}", a.pos, b.pos);
                }
                assert_eq!(actual.size(), expected.size());
                for at in [0, text.chars().count() / 2, text.chars().count()] {
                    assert_eq!(actual.pos_from_cursor(CCursor::new(at)), expected.pos_from_cursor(CCursor::new(at)));
                }
            });
            out.textures_delta.clear();
        };
        let middle = "local title = 'Привет, мир!'\n".repeat(ROWS * 3);
        let text = format!("-- a\n{middle}\n\n");
        draw(&text, 14., false, None);
        draw(&text.replacen('a', "я", 1), 14., true, Some(true));
        draw(&format!("--[[\n{middle}]]\n\n"), 14., true, Some(false));
        draw(&text, 16., false, None);
        theme::apply(&ctx, 1.5);
        draw(&text, 16., false, None);
    }

    #[test]
    fn editing_a_multibyte_selection_across_blocks_preserves_copy_undo_and_redo() {
        use super::super::{Document, Drafts, editor_ui, navigation};
        use egui::{Event, Key, Modifiers};
        let root = std::path::Path::new("game");
        let path = root.join("large.luau");
        let original = format!("{}первая\nвторая\n{}", "-- Чистая строка\n".repeat(ROWS - 1), "-- константа\n".repeat(ROWS * 3));
        let mut doc = Document::loaded(&path, original.clone(), None);
        let id = egui::Id::new(("code-editor", &path));
        let ctx = egui::Context::default();
        let drafts = Drafts::at(None);
        let draw = |doc: &mut Document, events| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(920., 560.));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                ui.memory_mut(|m| m.request_focus(id));
                editor_ui(ui, doc, root, &drafts, 14.);
            });
            out.textures_delta.clear();
            assert_eq!(doc.highlight.as_ref().unwrap().1.text(), doc.text);
            out.platform_output.commands
        };
        draw(&mut doc, vec![]);
        assert!(doc.layout.blocks.len() > 2);
        let start = original[..original.find("первая").unwrap()].chars().count();
        let selection = "первая\nвторая";
        let mut state = egui::TextEdit::load_state(&ctx, id).unwrap();
        state.cursor.set_char_range(Some(navigation::selection(start, start + selection.chars().count())));
        state.store(&ctx, id);
        let copy = draw(&mut doc, vec![Event::Copy]);
        assert!(copy.iter().any(|cmd| matches!(cmd,egui::OutputCommand::CopyText(text) if text==selection)));
        let replacement = "замена ✨";
        draw(&mut doc, vec![Event::Text(replacement.into())]);
        let edited = original.replace(selection, replacement);
        assert!(doc.text == edited);
        let key = |modifiers| {
            [true, false].map(|pressed| Event::Key { key: Key::Z, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
        };
        draw(&mut doc, key(Modifiers::COMMAND));
        assert!(doc.text == original);
        draw(&mut doc, key(Modifiers::COMMAND | Modifiers::SHIFT));
        assert!(doc.text == edited);
    }
}

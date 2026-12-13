//! A code document never wraps. Reuse unchanged runs of complete rows rather than
//! hashing and shaping every paragraph again after a single key. Keep one full
//! text buffer and one galley so selection, IME, history and navigation still use
//! egui's native character offsets.
use super::{Arc, FontId, LayoutJob, egui, theme};
use crate::syntax::{self, Lang, Span};
use egui::Galley;
use std::ops::Range;

const ROWS: usize = 128;

#[derive(Default)]
pub(super) struct Cache {
    marker: Option<Arc<Galley>>,
    lang: Option<Lang>,
    spans: Vec<Span>,
    blocks: Vec<Arc<Galley>>,
}

impl Cache {
    /// A galley holds UVs into a particular font texture. The fonts cache
    /// releases this tiny marker when rebuilt (or after a hidden tab skipped a
    /// frame). Never reuse the old rows after that, even at the same DPI.
    pub(super) fn unchanged_fonts(&mut self, ui: &egui::Ui, font: &FontId, lang: Lang) -> bool {
        let marker = ui.fonts_mut(|f| f.layout_no_wrap("AaЯ".to_owned(), font.clone(), theme::TEXT));
        if self.lang == Some(lang) && self.marker.as_ref().is_some_and(|last| Arc::ptr_eq(last, &marker)) {
            return true;
        }
        self.marker = Some(marker);
        self.blocks.clear();
        false
    }

    pub(super) fn tokenize(&mut self, lang: Lang, old: Option<&str>, text: &str) -> &[Span] {
        let reused = self.lang == Some(lang)
            && text.len() >= 8192
            && old.is_some_and(|old| syntax::refresh_script(lang, old, text, &mut self.spans));
        if !reused {
            self.spans = syntax::highlight(lang, text);
        }
        self.lang = Some(lang);
        &self.spans
    }

    /// Keep a suffix in the same blocks when Enter or a paste moves it by
    /// one row. Fixed row numbers would otherwise miss *every* cache entry
    /// below a line inserted near the top of a long script.
    fn ranges(&self, text: &str) -> Vec<(Range<usize>, Option<usize>)> {
        let mut ranges = Vec::with_capacity(self.blocks.len());
        let mut left = 0;
        for (index, old) in self.blocks.iter().enumerate() {
            // Do not accumulate tiny blocks after repeated adjacent pastes.
            if old.rows.len() < ROWS / 2 {
                break;
            }
            let end = left + old.text().len();
            if end + 1 >= text.len() || text.as_bytes()[end] != b'\n' || text.get(left..end) != Some(old.text()) {
                break;
            }
            ranges.push((left..end, Some(index)));
            left = end + 1;
        }
        let mut right = text.len();
        let mut tail = Vec::new();
        for index in (ranges.len()..self.blocks.len()).rev() {
            if index + 1 < self.blocks.len() && self.blocks[index].rows.len() < ROWS / 2 {
                break;
            }
            let old = self.blocks[index].text();
            let Some(start) = right.checked_sub(old.len()) else { break };
            if start <= left + 1 || text.as_bytes()[start - 1] != b'\n' || text.get(start..right) != Some(old) {
                break;
            }
            tail.push((start..right, Some(index)));
            right = start - 1;
        }
        // Galley::concat inserts one newline at each boundary. Never strip
        // the final newline: egui gives it a real, editable blank last row.
        let breaks = text[left..right].match_indices('\n').skip(ROWS - 1).step_by(ROWS).map(|(i, _)| i + left);
        let mut start = left;
        for end in breaks.filter(|&i| i + 1 < right).chain([right]) {
            ranges.push((start..end, None));
            start = end + 1;
        }
        ranges.extend(tail.into_iter().rev());
        ranges
    }

    pub(super) fn shape(&mut self, ui: &egui::Ui, text: &str, font: &FontId) -> Arc<Galley> {
        if text.len() < 8192 || text.match_indices('\n').nth(ROWS).is_none() {
            self.blocks.clear();
            let job = super::layout_job(text, std::mem::take(&mut self.spans), font);
            return ui.fonts_mut(|f| f.layout_job(job));
        }
        let mut section = 0;
        let mut blocks = Vec::with_capacity(self.blocks.len());
        for (range, candidate) in self.ranges(text) {
            let (start, end) = (range.start, range.end);
            let part = &text[start..end];
            while section < self.spans.len() && self.spans[section].0.end <= start {
                section += 1;
            }
            let mut last = section;
            while last < self.spans.len() && self.spans[last].0.start < end {
                last += 1;
            }
            let spans = &self.spans[section..last];
            let clipped = |value: usize| value.clamp(start, end) - start;
            // A block can be unchanged as text but now inside a long Luau
            // string or comment. Compare the fully lexed styles as well.
            let cached = candidate.map(|index| &self.blocks[index]).filter(|old| {
                old.job.sections.len() == spans.len()
                    && old
                        .job
                        .sections
                        .iter()
                        .zip(spans)
                        .all(|(a, (r, t))| a.byte_range.end.0 == clipped(r.end) && a.format.color == theme::token_color(*t))
            });
            if let Some(old) = cached {
                blocks.push(old.clone());
            } else {
                let runs = spans.iter().map(|(r, t)| (clipped(r.start)..clipped(r.end), *t)).collect();
                let job = super::layout_job(part, runs, font);
                blocks.push(ui.fonts_mut(|f| f.layout_job(job)));
            }
        }
        self.blocks = blocks;
        // Child jobs own the coloured runs and their already-tessellated rows.
        // TextEdit needs the complete logical source for selection, not another
        // copy of the hundreds of thousands of per-token formatting records.
        let source = LayoutJob::simple(text.to_owned(), font.clone(), theme::TEXT, f32::INFINITY);
        Arc::new(Galley::concat(Arc::new(source), &self.blocks, ui.ctx().pixels_per_point()))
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
        let mut previous = None::<String>;
        let mut draw = |text: &str, size: f32, valid: bool, reuse: Option<bool>| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let font = FontId::monospace(size);
                assert_eq!(cache.unchanged_fonts(ui, &font, Lang::Luau), valid);
                let old = cache.blocks.get(1).cloned();
                let job = super::super::layout_job(text, highlight(Lang::Luau, text), &font);
                let expected = ui.fonts_mut(|f| f.layout_job(job));
                assert_eq!(cache.tokenize(Lang::Luau, previous.as_deref(), text), highlight(Lang::Luau, text));
                let actual = cache.shape(ui, text, &font);
                previous = Some(text.to_owned());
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
        draw(&text.replacen('a', "я\n-- вторая", 1), 14., true, None);
        draw(&text, 14., true, None);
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

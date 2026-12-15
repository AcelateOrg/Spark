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

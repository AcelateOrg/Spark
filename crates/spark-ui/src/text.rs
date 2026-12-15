//! Fonts and the glyph atlas used by 2D text. Pure CPU data: the renderer uploads the atlas when it changes.
//!
//! The built-in font is Noto Sans (Latin, Cyrillic, Greek; SIL Open Font License, see assets/fonts/OFL.txt).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use glam::Vec2;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

use spark_types::ImageData;

const DEFAULT_FONT: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");
/// Side of the glyph atlas at first; it doubles when a frame needs more glyphs, up to [`MAX_ATLAS_SIZE`].
const ATLAS_SIZE: u32 = 1024;
/// 4096² RGBA is 64 MB: more text than this in one frame is redrawn from a rebuilt atlas every frame (and warned once).
const MAX_ATLAS_SIZE: u32 = 4096;
const PAD: u32 = 1;
/// Glyphs bigger than this (in raster pixels) are drawn at this size and scaled up.
pub const MAX_GLYPH_PX: u16 = 256;

/// Handle to a loaded font. `FontId::DEFAULT` is the built-in font.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontId(pub u32);

impl FontId {
    pub const DEFAULT: FontId = FontId(0);
}

/// A rasterized glyph in the atlas. Distances are in raster pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Glyph {
    /// Top-left of the bitmap relative to the pen position on the baseline (Y down).
    pub offset: Vec2,
    /// Bitmap size (zero for spaces).
    pub size: Vec2,
    pub uv_min: Vec2,
    pub uv_max: Vec2,
    /// How far the pen moves after this glyph.
    pub advance: f32,
}

/// Vertical metrics of a font at a pixel size (raster pixels).
#[derive(Clone, Copy, Debug)]
pub struct LineMetrics {
    pub ascent: f32,
    pub line_height: f32,
}

/// All fonts + one shared glyph atlas (RGBA: white with coverage in alpha).
pub struct Fonts {
    fonts: Vec<fontdue::Font>,
    font_data: Vec<ShapingFont>,
    paths: HashMap<PathBuf, FontId>,
    /// Asked, in order, for characters the wanted font does not have (then the built-in font).
    fallbacks: Vec<FontId>,
    cache: HashMap<(u32, u16, u16), Glyph>,
    shaped: HashMap<(FontId, u16, String), ShapedLine>,
    atlas: ImageData,
    version: u64,
    cursor: (u32, u32),
    row_height: u32,
    /// The atlas is rebuilt next frame (fallbacks changed, or it overflowed).
    full: bool,
    /// A glyph did not fit this frame: the atlas grows next frame.
    overflowed: bool,
    /// The largest atlas overflowed once: said in the log, not again.
    warned: bool,
}

struct ShapingFont {
    bytes: std::sync::Arc<[u8]>,
    data: harfrust::ShaperData,
}

impl ShapingFont {
    fn new(bytes: std::sync::Arc<[u8]>) -> Option<Self> {
        // fontdue defaults to face zero for both standalone fonts and TrueType collections.
        let face = harfrust::FontRef::from_index(&bytes, 0).ok()?;
        let data = harfrust::ShaperData::new(&face);
        Some(Self { bytes, data })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ShapedGlyph {
    font: FontId,
    index: u16,
    /// Origin relative to the line baseline, in raster pixels.
    pub(crate) origin: Vec2,
    cluster: usize,
    pen: f32,
    advance: f32,
    rtl: bool,
}

#[derive(Clone, Default)]
pub(crate) struct ShapedLine {
    pub(crate) glyphs: Vec<ShapedGlyph>,
    pub(crate) width: f32,
}

impl ShapedLine {
    /// X positions of the logical character boundaries. A ligature shares its advance among its source characters.
    pub(crate) fn carets(&self, text: &str) -> Vec<f32> {
        let mut spans = std::collections::BTreeMap::<usize, (f32, f32, bool)>::new();
        for glyph in &self.glyphs {
            let end = glyph.pen + glyph.advance;
            let (left, right) = (glyph.pen.min(end), glyph.pen.max(end));
            let span = spans.entry(glyph.cluster).or_insert((left, right, glyph.rtl));
            span.0 = span.0.min(left);
            span.1 = span.1.max(right);
        }
        let mut carets = vec![0.0; text.chars().count() + 1];
        let mut spans = spans.into_iter().peekable();
        let mut position = 0;
        if let Some((first, _)) = spans.peek() {
            position = text[..*first].chars().count();
        }
        while let Some((start, (left, right, rtl))) = spans.next() {
            let end = spans.peek().map_or(text.len(), |(start, _)| *start);
            let count = text[start..end].chars().count();
            let (from, to) = if rtl { (right, left) } else { (left, right) };
            for gap in 0..=count {
                carets[position + gap] = from + (to - from) * gap as f32 / count.max(1) as f32;
            }
            position += count;
        }
        carets
    }
}

impl std::fmt::Debug for Fonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fonts").field("fonts", &self.fonts.len()).field("glyphs", &self.cache.len()).finish()
    }
}

impl Default for Fonts {
    fn default() -> Self {
        Self::new()
    }
}

impl Fonts {
    pub fn new() -> Self {
        let default = fontdue::Font::from_bytes(DEFAULT_FONT, fontdue::FontSettings::default()).expect("built-in font");
        Self {
            fonts: vec![default],
            font_data: vec![ShapingFont::new(DEFAULT_FONT.into()).expect("built-in shaping font")],
            paths: HashMap::new(),
            fallbacks: Vec::new(),
            cache: HashMap::new(),
            shaped: HashMap::new(),
            atlas: ImageData::new(ATLAS_SIZE, ATLAS_SIZE, vec![0; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize]),
            version: 1,
            cursor: (PAD, PAD),
            row_height: 0,
            full: false,
            overflowed: false,
            warned: false,
        }
    }

    fn size(&self) -> u32 {
        self.atlas.width
    }

    /// Loads a .ttf / .otf file once; later calls with the same path return the same id.
    pub fn load(&mut self, path: &Path) -> Result<FontId, String> {
        if let Some(&id) = self.paths.get(path) {
            return Ok(id);
        }
        let bytes = spark_types::vfs::read(path).map_err(|e| format!("cannot read font: {e}"))?;
        let bytes: std::sync::Arc<[u8]> = bytes.into();
        let font = fontdue::Font::from_bytes(bytes.clone(), fontdue::FontSettings::default())
            .map_err(|e| format!("'{}' is not a valid .ttf/.otf font: {e}", path.display()))?;
        let shaping = ShapingFont::new(bytes).ok_or_else(|| format!("cannot shape text with '{}'", path.display()))?;
        self.fonts.push(font);
        self.font_data.push(shaping);
        let id = FontId(self.fonts.len() as u32 - 1);
        self.paths.insert(path.to_path_buf(), id);
        Ok(id)
    }

    /// Fonts for characters that a font does not have (Japanese, emoji outlines, ...).
    pub fn set_fallbacks(&mut self, fonts: Vec<FontId>) {
        self.fallbacks = fonts;
        self.shaped.clear();
        // Glyphs that were missing may exist now.
        self.full = true;
    }

    pub fn fallbacks(&self) -> &[FontId] {
        &self.fallbacks
    }

    /// The font that has `ch`: the wanted one, a fallback, the built-in one, or the wanted one again (its "missing" box).
    fn font_with(&self, font: FontId, ch: char) -> FontId {
        let has = |f: &FontId| self.fonts.get(f.0 as usize).is_some_and(|f| f.lookup_glyph_index(ch) != 0);
        std::iter::once(font).chain(self.fallbacks.iter().copied()).chain([FontId::DEFAULT]).find(has).unwrap_or(font)
    }

    pub fn contains(&self, font: FontId) -> bool {
        (font.0 as usize) < self.fonts.len()
    }

    fn font(&self, font: FontId) -> &fontdue::Font {
        self.fonts.get(font.0 as usize).unwrap_or(&self.fonts[0])
    }

    pub fn line_metrics(&self, font: FontId, px: u16) -> LineMetrics {
        let px = px as f32;
        match self.font(font).horizontal_line_metrics(px) {
            Some(m) => LineMetrics { ascent: m.ascent, line_height: m.new_line_size },
            None => LineMetrics { ascent: px * 0.8, line_height: px * 1.2 },
        }
    }

    pub fn kern(&self, font: FontId, left: char, right: char, px: u16) -> f32 {
        self.font(font).horizontal_kern(left, right, px as f32).unwrap_or(0.0)
    }

    /// The glyph for `ch` at `px` pixels, rasterized into the atlas on first use.
    pub fn glyph(&mut self, font: FontId, ch: char, px: u16) -> Glyph {
        let font = if self.contains(font) { font } else { FontId::DEFAULT };
        let found = self.font_with(font, ch);
        let index = self.font(found).lookup_glyph_index(ch);
        self.glyph_index(found, index, px)
    }

    pub(crate) fn draw_shaped_glyph(&mut self, glyph: ShapedGlyph, px: u16) -> Glyph {
        self.glyph_index(glyph.font, glyph.index, px)
    }

    fn glyph_index(&mut self, font: FontId, index: u16, px: u16) -> Glyph {
        let key = (font.0, index, px);
        if let Some(g) = self.cache.get(&key) {
            return *g;
        }
        let (m, bitmap) = self.font(font).rasterize_indexed(index, px as f32);
        let mut glyph = Glyph {
            offset: Vec2::new(m.xmin as f32, -(m.ymin as f32 + m.height as f32)),
            size: Vec2::new(m.width as f32, m.height as f32),
            advance: m.advance_width,
            ..Default::default()
        };
        if m.width > 0 && m.height > 0 {
            match self.pack(m.width as u32, m.height as u32) {
                Some((x, y)) => {
                    let size = self.size();
                    for row in 0..m.height {
                        for col in 0..m.width {
                            let i = (((y + row as u32) * size + x + col as u32) * 4) as usize;
                            self.atlas.pixels[i..i + 4].copy_from_slice(&[255, 255, 255, bitmap[row * m.width + col]]);
                        }
                    }
                    let s = size as f32;
                    glyph.uv_min = Vec2::new(x as f32 / s, y as f32 / s);
                    glyph.uv_max = Vec2::new((x + m.width as u32) as f32 / s, (y + m.height as u32) as f32 / s);
                    self.version += 1;
                }
                // Atlas is full: skip drawing this glyph now; the atlas grows (or is rebuilt) next frame.
                None => {
                    self.full = true;
                    self.overflowed = true;
                    glyph.size = Vec2::ZERO;
                    return glyph;
                }
            }
        }
        self.cache.insert(key, glyph);
        glyph
    }

    /// Shapes runs in visual order, preserving grapheme clusters when selecting a fallback font.
    pub(crate) fn shape(&mut self, text: &str, font: FontId, px: u16) -> ShapedLine {
        let key = (font, px, text.to_string());
        if let Some(line) = self.shaped.get(&key) {
            return line.clone();
        }
        let mut line = ShapedLine::default();
        let bidi = unicode_bidi::BidiInfo::new(text, None);
        for paragraph in &bidi.paragraphs {
            let (levels, runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
            for range in runs {
                let rtl = levels[range.start].is_rtl();
                let base = range.start;
                let content = &text[range];
                let mut segments: Vec<(usize, usize, FontId, Option<Script>)> = Vec::new();
                for (offset, cluster) in content.grapheme_indices(true) {
                    let ch = cluster.chars().next().unwrap_or(' ');
                    let found = self.font_with(font, ch);
                    let script = cluster.chars().map(|ch| ch.script()).find(|script| !matches!(script, Script::Common | Script::Inherited));
                    if let Some((_, end, previous, previous_script)) = segments.last_mut()
                        && *previous == found
                        && (script.is_none() || previous_script.is_none() || *previous_script == script)
                    {
                        *end = offset + cluster.len();
                        *previous_script = previous_script.or(script);
                        continue;
                    }
                    segments.push((offset, offset + cluster.len(), found, script));
                }
                if rtl {
                    segments.reverse();
                }
                for (start, end, font, _) in segments {
                    let source = self.font_data.get(font.0 as usize).unwrap_or(&self.font_data[0]);
                    let Ok(face) = harfrust::FontRef::from_index(&source.bytes, 0) else { continue };
                    let shaper = source.data.shaper(&face).build();
                    let factor = f32::from(px) / shaper.units_per_em().max(1) as f32;
                    let mut buffer = harfrust::UnicodeBuffer::new();
                    buffer.push_str(&content[start..end]);
                    buffer.set_direction(if rtl { harfrust::Direction::RightToLeft } else { harfrust::Direction::LeftToRight });
                    buffer.guess_segment_properties();
                    let glyphs = shaper.shape(buffer, harfrust::ShapeOptions::default());
                    for (glyph, position) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
                        let advance = position.x_advance as f32 * factor;
                        line.glyphs.push(ShapedGlyph {
                            font,
                            index: glyph.glyph_id as u16,
                            origin: Vec2::new(line.width + position.x_offset as f32 * factor, -position.y_offset as f32 * factor),
                            cluster: base + start + glyph.cluster as usize,
                            pen: line.width,
                            advance,
                            rtl,
                        });
                        line.width += advance;
                    }
                }
            }
        }
        if text.len() <= 4096 {
            if self.shaped.len() >= 256 {
                self.shaped.clear();
            }
            self.shaped.insert(key, line.clone());
        }
        line
    }

    fn pack(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let size = self.size();
        if w + 2 * PAD > size || h + 2 * PAD > size {
            return None;
        }
        if self.cursor.0 + w + PAD > size {
            self.cursor = (PAD, self.cursor.1 + self.row_height + PAD);
            self.row_height = 0;
        }
        if self.cursor.1 + h + PAD > size {
            return None;
        }
        let at = self.cursor;
        self.cursor.0 += w + PAD;
        self.row_height = self.row_height.max(h);
        Some(at)
    }

    /// Call once per frame: rebuilds the atlas if it overflowed last frame (twice as large, up to the limit).
    pub fn begin_frame(&mut self) {
        if !self.full {
            return;
        }
        self.full = false;
        self.cache.clear();
        self.cursor = (PAD, PAD);
        self.row_height = 0;
        self.version += 1;
        let size = self.size();
        if std::mem::take(&mut self.overflowed) {
            if size < MAX_ATLAS_SIZE {
                let size = size * 2;
                self.atlas = ImageData::new(size, size, vec![0; (size * size * 4) as usize]);
                log::debug!("glyph atlas grown to {size}x{size}");
                return;
            }
            if !std::mem::replace(&mut self.warned, true) {
                log::warn!(
                    "text: one frame draws more different glyphs (characters x sizes x fonts) than a {MAX_ATLAS_SIZE}x{MAX_ATLAS_SIZE} atlas holds; \
                     some text is missing or flickers. Use fewer text sizes, or draw big text as an image"
                );
            }
        }
        self.atlas.pixels.fill(0);
    }

    /// RGBA atlas image (white, coverage in alpha). Not sRGB-encoded.
    pub fn atlas(&self) -> &ImageData {
        &self.atlas
    }

    /// Changes whenever the atlas pixels change.
    pub fn version(&self) -> u64 {
        self.version
    }
}

/// Splits `text` into lines at `\n` and, if `max_width` is set, wraps words so no line is wider.
/// `width_of` measures a string.
pub fn wrap_lines(text: &str, max_width: Option<f32>, mut width_of: impl FnMut(&str) -> f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let Some(max) = max_width.filter(|w| *w > 0.0) else {
            out.push(para.to_string());
            continue;
        };
        let mut line = String::new();
        for word in para.split(' ') {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if width_of(&candidate) <= max || line.is_empty() && width_of(word) <= max {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            // A single word wider than the line: break it by grapheme clusters.
            if width_of(word) > max {
                let mut part = String::new();
                for cluster in word.graphemes(true) {
                    let before = part.len();
                    part.push_str(cluster);
                    if before > 0 && width_of(&part) > max {
                        part.truncate(before);
                        out.push(std::mem::take(&mut part));
                        part.push_str(cluster);
                    }
                }
                line = part;
            } else {
                line = word.to_string();
            }
        }
        out.push(line);
    }
    out
}

//! Glyphs with their own colors: emoji fonts keep them as painted shapes (COLR 0 and 1) or as pictures (sbix, CBDT).

use skrifa::bitmap::{BitmapData, BitmapGlyph, Origin};
use skrifa::color::{Brush, ColorPainter, ColorStop, CompositeMode, Extend, Transform};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::prelude::*;
use skrifa::raw::TableProvider;
use tiny_skia::{FillRule, Mask, PathBuilder};

/// A drawn glyph: straight alpha, colors as in an sRGB picture.
pub(crate) struct Painted {
    pub width: usize,
    pub height: usize,
    /// Top left corner from the pen on the baseline, Y down.
    pub left: i32,
    pub top: i32,
    pub advance: f32,
    pub pixels: Vec<u8>,
}

pub(crate) fn has_colors(bytes: &[u8]) -> bool {
    FontRef::from_index(bytes, 0).is_ok_and(|f| f.colr().is_ok() || f.sbix().is_ok() || f.cbdt().is_ok())
}

/// The glyph at `px` pixels, or `None` when it has no colors of its own.
pub(crate) fn paint(bytes: &[u8], index: u16, px: u16) -> Option<Painted> {
    let font = FontRef::from_index(bytes, 0).ok()?;
    let glyph = GlyphId::from(index);
    let size = Size::new(f32::from(px));
    let advance = font.glyph_metrics(size, LocationRef::default()).advance_width(glyph).unwrap_or(f32::from(px));
    let units = f32::from(font.head().ok()?.units_per_em()).max(1.0);
    if let Some(shape) = font.color_glyphs().get(glyph) {
        return paint_shape(&font, &shape, f32::from(px), units, advance);
    }
    let picture = font.bitmap_strikes().glyph_for_size(size, glyph)?;
    paint_picture(&picture, f32::from(px), units, advance)
}

type Pixel = [f32; 4];

/// Colors are multiplied by their alpha while they are mixed.
struct Painter<'a> {
    font: &'a FontRef<'a>,
    colors: Vec<Pixel>,
    width: usize,
    height: usize,
    transforms: Vec<Transform>,
    /// Coverage inside all the clips so far; `None` = everything.
    clips: Vec<Option<Vec<u8>>>,
    layers: Vec<(Vec<Pixel>, CompositeMode)>,
}

fn paint_shape(font: &FontRef, shape: &skrifa::color::ColorGlyph, px: f32, units: f32, advance: f32) -> Option<Painted> {
    // Room around the em square; what stays empty is cut off below.
    let (left, top) = ((px * 0.3).ceil(), (px * 1.25).ceil());
    let width = (advance.max(px) + left * 2.0).ceil() as usize;
    let height = (top + px * 0.5).ceil() as usize;
    let k = px / units;
    let palettes = font.color_palettes();
    let palette = palettes.get(0)?;
    let colors = palette.colors().iter().map(|c| [c.red, c.green, c.blue, c.alpha].map(|v| f32::from(v) / 255.0)).collect();
    let mut painter = Painter {
        font,
        colors,
        width,
        height,
        transforms: vec![Transform { xx: k, yx: 0.0, xy: 0.0, yy: -k, dx: left, dy: top }],
        clips: vec![None],
        layers: vec![(vec![[0.0; 4]; width * height], CompositeMode::SrcOver)],
    };
    shape.paint(LocationRef::default(), &mut painter).ok()?;
    let (pixels, _) = painter.layers.swap_remove(0);
    Some(cut(&pixels, width, height, -left as i32, -top as i32, advance))
}

/// Without the empty rows and columns, with straight alpha.
fn cut(pixels: &[Pixel], width: usize, height: usize, left: i32, top: i32, advance: f32) -> Painted {
    let seen = |p: &Pixel| p[3] > 1.0 / 512.0;
    let rows: Vec<usize> = (0..height).filter(|y| pixels[y * width..(y + 1) * width].iter().any(seen)).collect();
    let columns: Vec<usize> = (0..width).filter(|x| (0..height).any(|y| seen(&pixels[y * width + x]))).collect();
    let (Some(&y0), Some(&y1), Some(&x0), Some(&x1)) = (rows.first(), rows.last(), columns.first(), columns.last()) else {
        return Painted { width: 0, height: 0, left: 0, top: 0, advance, pixels: Vec::new() };
    };
    let mut out = Vec::with_capacity((x1 - x0 + 1) * (y1 - y0 + 1) * 4);
    for y in y0..=y1 {
        for p in &pixels[y * width + x0..=y * width + x1] {
            let a = p[3].clamp(0.0, 1.0);
            let k = if a > 0.0 { 255.0 / a } else { 0.0 };
            out.extend([p[0] * k, p[1] * k, p[2] * k, a * 255.0].map(|v| (v + 0.5).clamp(0.0, 255.0) as u8));
        }
    }
    Painted { width: x1 - x0 + 1, height: y1 - y0 + 1, left: left + x0 as i32, top: top + y0 as i32, advance, pixels: out }
}

/// Outlines arrive in font units.
struct Pen(PathBuilder);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(cx, cy, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.cubic_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

impl Painter<'_> {
    fn transform(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn clip_to(&mut self, path: Option<tiny_skia::Path>) {
        let t = self.transform();
        let mut mask = path.and_then(|path| {
            let mut mask = Mask::new(self.width as u32, self.height as u32)?;
            mask.fill_path(&path, FillRule::Winding, true, tiny_skia::Transform::from_row(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy));
            Some(mask.data().to_vec())
        });
        // Nothing to draw inside of: nothing passes.
        let mask = mask.get_or_insert_with(|| vec![0; self.width * self.height]);
        if let Some(Some(outer)) = self.clips.last() {
            for (m, o) in mask.iter_mut().zip(outer) {
                *m = (u16::from(*m) * u16::from(*o) / 255) as u8;
            }
        }
        self.clips.push(Some(std::mem::take(mask)));
    }

    /// Multiplied by its alpha.
    fn color(&self, index: u16, alpha: f32) -> Pixel {
        // 0xffff is the color of the text; a glyph with colors keeps to its own, so it is black here.
        let [r, g, b, a] = self.colors.get(usize::from(index)).copied().unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let a = a * alpha;
        [r * a, g * a, b * a, a]
    }

    fn stops(&self, stops: &[ColorStop]) -> Vec<(f32, Pixel)> {
        stops.iter().map(|s| (s.offset, self.color(s.palette_index, s.alpha))).collect()
    }
}

fn along(stops: &[(f32, Pixel)], extend: Extend, t: f32) -> Pixel {
    let t = match extend {
        Extend::Repeat => t.rem_euclid(1.0),
        Extend::Reflect => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
        _ => t,
    };
    let Some(after) = stops.iter().position(|s| s.0 > t) else { return stops.last().map_or([0.0; 4], |s| s.1) };
    if after == 0 {
        return stops[0].1;
    }
    let ((from, a), (to, b)) = (stops[after - 1], stops[after]);
    let k = (t - from) / (to - from).max(1e-6);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

/// Where between two circles a point lies: the larger answer whose circle exists.
fn between(c0: [f32; 2], r0: f32, c1: [f32; 2], r1: f32, p: [f32; 2]) -> Option<f32> {
    let (dx, dy, dr) = (c1[0] - c0[0], c1[1] - c0[1], r1 - r0);
    let (x, y) = (p[0] - c0[0], p[1] - c0[1]);
    let a = dx * dx + dy * dy - dr * dr;
    let b = x * dx + y * dy + r0 * dr;
    let c = x * x + y * y - r0 * r0;
    let fits = |t: f32| (r0 + t * dr >= 0.0).then_some(t);
    if a.abs() < 1e-6 {
        return if b.abs() < 1e-9 { None } else { fits(c / (2.0 * b)) };
    }
    let under = b * b - a * c;
    if under < 0.0 {
        return None;
    }
    let root = under.sqrt();
    let (one, two) = ((b + root) / a, (b - root) / a);
    fits(one.max(two)).or_else(|| fits(one.min(two)))
}

fn inverse(t: Transform) -> Option<Transform> {
    let det = t.xx * t.yy - t.xy * t.yx;
    if det.abs() < 1e-12 {
        return None;
    }
    let (xx, xy, yx, yy) = (t.yy / det, -t.xy / det, -t.yx / det, t.xx / det);
    Some(Transform { xx, yx, xy, yy, dx: -(xx * t.dx + xy * t.dy), dy: -(yx * t.dx + yy * t.dy) })
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, t: Transform) {
        self.transforms.push(self.transform() * t);
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        let mut pen = Pen(PathBuilder::new());
        if let Some(outline) = self.font.outline_glyphs().get(glyph) {
            let _ = outline.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::default()), &mut pen);
        }
        self.clip_to(pen.0.finish());
    }

    fn push_clip_box(&mut self, b: skrifa::metrics::BoundingBox) {
        let rect = tiny_skia::Rect::from_ltrb(b.x_min, b.y_min, b.x_max, b.y_max);
        self.clip_to(rect.map(PathBuilder::from_rect));
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let Some(back) = inverse(self.transform()) else { return };
        let color: Box<dyn Fn([f32; 2]) -> Pixel> = match brush {
            Brush::Solid { palette_index, alpha } => {
                let c = self.color(palette_index, alpha);
                Box::new(move |_| c)
            }
            Brush::LinearGradient { p0, p1, color_stops, extend } => {
                let stops = self.stops(color_stops);
                let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
                let len = (dx * dx + dy * dy).max(1e-9);
                Box::new(move |p| along(&stops, extend, ((p[0] - p0.x) * dx + (p[1] - p0.y) * dy) / len))
            }
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => {
                let stops = self.stops(color_stops);
                Box::new(move |p| between([c0.x, c0.y], r0, [c1.x, c1.y], r1, p).map_or([0.0; 4], |t| along(&stops, extend, t)))
            }
            Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => {
                let stops = self.stops(color_stops);
                let span = end_angle - start_angle;
                Box::new(move |p| {
                    // Clockwise degrees, as skrifa gives them.
                    let angle = -(p[1] - c0.y).atan2(p[0] - c0.x).to_degrees();
                    along(&stops, extend, (angle.rem_euclid(360.0) - start_angle) / if span.abs() < 1e-6 { 1e-6 } else { span })
                })
            }
        };
        let clip = self.clips.last().and_then(Option::as_ref);
        let Some((layer, _)) = self.layers.last_mut() else { return };
        for (i, under) in layer.iter_mut().enumerate() {
            let cover = clip.map_or(1.0, |c| f32::from(c[i]) / 255.0);
            if cover == 0.0 {
                continue;
            }
            let (x, y) = ((i % self.width) as f32 + 0.5, (i / self.width) as f32 + 0.5);
            let over = color([back.xx * x + back.xy * y + back.dx, back.yx * x + back.yy * y + back.dy]).map(|v| v * cover);
            *under = std::array::from_fn(|c| over[c] + under[c] * (1.0 - over[3]));
        }
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        self.layers.push((vec![[0.0; 4]; self.width * self.height], mode));
    }

    fn pop_layer(&mut self) {
        if self.layers.len() < 2 {
            return;
        }
        let Some((top, mode)) = self.layers.pop() else { return };
        let clip = self.clips.last().and_then(Option::as_ref);
        let Some((under, _)) = self.layers.last_mut() else { return };
        for (i, (d, s)) in under.iter_mut().zip(top).enumerate() {
            let cover = clip.map_or(1.0, |c| f32::from(c[i]) / 255.0);
            let mixed = composite(mode, s, *d);
            *d = std::array::from_fn(|c| d[c] + (mixed[c] - d[c]) * cover);
        }
    }
}

/// `s` over `d`, both multiplied by their alpha.
fn composite(mode: CompositeMode, s: Pixel, d: Pixel) -> Pixel {
    let (sa, da) = (s[3], d[3]);
    // How much of the one and of the other stays (Porter and Duff).
    let weights = match mode {
        CompositeMode::Clear => Some((0.0, 0.0)),
        CompositeMode::Src => Some((1.0, 0.0)),
        CompositeMode::Dest => Some((0.0, 1.0)),
        CompositeMode::SrcOver => Some((1.0, 1.0 - sa)),
        CompositeMode::DestOver => Some((1.0 - da, 1.0)),
        CompositeMode::SrcIn => Some((da, 0.0)),
        CompositeMode::DestIn => Some((0.0, sa)),
        CompositeMode::SrcOut => Some((1.0 - da, 0.0)),
        CompositeMode::DestOut => Some((0.0, 1.0 - sa)),
        CompositeMode::SrcAtop => Some((da, 1.0 - sa)),
        CompositeMode::DestAtop => Some((1.0 - da, sa)),
        CompositeMode::Xor => Some((1.0 - da, 1.0 - sa)),
        CompositeMode::Plus => Some((1.0, 1.0)),
        _ => None,
    };
    if let Some((a, b)) = weights {
        return std::array::from_fn(|c| (s[c] * a + d[c] * b).min(1.0));
    }
    let plain = |p: Pixel| [p[0], p[1], p[2]].map(|v| if p[3] > 0.0 { v / p[3] } else { 0.0 });
    let (sc, dc) = (plain(s), plain(d));
    let light = |c: [f32; 3]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let range = |c: [f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    // `c` with another lightness and, first, another saturation.
    let tone = |c: [f32; 3], saturation: Option<f32>, to: f32| {
        let mut c = c;
        if let Some(saturation) = saturation {
            let (low, span) = (c[0].min(c[1]).min(c[2]), range(c));
            c = c.map(|v| if span > 0.0 { (v - low) / span * saturation } else { 0.0 });
        }
        let shift = to - light(c);
        let c = c.map(|v| v + shift);
        let (l, low, high) = (light(c), c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        c.map(|v| {
            let v = if low < 0.0 { l + (v - l) * l / (l - low).max(1e-6) } else { v };
            if high > 1.0 { l + (v - l) * (1.0 - l) / (high - l).max(1e-6) } else { v }
        })
    };
    let hard = |s: f32, d: f32| if s <= 0.5 { 2.0 * s * d } else { 1.0 - 2.0 * (1.0 - s) * (1.0 - d) };
    let each = |f: &dyn Fn(f32, f32) -> f32| -> [f32; 3] { std::array::from_fn(|c| f(sc[c], dc[c])) };
    let mixed = match mode {
        CompositeMode::Screen => each(&|s, d| s + d - s * d),
        CompositeMode::Overlay => each(&|s, d| hard(d, s)),
        CompositeMode::Darken => each(&f32::min),
        CompositeMode::Lighten => each(&f32::max),
        CompositeMode::ColorDodge => each(&|s, d| if d <= 0.0 { 0.0 } else { (d / (1.0 - s).max(1e-6)).min(1.0) }),
        CompositeMode::ColorBurn => each(&|s, d| if d >= 1.0 { 1.0 } else { 1.0 - ((1.0 - d) / s.max(1e-6)).min(1.0) }),
        CompositeMode::HardLight => each(&hard),
        CompositeMode::SoftLight => each(&|s, d| {
            if s <= 0.5 {
                d - (1.0 - 2.0 * s) * d * (1.0 - d)
            } else {
                let g = if d <= 0.25 { ((16.0 * d - 12.0) * d + 4.0) * d } else { d.sqrt() };
                d + (2.0 * s - 1.0) * (g - d)
            }
        }),
        CompositeMode::Difference => each(&|s, d| (s - d).abs()),
        CompositeMode::Exclusion => each(&|s, d| s + d - 2.0 * s * d),
        CompositeMode::Multiply => each(&|s, d| s * d),
        CompositeMode::HslHue => tone(sc, Some(range(dc)), light(dc)),
        CompositeMode::HslSaturation => tone(dc, Some(range(sc)), light(dc)),
        CompositeMode::HslColor => tone(sc, None, light(dc)),
        CompositeMode::HslLuminosity => tone(dc, None, light(sc)),
        _ => sc,
    };
    let c = |i: usize| s[i] * (1.0 - da) + d[i] * (1.0 - sa) + sa * da * mixed[i];
    [c(0), c(1), c(2), sa + da - sa * da]
}

fn paint_picture(glyph: &BitmapGlyph, px: f32, units: f32, advance: f32) -> Option<Painted> {
    let (width, height, pixels): (u32, u32, Vec<Pixel>) = match &glyph.data {
        BitmapData::Png(png) => {
            let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.to_rgba8();
            let multiplied = image.pixels().map(|p| {
                let [r, g, b, a] = p.0.map(|v| f32::from(v) / 255.0);
                [r * a, g * a, b * a, a]
            });
            (image.width(), image.height(), multiplied.collect())
        }
        BitmapData::Bgra(raw) => {
            let pixels = raw.as_chunks::<4>().0.iter().map(|&[b, g, r, a]| [r, g, b, a].map(|v| f32::from(v) / 255.0));
            (glyph.width, glyph.height, pixels.collect())
        }
        BitmapData::Mask(_) => return None,
    };
    if width == 0 || height == 0 || pixels.len() != (width * height) as usize {
        return None;
    }
    let k = px / glyph.ppem_y.max(1.0);
    let (w, h) = ((width as f32 * k).round().max(1.0) as usize, (height as f32 * k).round().max(1.0) as usize);
    let small = if k > 1.0 {
        enlarged(&pixels, [width as usize, height as usize], [w, h])
    } else {
        reduced(&pixels, [width as usize, height as usize], [w, h])
    };
    let left = glyph.bearing_x * px / units + glyph.inner_bearing_x * k;
    let up = glyph.bearing_y * px / units + glyph.inner_bearing_y * k;
    let top = match glyph.placement_origin {
        Origin::TopLeft => -up,
        Origin::BottomLeft => -(up + h as f32),
    };
    Some(cut(&small, w, h, left.round() as i32, top.round() as i32, advance))
}

/// Every pixel is the mean of the ones it covers.
fn reduced(pixels: &[Pixel], [width, height]: [usize; 2], [w, h]: [usize; 2]) -> Vec<Pixel> {
    let span = |i: usize, out: usize, len: usize| {
        let from = (i * len / out).min(len - 1);
        (from, ((i + 1) * len).div_ceil(out).clamp(from + 1, len))
    };
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1) = span(y, h, height);
        for x in 0..w {
            let (x0, x1) = span(x, w, width);
            let mut sum = [0.0f32; 4];
            for row in y0..y1 {
                for p in &pixels[row * width + x0..row * width + x1] {
                    sum = std::array::from_fn(|c| sum[c] + p[c]);
                }
            }
            out.push(sum.map(|v| v / ((y1 - y0) * (x1 - x0)) as f32));
        }
    }
    out
}

/// Every pixel is a mix of the four nearest ones.
fn enlarged(pixels: &[Pixel], [width, height]: [usize; 2], [w, h]: [usize; 2]) -> Vec<Pixel> {
    let near = |i: usize, out: usize, len: usize| {
        let at = ((i as f32 + 0.5) * len as f32 / out as f32 - 0.5).clamp(0.0, (len - 1) as f32);
        (at as usize, (at as usize + 1).min(len - 1), at.fract())
    };
    let mix = |a: Pixel, b: Pixel, k: f32| -> Pixel { std::array::from_fn(|c| a[c] + (b[c] - a[c]) * k) };
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1, ky) = near(y, h, height);
        for x in 0..w {
            let (x0, x1, kx) = near(x, w, width);
            let row = |y: usize| mix(pixels[y * width + x0], pixels[y * width + x1], kx);
            out.push(mix(row(y0), row(y1), ky));
        }
    }
    out
}

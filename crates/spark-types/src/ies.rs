//! Photometric files of real lamps (`.ies`, IESNA LM-63) as a picture a light can use.
//!
//! The picture holds the relative brightness (1 = the brightest direction) in every direction: rows run from the lamp's
//! axis (its -Z, the first row) to the opposite direction (the last row), columns once around the axis from its +X
//! towards +Y. The values are stored with the sRGB curve, which keeps the dim directions smooth in 8 bits.

use crate::color::linear_to_srgb;
use crate::handles::ImageData;

const WIDTH: u32 = 64;
const HEIGHT: u32 = 128;
/// Largest table accepted: real files have a few thousand values.
const MAX_VALUES: usize = 1 << 20;

/// Whether the bytes are a photometric file.
pub fn is_ies(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"IES")
}

/// Reads a photometric file.
pub fn decode(bytes: &[u8]) -> Result<ImageData, String> {
    let text = String::from_utf8_lossy(bytes);
    let at = text.find("TILT=").ok_or("the IES file has no TILT line")?;
    let rest = &text[at + 5..];
    let (tilt, rest) = rest.split_once('\n').ok_or("the IES file ends after its TILT line")?;
    let mut numbers = rest
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f32>().ok().filter(|v| v.is_finite()));
    let mut next = |what: &str| numbers.next().flatten().ok_or_else(|| format!("the IES file has no valid {what}"));
    if tilt.trim().eq_ignore_ascii_case("INCLUDE") {
        // Lamp-to-luminaire geometry, then pairs of angles and factors: how the output drops in a tilted lamp. Not used.
        next("tilt geometry")?;
        let pairs = count(next("tilt count")?)?;
        for _ in 0..pairs * 2 {
            next("tilt table")?;
        }
    }
    for what in ["lamp count", "lumens", "multiplier"] {
        next(what)?;
    }
    let vertical = count(next("number of vertical angles")?)?;
    let horizontal = count(next("number of horizontal angles")?)?;
    let kind = next("photometric type")?;
    for what in ["unit", "width", "length", "height", "ballast factor", "future use", "input watts"] {
        next(what)?;
    }
    if vertical == 0 || horizontal == 0 || vertical.saturating_mul(horizontal) > MAX_VALUES {
        return Err(format!("the IES file has an unusable table of {vertical} x {horizontal} angles"));
    }
    if kind != 1.0 {
        return Err("only type C photometry is supported (type A and B files are for car lamps and floodlights)".into());
    }
    let v_angles = (0..vertical).map(|_| next("vertical angle")).collect::<Result<Vec<_>, _>>()?;
    let h_angles = (0..horizontal).map(|_| next("horizontal angle")).collect::<Result<Vec<_>, _>>()?;
    let ascending = |angles: &[f32]| angles.windows(2).all(|w| w[0] < w[1]);
    if !ascending(&v_angles) || !ascending(&h_angles) {
        return Err("the angles of the IES file are not in ascending order".into());
    }
    let mut candela = Vec::with_capacity(vertical * horizontal);
    for _ in 0..vertical * horizontal {
        candela.push(next("candela value")?.max(0.0));
    }
    let peak = candela.iter().copied().fold(0.0f32, f32::max);
    if peak <= 0.0 {
        return Err("the IES file describes a lamp that gives no light".into());
    }
    let value = |h: f32, v: f32| {
        // The table may cover a quarter or a half of the circle: the rest mirrors it.
        let last = h_angles[horizontal - 1];
        let h = match last {
            l if l <= 0.0 => 0.0,
            l if l <= 90.0 => {
                let h = h % 180.0;
                if h > 90.0 { 180.0 - h } else { h }
            }
            l if l <= 180.0 => {
                if h > 180.0 {
                    360.0 - h
                } else {
                    h
                }
            }
            _ => h,
        };
        // Outside the measured cone the lamp gives nothing.
        if v < v_angles[0] - 0.5 || v > v_angles[vertical - 1] + 0.5 {
            return 0.0;
        }
        let ((h0, h1, ht), (v0, v1, vt)) = (between(&h_angles, h), between(&v_angles, v));
        let at = |h: usize, v: usize| candela[h * vertical + v];
        let low = at(h0, v0) + (at(h0, v1) - at(h0, v0)) * vt;
        let high = at(h1, v0) + (at(h1, v1) - at(h1, v0)) * vt;
        (low + (high - low) * ht) / peak
    };
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        let v = (y as f32 + 0.5) / HEIGHT as f32 * 180.0;
        for x in 0..WIDTH {
            let h = (x as f32 + 0.5) / WIDTH as f32 * 360.0;
            let c = (linear_to_srgb(value(h, v)) * 255.0).round() as u8;
            pixels.extend([c, c, c, 255]);
        }
    }
    ImageData::try_new(WIDTH, HEIGHT, pixels)
}

fn count(v: f32) -> Result<usize, String> {
    if (0.0..=MAX_VALUES as f32).contains(&v) && v.fract() == 0.0 {
        Ok(v as usize)
    } else {
        Err(format!("the IES file has a bad count {v}"))
    }
}

/// The two neighbours of `x` in an ascending list and the way between them.
fn between(list: &[f32], x: f32) -> (usize, usize, f32) {
    let hi = list.partition_point(|a| *a < x).min(list.len() - 1);
    let lo = hi.saturating_sub(usize::from(list[hi] > x));
    let span = list[hi] - list[lo];
    (lo, hi, if span > 0.0 { ((x - list[lo]) / span).clamp(0.0, 1.0) } else { 0.0 })
}

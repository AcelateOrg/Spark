//! Color tables in the `.cube` format of grading tools (DaVinci Resolve, Photoshop).

use crate::handles::ImageData;

/// Largest table: 64 slices of 64 x 64, the most tools export.
const MAX_SIZE: usize = 64;

/// A text file that names the size of a 3D table.
pub(crate) fn is_cube(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(4096)];
    !head.contains(&0) && head.windows(11).any(|w| w == b"LUT_3D_SIZE")
}

const THREE: &str = "expected three numbers";

fn three<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<[f32; 3]> {
    let mut out = [0.0; 3];
    for v in &mut out {
        *v = words.next()?.parse::<f32>().ok().filter(|v| v.is_finite())?;
    }
    Some(out)
}

/// The table as a strip of N slices of N x N pixels: red to the right, green down, blue from slice to slice.
pub(crate) fn decode(bytes: &[u8]) -> Result<ImageData, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "a .cube file must be text")?;
    let mut size = 0usize;
    let (mut low, mut high) = ([0.0f32; 3], [1.0f32; 3]);
    let mut colors: Vec<[f32; 3]> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next().filter(|w| !w.starts_with('#')) else { continue };
        let at = |what: &str| format!(".cube line {}: {what}", n + 1);
        match first {
            "LUT_3D_SIZE" => {
                size = line.split_whitespace().nth(1).and_then(|w| w.parse().ok()).ok_or_else(|| at("expected the size"))?;
                if !(2..=MAX_SIZE).contains(&size) {
                    return Err(at(&format!("the size must be 2 to {MAX_SIZE}, got {size}")));
                }
            }
            "DOMAIN_MIN" => low = three(words).ok_or_else(|| at(THREE))?,
            "DOMAIN_MAX" => high = three(words).ok_or_else(|| at(THREE))?,
            "LUT_1D_SIZE" => return Err(at("one-dimensional tables are not supported; export a 3D table")),
            word if word.starts_with(|c: char| c.is_ascii_alphabetic()) => {}
            _ => colors.push(three(line.split_whitespace()).ok_or_else(|| at(THREE))?),
        }
    }
    if low != [0.0; 3] || high != [1.0; 3] {
        return Err("a .cube table must cover colors from 0 to 1 (DOMAIN_MIN 0 0 0, DOMAIN_MAX 1 1 1)".into());
    }
    if size == 0 || colors.len() != size * size * size {
        return Err(format!("a .cube table of size {size} needs {} colors, got {}", size * size * size, colors.len()));
    }
    // The file counts red first, then green, then blue.
    let mut pixels = vec![255u8; size * size * size * 4];
    for (i, c) in colors.iter().enumerate() {
        let (r, g, b) = (i % size, i / size % size, i / (size * size));
        let at = (g * size * size + b * size + r) * 4;
        for k in 0..3 {
            pixels[at + k] = (c[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
    ImageData::try_new((size * size) as u32, size as u32, pixels)
}

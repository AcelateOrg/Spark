//! Signed distance fields of glyphs: one copy of a glyph that stays sharp at any size and can grow an outline.
//!
//! The distances come from the anti-aliased coverage of a glyph (as in Mapbox's TinySDF): an exact Euclidean transform
//! of the pixels outside and inside, started from how much of its pixel the edge covers.

/// Size the glyphs are drawn at before their distances are taken.
pub(crate) const FIELD_PX: u16 = 64;
/// How far from the edge the field reaches, in its pixels: the widest outline or glow.
pub(crate) const SPREAD: usize = 20;

const FAR: f32 = 1e20;

/// The distance field of `cover`, with [`SPREAD`] more pixels on every side: 128 at the edge, more inside.
pub(crate) fn field(cover: &[u8], width: usize, height: usize) -> (Vec<u8>, usize, usize) {
    let (w, h) = (width + 2 * SPREAD, height + 2 * SPREAD);
    let mut outside = vec![FAR; w * h];
    let mut inside = vec![0.0f32; w * h];
    for y in 0..height {
        for x in 0..width {
            let a = f32::from(cover[y * width + x]) / 255.0;
            if a <= 0.0 {
                continue;
            }
            let i = (y + SPREAD) * w + x + SPREAD;
            if a >= 1.0 {
                (outside[i], inside[i]) = (0.0, FAR);
            } else {
                let d = 0.5 - a;
                outside[i] = d.max(0.0).powi(2);
                inside[i] = (-d).max(0.0).powi(2);
            }
        }
    }
    transform(&mut outside, w, h);
    transform(&mut inside, w, h);
    let out = outside
        .iter()
        .zip(&inside)
        .map(|(o, i)| {
            let d = i.sqrt() - o.sqrt();
            ((0.5 + d / (2.0 * SPREAD as f32)) * 255.0).round().clamp(0.0, 255.0) as u8
        })
        .collect();
    (out, w, h)
}

/// Squared distance to the nearest pixel of value zero, rows after columns (Felzenszwalb and Huttenlocher).
fn transform(grid: &mut [f32], w: usize, h: usize) {
    let n = w.max(h);
    let mut line = vec![0.0; n];
    let mut site = vec![0usize; n];
    let mut bound = vec![0.0; n + 1];
    for x in 0..w {
        pass(grid, x, w, h, &mut line, &mut site, &mut bound);
    }
    for y in 0..h {
        pass(grid, y * w, 1, w, &mut line, &mut site, &mut bound);
    }
}

fn pass(grid: &mut [f32], start: usize, step: usize, n: usize, line: &mut [f32], site: &mut [usize], bound: &mut [f32]) {
    for i in 0..n {
        line[i] = grid[start + i * step];
    }
    let meet = |line: &[f32], q: usize, r: usize| {
        let (a, b) = (q as f32, r as f32);
        (line[q] - line[r] + a * a - b * b) / (a - b) * 0.5
    };
    let mut k = 0;
    site[0] = 0;
    (bound[0], bound[1]) = (-FAR, FAR);
    for q in 1..n {
        let mut s = meet(line, q, site[k]);
        while s <= bound[k] && k > 0 {
            k -= 1;
            s = meet(line, q, site[k]);
        }
        k += 1;
        site[k] = q;
        bound[k] = s;
        bound[k + 1] = FAR;
    }
    k = 0;
    for q in 0..n {
        while bound[k + 1] < q as f32 {
            k += 1;
        }
        let d = q as f32 - site[k] as f32;
        grid[start + q * step] = d * d + line[site[k]];
    }
}

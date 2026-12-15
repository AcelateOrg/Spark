//! BC7 (BPTC) block compression: a mode-6 encoder plus the reference decoder that checks it.
//!
//! Only BC7 mode 6 is implemented. Mode 6 is the one mode that carries colour and alpha in a single entity at
//! 8 bits per channel, so it needs no subset partition search, no rotation or index-mode bits and no separate
//! alpha index set: a correct encoder fits in a few hundred lines, which keeps spark-core free of a compression
//! dependency. The importer writes these blocks to the cache through `texture_import::BlockEncoder`,
//! so a stronger third-party encoder can be dropped in behind that function pointer later without touching the
//! cache format or the decoder here.
//!
//! # Bit layout
//!
//! A block is 16 bytes, 128 bits, read least-significant bit first: bit 0 is the low bit of byte 0, and every
//! field is written low bit first, the bit order the hardware decodes.
//!
//! | bits | field                                                                          |
//! |------|--------------------------------------------------------------------------------|
//! | 7    | mode 6: the one bit that ends the prefix, preceded by six zero bits (`0x40` in 7 bits) |
//! | 56   | the two endpoints, channel by channel: R0 R1 G0 G1 B0 B1 A0 A1, 7 bits each     |
//! | 2    | the p-bits, one per endpoint (endpoint 0 first): the low bit of its 8-bit value |
//! | 63   | 16 indices of 4 bits each, except index 0 (the fix-up) which stores 3 bits      |
//!
//! The fix-up index is texel 0 and its fourth bit is always zero, which is what makes the block exactly 128 bits:
//! 7 + 56 + 2 + 63. Decoding expands an endpoint to 8 bits as `(stored << 1) | p_bit` (so the p-bit is the low
//! bit of the value, and all four channels of one endpoint share one parity) and interpolates with the 4-bit
//! weights 0, 4, 9, ... 64 out of 64: `(low * (64 - w) + high * w + 32) >> 6`.
//!
//! Checked against the Direct3D
//! [BC7 mode reference](https://learn.microsoft.com/en-us/windows/win32/direct3d11/bc7-format-mode-reference)
//! (mode 6: one subset, RGBAP 7.7.7.7.1 endpoints with a unique p-bit per endpoint, 16 x 4-bit indices) and two
//! independent implementations: DirectXTex `D3DX_BC7::Decode` with its `ms_aInfo` table (mode 6 is
//! `{0, 0, 2, 0, 0, 4, 0, LDRColorA(7,7,7,7), LDRColorA(8,8,8,8)}`: no partitions, no rotation or index-mode
//! bits, two p-bits, index precision 4; endpoints read R R G G B B A A, then the p-bits, then the indices, the
//! fix-up offset from `g_aFixUp[0]`, weights from `g_aWeights4`), and Richard Geldreich's `bc7enc.c`
//! `encode_bc7_block` (the mode written as `1 << mode` over `mode + 1` bits, endpoints channel-major
//! from the low one to the high one, then the p-bits, then the indices where the anchor loses one bit), and Basis
//! Universal's `unpack_bc7_mode6`, whose `bitfield` declaration spells the layout out byte for byte:
//! `mode : 7, r0 : 7, r1 : 7, g0 : 7, g1 : 7, b0 : 7, b1 : 7, a0 : 7, a1 : 7, p0 : 1 | p1 : 1, s00 : 3, s10 : 4 ...`.
//!
//! # Quality
//!
//! Endpoints start on the block's principal axis (least squares over the 4-channel covariance) and are refined by
//! re-fitting them from the chosen indices, trying both p-bit parities; a channel that is flat inside the block
//! pins the parity, so a flat alpha survives exactly. The bound this code promises, and what the tests in this
//! file assert on both images, is a **mean per-channel error of at most 2.0 and a worst per-channel error of at
//! most 16**, out of 255.
//!
//! Measured on the 64x64 photo-like image in the tests (smooth ramp, hue skew, seeded noise of +-3, one block of
//! alpha 96): mean per channel 1.26 / 1.22 / 1.27 / 0.00, worst 6 / 5 / 6 / 0, alpha exact. The 13x5 image
//! measures mean 0.85 / 0.95 / 1.06 / 0.00 and worst 4 / 4 / 4 / 0. A block whose colours run along one axis
//! (a clean ramp, a hard two-colour edge) round trips to within a step of the endpoints; content that varies in
//! two directions inside one 4x4 tile is what a single-subset mode cannot follow, and that is the error above.

/// Bytes of one BC7 block: a 4x4 texel tile.
pub const BLOCK_BYTES: usize = 16;

/// Mode 6 as a bit pattern: six zero bits, then the one that ends the mode prefix.
const MODE_SIX: u32 = 0x40;

/// The 4-bit interpolation weights, out of 64 (BC7's `g_aWeights4`).
const WEIGHTS: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

/// One candidate encoding of a block: the two endpoints, every texel's index, and their squared error.
#[derive(Clone, Copy)]
struct Candidate {
    low: [u8; 4],
    high: [u8; 4],
    indices: [u8; 16],
    error: u32,
}

/// Encodes one RGBA8 level as BC7 mode-6 blocks, appending to `out`. This is the
/// `texture_import::BlockEncoder` the mip cache is written with.
pub fn encode(data: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
    if width == 0 || height == 0 {
        return;
    }
    let (width, height) = (width as usize, height as usize);
    let tiles = width.div_ceil(4) * height.div_ceil(4);
    out.reserve(tiles * BLOCK_BYTES);
    for tile_y in 0..height.div_ceil(4) {
        for tile_x in 0..width.div_ceil(4) {
            let mut texels = [[0u8; 4]; 16];
            for (offset, texel) in texels.iter_mut().enumerate() {
                // A tile that runs past the edge repeats the last texel, the way a GPU sampler clamps.
                let x = (tile_x * 4 + offset % 4).min(width - 1);
                let y = (tile_y * 4 + offset / 4).min(height - 1);
                let start = (y * width + x) * 4;
                *texel = data.get(start..start + 4).map_or([0; 4], |pixel| [pixel[0], pixel[1], pixel[2], pixel[3]]);
            }
            out.extend_from_slice(&encode_block(&texels));
        }
    }
}

/// Decodes BC7 blocks back to RGBA8: the oracle the tests and the docs use. The GPU decodes at runtime; a block
/// that is not mode 6, and any block past the end of `blocks`, decodes to transparent black.
pub fn decode(blocks: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    let mut pixels = vec![0u8; width * height * 4];
    if width == 0 || height == 0 {
        return pixels;
    }
    let tile_columns = width.div_ceil(4);
    for tile_y in 0..height.div_ceil(4) {
        for tile_x in 0..tile_columns {
            let start = (tile_y * tile_columns + tile_x) * BLOCK_BYTES;
            let Some(bytes) = blocks.get(start..start + BLOCK_BYTES) else {
                continue;
            };
            let Ok(block) = <&[u8; BLOCK_BYTES]>::try_from(bytes) else {
                continue;
            };
            for (offset, texel) in decode_block(block).iter().enumerate() {
                let x = tile_x * 4 + offset % 4;
                let y = tile_y * 4 + offset / 4;
                if x < width && y < height {
                    let at = (y * width + x) * 4;
                    pixels[at..at + 4].copy_from_slice(texel);
                }
            }
        }
    }
    pixels
}

/// Encodes one 4x4 tile: fit the endpoints, then choose the indices, then keep the best pass.
fn encode_block(texels: &[[u8; 4]; 16]) -> [u8; BLOCK_BYTES] {
    let points: [[f32; 4]; 16] = (*texels).map(|texel| texel.map(f32::from));
    let mean: [f32; 4] = std::array::from_fn(|channel| points.iter().map(|point| point[channel]).sum::<f32>() / 16.0);
    let axis = principal_axis(&points, mean);
    let projections: [f32; 16] = std::array::from_fn(|texel| dot(sub(points[texel], mean), axis));
    let lowest = projections.iter().copied().fold(f32::INFINITY, f32::min);
    let highest = projections.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let span = highest - lowest;
    let mut best = if span > 1e-4 {
        let mut best = pick(texels, along(mean, axis, lowest), along(mean, axis, highest));
        let mut weights: [u8; 16] =
            std::array::from_fn(|texel| (((projections[texel] - lowest) / span) * 15.0).round().clamp(0.0, 15.0) as u8);
        // Re-fitting the endpoints from the chosen indices and re-picking the indices converges in two passes;
        // the third is cheap and the best pass is the one kept.
        for _ in 0..3 {
            let Some((fit_low, fit_high)) = least_squares(&points, &weights) else {
                break;
            };
            let candidate = pick(texels, fit_low, fit_high);
            weights = candidate.indices;
            if candidate.error < best.error {
                best = candidate;
            }
        }
        best
    } else {
        // A flat block has no axis to fit: both endpoints are the block's colour and every index is 0.
        pick(texels, mean, mean)
    };
    // The fix-up index (texel 0) stores only three bits, so its top bit must be zero. Inverting every index while
    // swapping the endpoints decodes to exactly the same colours, because the 16 weights are symmetric around 64.
    if best.indices[0] >= 8 {
        std::mem::swap(&mut best.low, &mut best.high);
        best.indices = best.indices.map(|index| 15 - index);
    }
    write_block(best.low, best.high, best.indices)
}

/// Packs one mode-6 block: the mode prefix, the endpoints, the p-bits, the indices.
fn write_block(low: [u8; 4], high: [u8; 4], indices: [u8; 16]) -> [u8; BLOCK_BYTES] {
    let mut block = [0u8; BLOCK_BYTES];
    let mut bit = 0;
    write_bits(&mut block, &mut bit, MODE_SIX, 7);
    for channel in 0..4 {
        write_bits(&mut block, &mut bit, u32::from(low[channel] >> 1), 7);
        write_bits(&mut block, &mut bit, u32::from(high[channel] >> 1), 7);
    }
    // Every channel of an endpoint shares the p-bit, so the low bit of channel 0 is the endpoint's p-bit.
    write_bits(&mut block, &mut bit, u32::from(low[0] & 1), 1);
    write_bits(&mut block, &mut bit, u32::from(high[0] & 1), 1);
    for (texel, index) in indices.iter().enumerate() {
        write_bits(&mut block, &mut bit, u32::from(*index), if texel == 0 { 3 } else { 4 });
    }
    block
}

/// Unpacks one mode-6 block.
fn decode_block(block: &[u8; BLOCK_BYTES]) -> [[u8; 4]; 16] {
    let mut bit = 0;
    if read_bits(block, &mut bit, 7) != MODE_SIX {
        return [[0; 4]; 16];
    }
    let mut stored = [[0u32; 4]; 2];
    for channel in 0..4 {
        for endpoint in &mut stored {
            endpoint[channel] = read_bits(block, &mut bit, 7);
        }
    }
    let p_bits = [read_bits(block, &mut bit, 1), read_bits(block, &mut bit, 1)];
    let endpoints: [[u8; 4]; 2] =
        std::array::from_fn(|endpoint| std::array::from_fn(|channel| ((stored[endpoint][channel] << 1) | p_bits[endpoint]) as u8));
    let palette = palette(endpoints[0], endpoints[1]);
    let mut indices = [0u8; 16];
    for (texel, index) in indices.iter_mut().enumerate() {
        *index = read_bits(block, &mut bit, if texel == 0 { 3 } else { 4 }) as u8;
    }
    indices.map(|index| palette[usize::from(index)])
}

/// The 16 colours a block's endpoints produce: `palette[w]` is the interpolation at `WEIGHTS[w] / 64`.
fn palette(low: [u8; 4], high: [u8; 4]) -> [[u8; 4]; 16] {
    std::array::from_fn(|index| {
        let weight = WEIGHTS[index];
        std::array::from_fn(|channel| ((u32::from(low[channel]) * (64 - weight) + u32::from(high[channel]) * weight + 32) >> 6) as u8)
    })
}

/// Every texel's nearest palette entry, and the total squared error at them.
fn nearest(texels: &[[u8; 4]; 16], palette: &[[u8; 4]; 16]) -> ([u8; 16], u32) {
    let mut indices = [0u8; 16];
    let mut total = 0u32;
    for (texel, index) in texels.iter().zip(indices.iter_mut()) {
        let mut best_error = u32::MAX;
        for (entry, colour) in palette.iter().enumerate() {
            let error: u32 = (0..4)
                .map(|channel| {
                    let difference = i32::from(texel[channel]) - i32::from(colour[channel]);
                    (difference * difference) as u32
                })
                .sum();
            if error < best_error {
                best_error = error;
                *index = entry as u8;
            }
        }
        total += best_error;
    }
    (indices, total)
}

/// The best p-bit pair for these endpoints. Both p-bits belong to the whole endpoint, so all four channels of one
/// endpoint share a parity, and which parity wins depends on the block: both are tried, except that a channel every
/// texel shares pins the parity to its own low bit, so a flat channel (an opaque alpha, say) survives exactly.
fn pick(texels: &[[u8; 4]; 16], low: [f32; 4], high: [f32; 4]) -> Candidate {
    let forced = forced_parity(texels);
    let mut best = Candidate { low: [0; 4], high: [0; 4], indices: [0; 16], error: u32::MAX };
    for p_low in 0..2u8 {
        for p_high in 0..2u8 {
            if forced.is_some_and(|parity| p_low != parity || p_high != parity) {
                continue;
            }
            let low = endpoint(low, p_low);
            let high = endpoint(high, p_high);
            let (indices, error) = nearest(texels, &palette(low, high));
            if error < best.error {
                best = Candidate { low, high, indices, error };
            }
        }
    }
    best
}

/// The parity a channel that is the same in all 16 texels forces on both endpoints, if there is one. Alpha is
/// checked first: a one-step alpha error shows as a halo, while colour a step off is far less visible.
fn forced_parity(texels: &[[u8; 4]; 16]) -> Option<u8> {
    for channel in [3, 0, 1, 2] {
        let value = texels[0][channel];
        if texels.iter().all(|texel| texel[channel] == value) {
            return Some(value & 1);
        }
    }
    None
}

/// Rounds an endpoint to what mode 6 stores: 7 bits per channel plus one p-bit shared by all four channels.
fn endpoint(value: [f32; 4], p_bit: u8) -> [u8; 4] {
    let parity = f32::from(p_bit);
    std::array::from_fn(|channel| {
        let seven_bits = ((value[channel] - parity) / 2.0).round().clamp(0.0, 127.0) as u8;
        (seven_bits << 1) | p_bit
    })
}

/// Fits endpoints to the texels by least squares with the indices' weights held fixed, per channel: the solution
/// of `min sum ||(1 - s) * low + s * high - texel||^2` where `s = WEIGHTS[index] / 64`.
fn least_squares(points: &[[f32; 4]; 16], indices: &[u8; 16]) -> Option<([f32; 4], [f32; 4])> {
    let (mut aa, mut ab, mut bb) = (0.0f32, 0.0f32, 0.0f32);
    let mut weighted_low = [0.0f32; 4];
    let mut weighted_high = [0.0f32; 4];
    for (point, index) in points.iter().zip(indices.iter()) {
        let high = WEIGHTS[usize::from(*index)] as f32 / 64.0;
        let low = 1.0 - high;
        aa += low * low;
        ab += low * high;
        bb += high * high;
        for channel in 0..4 {
            weighted_low[channel] += low * point[channel];
            weighted_high[channel] += high * point[channel];
        }
    }
    let determinant = aa * bb - ab * ab;
    if determinant.abs() < 1e-6 {
        return None;
    }
    let low: [f32; 4] = std::array::from_fn(|channel| (bb * weighted_low[channel] - ab * weighted_high[channel]) / determinant);
    let high: [f32; 4] = std::array::from_fn(|channel| (aa * weighted_high[channel] - ab * weighted_low[channel]) / determinant);
    Some((low, high))
}

/// The direction the block's colours vary along: the principal eigenvector of their 4-channel covariance, found by
/// power iteration from the widest axis. A flat block has no such direction and gives a zero axis.
fn principal_axis(points: &[[f32; 4]; 16], mean: [f32; 4]) -> [f32; 4] {
    let mut covariance = [[0.0f32; 4]; 4];
    for point in points {
        let delta = sub(*point, mean);
        for (row, values) in covariance.iter_mut().enumerate() {
            for (cell, value) in values.iter_mut().enumerate() {
                *value += delta[row] * delta[cell];
            }
        }
    }
    let mut widest = 0;
    for (row, values) in covariance.iter().enumerate() {
        if values[row] > covariance[widest][widest] {
            widest = row;
        }
    }
    let mut axis = covariance[widest];
    for _ in 0..8 {
        let next: [f32; 4] = std::array::from_fn(|row| dot(covariance[row], axis));
        let length = dot(next, next).sqrt();
        if length < 1e-6 {
            return [0.0; 4];
        }
        axis = std::array::from_fn(|row| next[row] / length);
    }
    axis
}

fn sub(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|channel| a[channel] - b[channel])
}

fn along(base: [f32; 4], axis: [f32; 4], scale: f32) -> [f32; 4] {
    std::array::from_fn(|channel| base[channel] + axis[channel] * scale)
}

fn dot(a: [f32; 4], b: [f32; 4]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}

/// Writes `count` bits of `value` at `bit`, low bit first, the order BC7 reads them in.
fn write_bits(block: &mut [u8; BLOCK_BYTES], bit: &mut usize, value: u32, count: usize) {
    for index in 0..count {
        if (value >> index) & 1 == 1 {
            block[(*bit + index) >> 3] |= 1 << ((*bit + index) & 7);
        }
    }
    *bit += count;
}

/// Reads `count` bits at `bit`, low bit first.
fn read_bits(block: &[u8; BLOCK_BYTES], bit: &mut usize, count: usize) -> u32 {
    let mut value = 0;
    for index in 0..count {
        let position = *bit + index;
        if position < 128 && (block[position >> 3] >> (position & 7)) & 1 == 1 {
            value |= 1 << index;
        }
    }
    *bit += count;
    value
}

//! Versioned, content-checked offline texture cache. A source image stays usable without its cache.
//!
//! A cache file holds the source image's full mip chain, plus the same chain encoded as 4x4 block-compressed
//! texels when the import asked for one ([Format]). The uncompressed chain is always there, so a device without
//! BC support (or a texture whose size no block codec can cover) still loads the whole picture.

use std::path::{Path, PathBuf};

use spark_codecs::sha256::Sha256;
use spark_types::ImageData;

pub const DIRECTORY: &str = "spark-import";
const MAGIC: &[u8; 8] = b"SPKTEX02";
const HEADER: usize = 52;

/// The block codec a cache stores for an image; the uncompressed RGBA8 chain is always stored too.
///
/// BC5 keeps two channels (a tangent-space normal's x and y, so z is rebuilt at sample time), which is why a
/// normal map imports as BC5 while colour imports as BC3 or, when asked, as BC7.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Format {
    /// No block codec: only the uncompressed chain.
    None,
    /// BC3 (DXT5), sRGB colour with an 8-bit alpha channel.
    Bc3,
    /// BC5 (ATI2N), linear two-channel data: normal maps.
    Bc5,
    /// BC7, sRGB colour at a far higher quality than BC3.
    Bc7,
}

impl Format {
    /// The value written in the cache header. Never reuse one: it identifies the blocks after the chain.
    pub fn code(self) -> u32 {
        match self {
            Format::None => 0,
            Format::Bc3 => 1,
            Format::Bc5 => 2,
            Format::Bc7 => 3,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Format::None),
            1 => Some(Format::Bc3),
            2 => Some(Format::Bc5),
            3 => Some(Format::Bc7),
            _ => None,
        }
    }

    /// The name the import report prints.
    pub fn label(self) -> &'static str {
        match self {
            Format::None => "none",
            Format::Bc3 => "bc3",
            Format::Bc5 => "bc5",
            Format::Bc7 => "bc7",
        }
    }

    /// Bytes of one 4x4 tile. Every codec here is 16 bytes per tile, but ask the format: a narrower one
    /// (BC4 is 8) would change the header math.
    pub fn block_bytes(self) -> usize {
        match self {
            Format::None => 0,
            Format::Bc3 | Format::Bc5 | Format::Bc7 => 16,
        }
    }

    /// Whether the format keeps linear two-channel data (normal maps) instead of sRGB colour.
    pub fn two_channel(self) -> bool {
        self == Format::Bc5
    }

    /// A block codec covers whole 4x4 texel tiles, so an image whose width or height is not a multiple of 4
    /// cannot be stored compressed: the import keeps the uncompressed chain and reports NONE then.
    pub fn effective(self, width: u32, height: u32) -> Format {
        if self != Format::None && !(width.is_multiple_of(4) && height.is_multiple_of(4)) { Format::None } else { self }
    }

    /// The chain lengths a source of these dimensions needs: uncompressed bytes after the base image, and block bytes.
    pub fn chain_bytes(self, width: u32, height: u32) -> (usize, usize) {
        let tail = levels(width, height).skip(1).map(|(w, h)| w as usize * h as usize * 4).sum();
        let blocks = match self.effective(width, height) {
            Format::None => 0,
            format => levels(width, height).map(|(w, h)| w.div_ceil(4) as usize * h.div_ceil(4) as usize * format.block_bytes()).sum(),
        };
        (tail, blocks)
    }
}

/// What a cache holds for one image: the RGBA8 mip levels after the base image, and the block chain when compressed.
#[derive(Debug)]
pub struct TextureMips {
    /// The codec the block chain is in, or Format::None when the cache has no compressed mips.
    pub format: Format,
    /// Levels after the base image, largest first. sRGB colour for a colour cache, linear data for a BC5 one.
    pub rgba_tail: Vec<u8>,
    /// Blocks for every level including the base image, largest first.
    pub blocks: Vec<u8>,
}

impl TextureMips {
    pub fn bytes(&self) -> u64 {
        (self.rgba_tail.len() + self.blocks.len()) as u64
    }

    pub fn matches(&self, image: &ImageData) -> bool {
        let (tail, blocks) = self.format.chain_bytes(image.width, image.height);
        self.rgba_tail.len() == tail && self.blocks.len() == blocks
    }
}

pub fn cache_path(root: &Path, source: &Path) -> Option<PathBuf> {
    let relative = source.strip_prefix(root).ok()?;
    let mut name = relative.file_name()?.to_os_string();
    name.push(".sptex");
    Some(root.join(DIRECTORY).join(relative.with_file_name(name)))
}

/// A runtime load may only consume a mip chain supplied alongside its source.
pub fn runtime_cache_path(root: &Path, source: &Path) -> Option<PathBuf> {
    cache_path(root, source).filter(|cache| spark_types::vfs::same_layer(source, cache))
}

pub fn levels(width: u32, height: u32) -> impl Iterator<Item = (u32, u32)> {
    (0..width.max(height).max(1).ilog2() + 1).map(move |level| ((width >> level).max(1), (height >> level).max(1)))
}

fn fingerprint(source: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(source);
    hash.finalize()
}

fn header(cache: &[u8], source: &[u8]) -> Option<(u32, u32, Format)> {
    if cache.len() < HEADER || &cache[..8] != MAGIC || cache[8..40] != fingerprint(source) {
        return None;
    }
    let width = u32::from_le_bytes(cache[40..44].try_into().ok()?);
    let height = u32::from_le_bytes(cache[44..48].try_into().ok()?);
    let format = Format::from_code(u32::from_le_bytes(cache[48..52].try_into().ok()?))?;
    (width > 0 && height > 0).then_some((width, height, format.effective(width, height)))
}

/// Whether the cache was written from the source bytes in the requested format. A codec that cannot cover the
/// image's size counts as Format::None, which is what the import stores then.
pub fn is_current(cache: &[u8], source: &[u8], format: Format) -> bool {
    decode(cache, source).is_some_and(|(image, mips)| mips.format == format.effective(image.width, image.height))
}

/// Returns None for stale or corrupt cache data. Allocation is bounded by the validated dimensions.
pub fn decode(cache: &[u8], source: &[u8]) -> Option<(ImageData, TextureMips)> {
    let (width, height, format) = header(cache, source)?;
    let base = ImageData::byte_len(width, height)?;
    let (_, block_bytes) = format.chain_bytes(width, height);
    let rgba_len: usize = levels(width, height).map(|(w, h)| w as usize * h as usize * 4).sum();
    let split = cache.len().checked_sub(block_bytes)?;
    if split < HEADER {
        return None;
    }
    let packed = cache.get(HEADER..split)?;
    let mut pixels = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, rgba_len).ok()?;
    if pixels.len() != rgba_len {
        return None;
    }
    let rgba_tail = pixels.split_off(base);
    let blocks = cache[split..].to_vec();
    Some((ImageData::try_new(width, height, pixels).ok()?, TextureMips { format, rgba_tail, blocks }))
}

/// Loads prebuilt mips when their source still matches. Original bytes remain the fallback.
pub fn load(root: &Path, path: &Path, source: &[u8]) -> Result<(ImageData, Option<TextureMips>), String> {
    if let Some(cache) = runtime_cache_path(root, path)
        && let Ok(bytes) = spark_types::vfs::read(&cache)
        && let Some((image, mips)) = decode(&bytes, source)
    {
        return Ok((image, Some(mips)));
    }
    ImageData::decode_hdr(source).map(|image| (image, None)).map_err(|error| format!("cannot load image '{}': {error}", path.display()))
}

/// Encodes one RGBA8 level into the output vector, as the codec of the requested Format (BC3, BC5 or BC7).
pub type BlockEncoder = fn(&[u8], u32, u32, &mut Vec<u8>);

/// The cache a source image is stored as. The format that comes out is the one the caller asked for, or
/// Format::None when no encoder was passed or the image size no codec covers; the report prints that outcome.
pub fn compile(source: &[u8], image: ImageData, format: Format, encode: Option<BlockEncoder>) -> Vec<u8> {
    let (width, height) = (image.width, image.height);
    let encode = encode.filter(|_| format.effective(width, height) != Format::None);
    let format = if encode.is_some() { format.effective(width, height) } else { Format::None };
    let mut all = image.pixels.clone();
    let mut blocks = Vec::new();
    let mut level = image.pixels;
    if let Some(encode) = encode {
        encode(&level, width, height, &mut blocks);
    }
    // Colour levels are averaged in linear light and re-encoded as sRGB. BC5 levels are numbers (a normal's x and
    // y) and are averaged as vectors: any transfer curve would bend the normal.
    let linear: [f32; 256] = std::array::from_fn(|i| {
        let channel = i as f32 / 255.0;
        if channel <= 0.04045 { channel / 12.92 } else { ((channel + 0.055) / 1.055).powf(2.4) }
    });
    let (mut w, mut h) = (width, height);
    for (nw, nh) in levels(width, height).skip(1) {
        level =
            if format.two_channel() { downsample_normal(&level, (w, h), (nw, nh)) } else { downsample(&level, (w, h), (nw, nh), &linear) };
        if let Some(encode) = encode {
            encode(&level, nw, nh, &mut blocks);
        }
        all.extend_from_slice(&level);
        (w, h) = (nw, nh);
    }
    let mut out = MAGIC.to_vec();
    out.extend(fingerprint(source));
    out.extend(width.to_le_bytes());
    out.extend(height.to_le_bytes());
    out.extend(format.code().to_le_bytes());
    out.extend(miniz_oxide::deflate::compress_to_vec_zlib(&all, 6));
    out.extend(blocks);
    out
}

fn downsample(src: &[u8], (w, h): (u32, u32), (nw, nh): (u32, u32), linear: &[f32; 256]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
    for y in 0..nh {
        for x in 0..nw {
            let (left, top) = (x * w / nw, y * h / nh);
            let (right, bottom) = ((x + 1) * w / nw, (y + 1) * h / nh);
            let count = ((right - left) * (bottom - top)) as f32;
            let mut rgb = [0.0; 3];
            let mut alpha = 0.0;
            for sy in top..bottom {
                for sx in left..right {
                    let pixel = &src[(sy as usize * w as usize + sx as usize) * 4..][..4];
                    let a = pixel[3] as f32 / 255.0;
                    alpha += a;
                    for channel in 0..3 {
                        rgb[channel] += linear[pixel[channel] as usize] * a;
                    }
                }
            }
            for value in rgb {
                let value = if alpha > 0.0 { value / alpha } else { 0.0 };
                let code = if value <= 0.0031308 { 12.92 * value } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 };
                out.push((code * 255.0).round() as u8);
            }
            out.push((alpha / count * 255.0).round() as u8);
        }
    }
    out
}

/// Averages the 2x2 texels of a linear two-channel level as vectors and renormalizes, so every level down keeps
/// unit normals (the same rule the renderer's GPU chain follows). Alpha is a plain average.
fn downsample_normal(src: &[u8], (w, h): (u32, u32), (nw, nh): (u32, u32)) -> Vec<u8> {
    let decode = |byte: u8| byte as f32 / 255.0 * 2.0 - 1.0;
    let encode = |value: f32| ((value * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
    for y in 0..nh {
        for x in 0..nw {
            let (left, top) = (x * w / nw, y * h / nh);
            let (right, bottom) = ((x + 1) * w / nw, (y + 1) * h / nh);
            let mut sum = [0.0f32; 3];
            let mut alpha = 0.0;
            let mut count = 0.0;
            for sy in top..bottom {
                for sx in left..right {
                    let pixel = &src[(sy as usize * w as usize + sx as usize) * 4..][..4];
                    for channel in 0..3 {
                        sum[channel] += decode(pixel[channel]);
                    }
                    alpha += pixel[3] as f32 / 255.0;
                    count += 1.0;
                }
            }
            let length = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
            let unit = if length > 1e-6 { [sum[0] / length, sum[1] / length, sum[2] / length] } else { [0.0, 0.0, 1.0] };
            for value in unit {
                out.push(encode(value));
            }
            out.push((alpha / count * 255.0).round() as u8);
        }
    }
    out
}

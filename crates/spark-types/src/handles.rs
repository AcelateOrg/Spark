use std::path::Path;

use crate::color::Color;

/// Handle to an object in a scene. Stays valid until the object is destroyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId {
    index: u32,
    generation: u32,
}

impl ObjectId {
    pub fn from_raw(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }

    /// Unique 64-bit value (index + generation), stable while the object lives.
    pub fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }

    /// Inverse of [`ObjectId::to_bits`]. The id may refer to a destroyed object.
    pub fn from_bits(bits: u64) -> Self {
        Self { index: bits as u32, generation: (bits >> 32) as u32 }
    }
}

/// Handle to a mesh stored in `Assets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct MeshId(pub u32);

/// Handle to a texture stored in `Assets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct TextureId(pub u32);

/// Handle to a cubemap (six square faces) stored in `Assets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CubemapId(pub u32);

/// Handle to a compiled shader stored in `Assets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ShaderId(pub u32);

/// Handle to a loaded 3D model stored in `Assets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModelId(pub u32);

/// Cube faces in GPU layer order.
pub const CUBE_FACES: [&str; 6] = ["+X", "-X", "+Y", "-Y", "+Z", "-Z"];

/// Largest accepted image side in pixels (a 16384 x 16384 RGBA8 image is 1 GiB).
pub const MAX_IMAGE_SIDE: u32 = 16384;

/// RGBA8 image in sRGB space, or an HDR one: four 16-bit floats per pixel in linear light ([`ImageData::is_hdr`]).
///
/// Only skies and textures of materials keep HDR pixels ([`ImageData::decode_hdr`]); every other reader gets 8-bit
/// ones from [`ImageData::decode`].
///
/// The fields are public for convenience, so every consumer (GPU upload, [`ImageData::save_png`], icons)
/// calls [`ImageData::validate`] first. Build images with [`ImageData::try_new`] when the size is not trusted.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl ImageData {
    /// Byte length of a `width` x `height` RGBA8 image, or `None` if a side is over [`MAX_IMAGE_SIDE`] or the size overflows.
    pub fn byte_len(width: u32, height: u32) -> Option<usize> {
        if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
            return None;
        }
        (width as usize).checked_mul(height as usize)?.checked_mul(4)
    }

    /// Checked constructor: sides within [`MAX_IMAGE_SIDE`] and `pixels.len() == width * height * 4`.
    pub fn try_new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, String> {
        let image = Self { width, height, pixels };
        image.validate()?;
        Ok(image)
    }

    /// Four 16-bit floats per pixel instead of four bytes.
    pub fn is_hdr(&self) -> bool {
        !self.pixels.is_empty() && Some(self.pixels.len()) == Self::byte_len(self.width, self.height).map(|n| n * 2)
    }

    pub fn bytes_per_pixel(&self) -> usize {
        if self.is_hdr() { 8 } else { 4 }
    }

    /// An HDR image from linear RGBA colors, row by row.
    pub fn from_linear(width: u32, height: u32, colors: impl Iterator<Item = [f32; 4]>) -> Result<Self, String> {
        // The largest half float: infinity would spread over everything the picture lights.
        let half = |v: f32| half::f16::from_f32(if v.is_nan() { 0.0 } else { v.clamp(0.0, 65504.0) }).to_le_bytes();
        Self::try_new(width, height, colors.flat_map(|c| c.map(half).into_iter().flatten()).collect())
    }

    /// Linear color of a pixel of either kind.
    pub fn linear(&self, x: u32, y: u32) -> [f32; 4] {
        let i = y as usize * self.width as usize + x as usize;
        if self.is_hdr() {
            std::array::from_fn(|c| half::f16::from_le_bytes([self.pixels[i * 8 + c * 2], self.pixels[i * 8 + c * 2 + 1]]).to_f32())
        } else {
            let p = &self.pixels[i * 4..i * 4 + 4];
            Color { r: p[0] as f32 / 255.0, g: p[1] as f32 / 255.0, b: p[2] as f32 / 255.0, a: p[3] as f32 / 255.0 }.to_linear()
        }
    }

    /// The image with 8 bits per channel; HDR light above white is cut off.
    pub fn into_rgba8(self) -> Self {
        if !self.is_hdr() {
            return self;
        }
        let code = |v: f32| (crate::color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
        let pixels = (0..self.height)
            .flat_map(|y| (0..self.width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let c = self.linear(x, y);
                [code(c[0]), code(c[1]), code(c[2]), (c[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8]
            })
            .collect();
        Self { width: self.width, height: self.height, pixels }
    }

    /// Six cube faces from a panorama whose middle looks along -Z, in [`CUBE_FACES`] order.
    pub fn panorama_faces(&self) -> [Self; 6] {
        let size = (self.width / 4).clamp(1, 2048);
        let hdr = self.is_hdr();
        std::array::from_fn(|face| {
            let colors = (0..size * size).map(|i| {
                let a = ((i % size) as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                let b = ((i / size) as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                let d = match face {
                    0 => [1.0, -b, -a],
                    1 => [-1.0, -b, a],
                    2 => [a, 1.0, b],
                    3 => [a, -1.0, -b],
                    4 => [a, -b, 1.0],
                    _ => [-a, -b, -1.0],
                };
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                let u = f32::atan2(d[0], -d[2]) / std::f32::consts::TAU + 0.5;
                let v = (d[1] / len).clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
                self.panorama_sample(u, v)
            });
            let image = Self::from_linear(size, size, colors).unwrap_or_else(|_| Self::solid(Color::WHITE));
            if hdr { image } else { image.into_rgba8() }
        })
    }

    /// Smooth sample; wraps around horizontally.
    fn panorama_sample(&self, u: f32, v: f32) -> [f32; 4] {
        let (x, y) = (u * self.width as f32 - 0.5, (v * self.height as f32 - 0.5).clamp(0.0, self.height as f32 - 1.0));
        let (x0, y0) = (x.floor(), y.floor());
        let at = |x: f32, y: f32| self.linear((x as i64).rem_euclid(self.width as i64) as u32, (y as u32).min(self.height - 1));
        let (a, b, c, d) = (at(x0, y0), at(x0 + 1.0, y0), at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
        let (tx, ty) = (x - x0, y - y0);
        std::array::from_fn(|i| (a[i] * (1.0 - tx) + b[i] * tx) * (1.0 - ty) + (c[i] * (1.0 - tx) + d[i] * tx) * ty)
    }

    /// Fails when the pixel buffer does not match the size (or the size is over the limit).
    pub fn validate(&self) -> Result<(), String> {
        let Some(expected) = Self::byte_len(self.width, self.height) else {
            return Err(format!("image {}x{} is too large (max side {MAX_IMAGE_SIDE})", self.width, self.height));
        };
        if self.pixels.len() != expected && !self.is_hdr() {
            return Err(format!("image {}x{} needs {expected} bytes of RGBA pixels, got {}", self.width, self.height, self.pixels.len()));
        }
        Ok(())
    }

    /// Like [`ImageData::try_new`] but panics on a mismatch (for sizes the caller computed itself).
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Self {
        match Self::try_new(width, height, pixels) {
            Ok(image) => image,
            Err(e) => panic!("ImageData::new: {e}"),
        }
    }

    /// 1x1 image of one color.
    pub fn solid(color: Color) -> Self {
        Self::new(1, 1, color.to_rgba8().to_vec())
    }

    /// Checkerboard: `size` pixels wide, `cells` squares per side.
    pub fn checker(size: u32, cells: u32, a: Color, b: Color) -> Self {
        let size = size.clamp(1, MAX_IMAGE_SIDE);
        let cell = (size / cells.max(1)).max(1);
        let (a, b) = (a.to_rgba8(), b.to_rgba8());
        let mut pixels = Vec::with_capacity(Self::byte_len(size, size).unwrap_or(0));
        for y in 0..size {
            for x in 0..size {
                pixels.extend(if ((x / cell) + (y / cell)).is_multiple_of(2) { a } else { b });
            }
        }
        Self::new(size, size, pixels)
    }

    /// Runtime formats shared by asset discovery, import, editor Play and installed games.
    pub const SOURCE_EXTENSIONS: &'static [&'static str] = &["png", "jpg", "jpeg", "bmp", "webp", "ies", "cube", "hdr", "exr"];

    pub fn is_source(path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| Self::SOURCE_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
    }

    /// The editor enables extra codecs for its file browser. Cargo's feature
    /// unification must not make those formats work only inside embedded Play.
    pub fn supports_format(format: image::ImageFormat) -> bool {
        use image::ImageFormat::{Bmp, Hdr, Jpeg, OpenExr, Png, WebP};
        matches!(format, Png | Jpeg | Bmp | WebP | Hdr | OpenExr)
    }

    /// Loads an image file with 8 bits per channel: PNG, JPEG, BMP, WebP, HDR or EXR, the light distribution of an IES
    /// file or the color table of a CUBE file.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::load_hdr(path).map(Self::into_rgba8)
    }

    /// [`ImageData::load`] that keeps the light above white of HDR and EXR files.
    pub fn load_hdr(path: &Path) -> Result<Self, String> {
        let bytes = crate::vfs::read(path)?;
        let fail = |e: &dyn std::fmt::Display| format!("cannot load image '{}': {e}", path.display());
        Self::decode_hdr(&bytes).map_err(|e| fail(&e))
    }

    /// An encoded texture in memory, 8 bits per channel. The size is checked before any pixel memory is allocated.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        Self::decode_hdr(bytes).map(Self::into_rgba8)
    }

    /// [`ImageData::decode`] that keeps the light above white of HDR and EXR files.
    pub fn decode_hdr(bytes: &[u8]) -> Result<Self, String> {
        if crate::cube_lut::is_cube(bytes) {
            return crate::cube_lut::decode(bytes);
        }
        if crate::ies::is_ies(bytes) {
            return crate::ies::decode(bytes);
        }
        let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
        if !Self::supports_format(format) {
            return Err(format!("unsupported texture {format:?}; use PNG, JPEG, BMP, WebP, HDR or EXR"));
        }
        let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
        if Self::byte_len(w, h).is_none() {
            return Err(format!("{w}x{h} is too large (max side {MAX_IMAGE_SIDE})"));
        }
        let img = image::load_from_memory_with_format(bytes, format).map_err(|e| e.to_string())?;
        if matches!(format, image::ImageFormat::Hdr | image::ImageFormat::OpenExr) {
            let img = img.to_rgba32f();
            return Self::from_linear(img.width(), img.height(), img.pixels().map(|p| p.0));
        }
        let img = img.to_rgba8();
        Self::try_new(img.width(), img.height(), img.into_raw())
    }

    /// Saves as PNG, creating parent folders.
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        self.validate().map_err(|e| format!("cannot save '{}': {e}", path.display()))?;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create '{}': {e}", dir.display()))?;
        }
        image::save_buffer_with_format(
            path,
            &self.pixels,
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|e| format!("cannot save '{}': {e}", path.display()))
    }

    /// The image as a PNG file in memory.
    pub fn encode_png(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut out = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut out,
            &self.pixels,
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|e| e.to_string())?;
        Ok(out.into_inner())
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if self.is_hdr() {
            let c = self.linear(x, y);
            let code = |v: f32| (crate::color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
            return [code(c[0]), code(c[1]), code(c[2]), (c[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8];
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2], self.pixels[i + 3]]
    }
}

/// Filter for physics raycasts, sweeps, and overlaps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryOptions {
    /// Skips this object's body.
    pub ignore: Option<ObjectId>,
    /// Only bodies of these layers (empty = all).
    pub layers: Vec<String>,
    /// Sensors too (they are skipped otherwise).
    pub sensors: bool,
    /// Without the platforms that let things pass from below.
    pub skip_one_way: bool,
}

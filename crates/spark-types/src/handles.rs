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

/// RGBA8 image in sRGB space.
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

    /// Fails when the pixel buffer does not match the size (or the size is over the limit).
    pub fn validate(&self) -> Result<(), String> {
        let Some(expected) = Self::byte_len(self.width, self.height) else {
            return Err(format!("image {}x{} is too large (max side {MAX_IMAGE_SIDE})", self.width, self.height));
        };
        if self.pixels.len() != expected {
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
    pub const SOURCE_EXTENSIONS: &'static [&'static str] = &["png", "jpg", "jpeg", "bmp", "webp"];

    pub fn is_source(path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| Self::SOURCE_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
    }

    /// The editor enables extra codecs for its file browser. Cargo's feature
    /// unification must not make those formats work only inside embedded Play.
    pub fn supports_format(format: image::ImageFormat) -> bool {
        use image::ImageFormat::{Bmp, Jpeg, Png, WebP};
        matches!(format, Png | Jpeg | Bmp | WebP)
    }

    /// Loads a PNG, JPEG, BMP or WebP file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = crate::vfs::read(path)?;
        let fail = |e: &dyn std::fmt::Display| format!("cannot load image '{}': {e}", path.display());
        Self::decode(&bytes).map_err(|e| fail(&e))
    }

    /// An encoded texture in memory. The size is checked before any pixel memory is allocated.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
        if !Self::supports_format(format) {
            return Err(format!("unsupported texture {format:?}; use PNG, JPEG, BMP or WebP"));
        }
        let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
        if Self::byte_len(w, h).is_none() {
            return Err(format!("{w}x{h} is too large (max side {MAX_IMAGE_SIDE})"));
        }
        let img = image::load_from_memory_with_format(bytes, format).map_err(|e| e.to_string())?.to_rgba8();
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
}

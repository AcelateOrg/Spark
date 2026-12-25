//! The asset preview: what an image, a model or a sound file is, resolved without a window.
//!
//! W6-PREVIEW (a). The asset panel shows these answers next to the picture, the waveform and the 3D view; nothing
//! here runs a game or needs a GPU device, so a headless editor can answer the same questions.

use std::path::Path;

use engine::{Material, ModelId, World};

use super::Blocked;

/// Files the asset preview handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Sound,
    Model,
}

/// The kind of a file from its extension (the built-in previews).
pub fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)?;
    Some(match ext.as_str() {
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tga" | "webp" | "hdr" | "exr" => Kind::Image,
        "wav" | "ogg" | "mp3" | "flac" => Kind::Sound,
        "glb" | "gltf" | "fbx" | "blend" => Kind::Model,
        _ => return None,
    })
}

/// What a previewable file turned out to be when it was read.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetState {
    Image { size: [u32; 2], format: String },
    Model { triangles: usize, vertices: usize, materials: usize, clips: Vec<String> },
    Sound { duration: f64, sample_rate: u32, channels: u8 },
}

/// A resolved asset: its kind, its size on disk and what the preview shows.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetInfo {
    pub kind: Kind,
    pub bytes: u64,
    pub state: AssetState,
}

/// What the model loader reports for one model file: its geometry counts, the materials it uses and its clip names.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelCounts {
    pub triangles: usize,
    pub vertices: usize,
    pub materials: usize,
    pub clips: Vec<String>,
}

/// Reads a file for the asset preview, or says honestly why it cannot be previewed: it is gone, no preview handles
/// its kind, or the decoder refused its bytes (then the decoder's own message is the reason).
pub fn inspect(path: &Path) -> Result<AssetInfo, Blocked> {
    let kind = kind(path).ok_or(Blocked::NotPreviewable)?;
    if !path.is_file() {
        return Err(Blocked::Missing);
    }
    let bytes = std::fs::metadata(path).map(|m| m.len()).map_err(|e| Blocked::Unreadable(e.to_string()))?;
    let state = match kind {
        Kind::Image => image_state(path)?,
        Kind::Sound => sound_state(path)?,
        Kind::Model => model_state(path)?,
    };
    Ok(AssetInfo { kind, bytes, state })
}

/// The counts of a model already loaded in `world`: the asset preview and the model preview's stats line show the
/// numbers of the same measurement, so both go through here.
pub fn model_counts(world: &World, model: ModelId) -> Option<ModelCounts> {
    let data = world.assets.model(model)?;
    let mut counts = ModelCounts { triangles: 0, vertices: 0, materials: 0, clips: data.clip_names() };
    // A model has no material list of its own: one material is a property of each primitive. The materials the
    // model really *uses* are the distinct ones over all its primitives (five primitives sharing a material are
    // one material, not five).
    let mut used: Vec<Material> = Vec::new();
    for primitive in data.meshes.iter().flatten() {
        if let Some(mesh) = world.assets.mesh(primitive.mesh) {
            counts.vertices += mesh.vertices.len();
            counts.triangles += mesh.indices.len() / 3;
        }
        if !used.contains(&primitive.material) {
            used.push(primitive.material);
        }
    }
    counts.materials = used.len();
    Some(counts)
}

/// The lower-case extension: what the file claims to be. A decoder is the one that decides whether the bytes really
/// are that (and says so through `Blocked::Unreadable` when they are not).
fn format(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn image_state(path: &Path) -> Result<AssetState, Blocked> {
    let (width, height) = image::image_dimensions(path).map_err(|e| Blocked::Unreadable(e.to_string()))?;
    Ok(AssetState::Image { size: [width, height], format: format(path) })
}

fn model_state(path: &Path) -> Result<AssetState, Blocked> {
    // A throwaway world: the loader stores the model's meshes and textures in asset storage, and a `.gltf` looks
    // for its buffers and images next to itself, so the root becomes the file's own folder.
    let mut world = World::new();
    world.assets.root = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => Path::new(".").to_path_buf(),
    };
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| Blocked::Unreadable("the file name is not UTF-8".into()))?;
    let model = world.assets.load_model(name).map_err(Blocked::Unreadable)?;
    let counts = model_counts(&world, model).ok_or_else(|| Blocked::Unreadable("the model is gone after loading it".into()))?;
    Ok(AssetState::Model { triangles: counts.triangles, vertices: counts.vertices, materials: counts.materials, clips: counts.clips })
}

fn sound_state(path: &Path) -> Result<AssetState, Blocked> {
    // The engine's own decoder (the one the sound preview plays), so a file it cannot read is one the game cannot
    // play either.
    let data = kira::sound::static_sound::StaticSoundData::from_file(path).map_err(|e| Blocked::Unreadable(e.to_string()))?;
    let bytes = std::fs::read(path).map_err(|e| Blocked::Unreadable(e.to_string()))?;
    Ok(AssetState::Sound {
        duration: data.duration().as_secs_f64(),
        sample_rate: data.sample_rate,
        channels: wav_channels(&bytes).unwrap_or(2),
    })
}

/// The channel count of a RIFF/WAVE file, from its `fmt ` chunk. The decoder hands every format to the mixer as a
/// stereo mix, so for a container that does not state its channels in a header we parse (OGG, MP3, FLAC) the two
/// channels of that mix are what the preview can honestly report.
fn wav_channels(bytes: &[u8]) -> Option<u8> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut at: usize = 12;
    while at.checked_add(8)? <= bytes.len() {
        let len = u32::from_le_bytes(bytes.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        if &bytes[at..at + 4] == b"fmt " {
            // The chunk body starts with `audio_format: u16`, then `channels: u16`.
            return Some(u16::from_le_bytes(bytes.get(at + 10..at + 12)?.try_into().ok()?) as u8);
        }
        at = at.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
    }
    None
}

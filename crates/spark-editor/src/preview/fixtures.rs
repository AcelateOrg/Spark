//! Inputs for preview tests: a synthetic calibration model, a generated PNG, and a generated PCM clip.
//! The model is a set of weighted joint markers. It exists only in the external QA workspace.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// A fresh empty directory for one test.
pub fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("spark-editor-preview-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Copies the synthetic QA model into the test directory as `rig.glb`.
pub fn rig_glb(dir: &Path) -> PathBuf {
    let path = dir.join("rig.glb");
    std::fs::write(&path, include_bytes!("../../../../tests/fixtures/games/3d/ragdoll-demo/assets/rig.glb")).unwrap();
    path
}

/// Writes a `width` x `height` PNG and returns its path.
pub fn png(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 40, 90, 255]));
    let path = dir.join(name);
    img.save(&path).unwrap();
    path
}

/// Writes a mono 16-bit PCM WAV of `seconds` at `rate` Hz (a quiet ramp) and returns its path.
pub fn wav(dir: &Path, name: &str, rate: u32, seconds: f32) -> PathBuf {
    let frames = (seconds * rate as f32) as u32;
    let data_len = frames * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let v = ((i as f32 * 0.02).sin() * 8000.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    let path = dir.join(name);
    std::fs::write(&path, out).unwrap();
    path
}

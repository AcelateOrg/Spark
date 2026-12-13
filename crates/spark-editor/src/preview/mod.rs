//! Previews that work without running the game.
//!
//! - [`asset`] - an image, a model or a sound file: its size / counts / duration, and an honest reason when it
//!   cannot be previewed
//! - [`material`] - the material of the selected node on a sphere or quad, lit by the scene's sky and sun,
//!   rebuilt whenever a field changes
//! - [`anim`] - the clips of the selected node's model (or its saved animator), scrubbed on a timeline
//! - [`particles`] - the emitter of the selected node, simulated off the game loop
//! - [`gpu`] - the renderer and texture every preview panel draws through (egui's own GPU device)
//!
//! Nothing here runs a game: each panel owns a small `engine::World`, builds it from the document, and renders it
//! with the editor's renderer on egui's GPU device. A preview that cannot run says why ([crate::preview::Blocked]):
//! no GPU, no open scene, nothing selected, a missing or corrupt file.

pub mod anim;
pub mod asset;
#[cfg(test)]
pub mod fixtures;
pub mod gpu;
pub mod material;
pub mod particles;

use engine::doc::Environment;
use engine::{Assets, CubemapId, TextureId, texture_import::TextureMips};

/// Preview worlds cannot share upload handles with the document. Copy the
/// already decoded pixels (including embedded and generated images), not the file.
fn copy_texture(from: &Assets, to: &mut Assets, id: TextureId, data: bool) -> Result<TextureId, String> {
    let image = from.texture(id).ok_or_else(|| Blocked::Missing.text())?;
    // Never feed an sRGB import tail to a linear normal/ORM map.
    let mips = if data { from.texture_data_mips(id) } else { from.texture_mips(id) };
    Ok(match mips {
        Some(m) => to.add_texture_with_mips(
            image.clone(),
            TextureMips { format: m.format, rgba_tail: m.rgba_tail.clone(), blocks: m.blocks.clone() },
        ),
        None => to.add_texture(image.clone()),
    })
}

fn copy_cubemap(from: &Assets, to: &mut Assets, id: Option<CubemapId>) -> Result<Option<CubemapId>, String> {
    let Some(source) = id else { return Ok(None) };
    let faces = from.cubemap(source).ok_or_else(|| Blocked::Missing.text())?;
    to.add_cubemap(faces.clone()).map(Some)
}

/// Why a preview cannot run. The code is stable (tests assert it); the text is localized for the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The editor has no GPU device (headless, or a start without one): nothing can be drawn.
    NoGpu,
    /// No scene document is open.
    NoScene,
    /// Nothing is selected in the scene.
    NoSelection,
    /// The selected node is not a model instance, so it has no clips to scrub.
    NoModel,
    /// The selected node's model has no animation clips.
    NoClips,
    /// The selected node has no `particles` component.
    NoParticles,
    /// The file is not there any more.
    Missing,
    /// The file is there but cannot be read as what its extension claims (corrupt, unsupported version, a codec the
    /// decoder does not know).
    Unreadable(String),
    /// The file has no preview (a script, a scene, a binary).
    NotPreviewable,
}

impl Blocked {
    /// Stable identifier: what a test asserts, and what a log line carries.
    pub fn code(&self) -> &'static str {
        match self {
            Blocked::NoGpu => "no_gpu",
            Blocked::NoScene => "no_scene",
            Blocked::NoSelection => "no_selection",
            Blocked::NoModel => "no_model",
            Blocked::NoClips => "no_clips",
            Blocked::NoParticles => "no_particles",
            Blocked::Missing => "missing",
            Blocked::Unreadable(_) => "unreadable",
            Blocked::NotPreviewable => "not_previewable",
        }
    }

    /// What the panel shows the user: one plain sentence, in their language, with the reason when there is one.
    pub fn text(&self) -> String {
        let key = match self {
            Blocked::NoGpu => "preview.no_gpu",
            Blocked::NoScene => "preview.no_scene",
            Blocked::NoSelection => "preview.no_selection",
            Blocked::NoModel => "preview.no_model",
            Blocked::NoClips => "preview.no_clips",
            Blocked::NoParticles => "preview.no_particles",
            Blocked::Missing => "preview.missing",
            Blocked::Unreadable(_) => "preview.unreadable",
            Blocked::NotPreviewable => "preview.not_previewable",
        };
        match self {
            Blocked::Unreadable(detail) => crate::i18n::tf(key, &[("detail", detail)]),
            _ => crate::i18n::t(key).to_string(),
        }
    }
}

/// The scene lighting a preview copies from the open document (a preview is lit like the scene it comes from).
pub fn environment(doc: &crate::scene::document::SceneDocument) -> Environment {
    Environment::of(&doc.world.scene)
}

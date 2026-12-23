//! Spark game projects, shared by the `spark` runner and Spark Editor:
//!
//! - [`manifest`] - `game.toml` (title, window, build settings, target engine version)
//! - [`detect`] - "is this folder really a Spark game?" + finding the project root
//! - [`import_profile`] - per-texture role and codec and per-model LOD rules in `spark.import.toml`
//! - [`packages`] - shared Luau code and assets of a game (`[dependencies]`, `packages/`, `spark.lock`)
//! - [`registry`] - the package index behind `spark search`, `spark add NAME` and `spark update`
//! - [`template`] - the `spark new` games (3d / 2d / empty) and the engine docs shipped into every game
#![deny(unsafe_code)]

pub mod about;
pub mod assets;
pub mod detect;
pub mod import_profile;
pub mod luau;
pub mod manifest;
pub mod packages;
pub mod registry;
use spark_core::sha256;
pub mod template;

pub use detect::{Confidence, NotAProject, Project, detect, find_root};
pub use manifest::Manifest;

use std::path::{Path, PathBuf};

/// Entry script of every game.
pub const ENTRY: &str = "main.luau";

/// The end of the name of an editor extension: a script of the editor, not of the game. Checks of the game's code skip
/// it and a build leaves it out.
pub const EDITOR_SCRIPT: &str = ".editor.luau";

/// Whether the file with this name is Luau code of the game: not a declaration file and not an editor extension.
pub fn is_game_script(name: &str) -> bool {
    name.ends_with(".luau") && !name.ends_with(".d.luau") && !name.to_ascii_lowercase().ends_with(EDITOR_SCRIPT)
}

/// Creates a new game in `dir` (must not exist yet or be empty) from the standard template.
pub fn create(dir: &Path, title: &str) -> Result<PathBuf, String> {
    create_from(dir, title, template::Template::default())
}

/// [`create`] with a chosen template (Spark Editor starts games from the scene template).
pub fn create_from(dir: &Path, title: &str, kind: template::Template) -> Result<PathBuf, String> {
    if dir.join(ENTRY).exists() {
        return Err(format!("'{}' already has a {ENTRY}", dir.display()));
    }
    if dir.is_file() {
        return Err(format!("'{}' is a file", dir.display()));
    }
    if let Ok(mut entries) = std::fs::read_dir(dir)
        && entries.next().is_some()
    {
        return Err(format!("'{}' is not empty", dir.display()));
    }
    template::write_template_kind(dir, title, kind)?;
    Ok(dir.to_path_buf())
}

/// A folder / file name that works on every OS (for new projects).
pub fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.len() <= 120
        && n != "."
        && n != ".."
        && !n.ends_with('.')
        && !n.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control())
}

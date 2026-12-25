//! `.blend` files of a game: which ones it uses, and what an exported game gets in their place.
//!
//! Artists keep Blender files next to what they exported from them, so a `.blend` file nobody loads is not an asset: it
//! must neither need Blender nor travel with the game.

use std::path::{Path, PathBuf};

pub use engine::blend::is_blend;

/// Texts that can name a model.
const TEXTS: &[&str] = &["luau", "lua", "scene", "prefab", "json", "csv", "toml"];

/// The `.blend` files among `files` (relative to `dir`) that the game loads: named in one of its texts, or loaded before,
/// which left an exported form (a script can build the path).
pub fn used(dir: &Path, files: &[PathBuf]) -> Vec<PathBuf> {
    let blends: Vec<&PathBuf> = files.iter().filter(|p| is_blend(p)).collect();
    if blends.is_empty() {
        return Vec::new();
    }
    let registry = spark_project::assets::Registry::load(dir).ok();
    let names = |path: &Path| {
        let guid = registry.as_ref().and_then(|r| r.guid_of(&slashed(path))).map(|guid| guid.to_string().to_lowercase());
        let file = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
        file.into_iter().chain(guid).collect::<Vec<_>>()
    };
    let mut open: Vec<(&PathBuf, Vec<String>)> = blends.into_iter().map(|p| (p, names(p))).collect();
    let mut found = Vec::new();
    // The registry lists every file, used or not.
    for text in files.iter().filter(|p| is_text(p) && p.as_path() != Path::new(spark_project::assets::REGISTRY_FILE)) {
        if open.is_empty() {
            break;
        }
        let Ok(text) = engine::vfs::read_string(&dir.join(text)) else { continue };
        let text = text.to_lowercase();
        open.retain(|(path, names)| {
            let named = names.iter().any(|name| text.contains(name.as_str()));
            if named {
                found.push((*path).clone());
            }
            !named
        });
    }
    found.extend(open.into_iter().filter(|(path, _)| loaded_before(dir, path)).map(|(path, _)| path.clone()));
    found.sort();
    found
}

fn loaded_before(dir: &Path, path: &Path) -> bool {
    engine::blend::cache_path(dir, &dir.join(path)).is_some_and(|cache| cache.is_file())
}

fn is_text(path: &Path) -> bool {
    path.extension().is_some_and(|e| TEXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Leaves out the `.blend` files a game does not load.
pub fn keep_used(dir: &Path, files: &mut Vec<PathBuf>) {
    let used = used(dir, files);
    files.retain(|path| !is_blend(path) || used.binary_search(path).is_ok());
}

/// Every file of the game folder, for the commands that do not have the list yet.
pub fn used_in(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    crate::util::walk_files(
        dir,
        &|name| !name.starts_with('.') && !spark_project::assets::SKIP_DIRS.contains(&name),
        &|path, _| is_blend(path) || is_text(path),
        &mut files,
    );
    let files: Vec<PathBuf> = files.into_iter().filter_map(|p| p.strip_prefix(dir).map(Path::to_path_buf).ok()).collect();
    used(dir, &files)
}

/// Copies one game file into a build. In place of a `.blend` file goes what Blender exported from it.
pub fn copy(from: &Path, to: &Path) -> Result<u64, String> {
    if !is_blend(from) {
        return std::fs::copy(from, to).map_err(|e| e.to_string());
    }
    let glb = engine::blend::read(from)?;
    std::fs::write(to, &glb).map_err(|e| e.to_string())?;
    Ok(glb.len() as u64)
}

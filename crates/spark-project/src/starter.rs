//! Optional, offline art for an existing game. No changes to scripts, settings, asset ids or import caches.

use std::fs::{self, File, Metadata};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use spark_core::ImageData;
use spark_core::file_tx::DirectoryGuard;

/// Stable name used by authoring tools.
pub const COURIER: &str = "courier";
const FOLDER: &str = "assets/starter/courier";
// Project-owned, CC0-1.0; the same skinned character as the ragdoll example (idle, walk and reach).
const RIG: &[u8] = include_bytes!("../../../tests/fixtures/games/3d/ragdoll-demo/assets/rig.glb");

/// Return the game-relative files of the Courier starter. Preview performs the same destination checks without
/// acquiring a write lock or creating anything. Installation publishes a new folder, never merges into one.
pub fn courier(game: &Path, dry_run: bool) -> Result<Vec<String>, String> {
    let root = physical_directory(game)?;
    let target = first_missing(&root)?;
    let files = [("parcel.png", parcel()?), ("pickup.wav", pickup()), ("rig.glb", RIG.to_vec())];
    if !dry_run {
        let _guard = DirectoryGuard::acquire(&root).map_err(|e| format!("cannot lock '{}': {e}", root.display()))?;
        if first_missing(&root)? != target {
            return Err("starter destination changed; review the project and retry".into());
        }
        publish(&root, &target, &files)?;
    }
    Ok(files.iter().map(|(name, _)| format!("{FOLDER}/{name}")).collect())
}

/// Inspect the entry itself. Junctions and other Windows reparse points are not ordinary directories either.
pub(crate) fn plain(path: &Path) -> Result<Metadata, String> {
    let meta = path.symlink_metadata().map_err(|e| format!("cannot inspect '{}': {e}", path.display()))?;
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    if link {
        return Err(format!("'{}' is a link; install the starter in a real project folder", path.display()));
    }
    Ok(meta)
}

fn physical_directory(game: &Path) -> Result<PathBuf, String> {
    let mut at = PathBuf::new();
    for part in game.components() {
        at.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        // The system temp directories on macOS live under /private.
        #[cfg(target_os = "macos")]
        if at == Path::new("/var") || at == Path::new("/tmp") {
            continue;
        }
        if !plain(&at)?.is_dir() {
            return Err(format!("'{}' is not a game folder", game.display()));
        }
    }
    game.canonicalize().map_err(|e| format!("cannot open '{}': {e}", game.display()))
}

/// Reject case aliases even on a case-sensitive disk: the reported paths must be portable and match the registry.
fn child(parent: &Path, name: &str) -> Result<Option<Metadata>, String> {
    let fail = |e| format!("cannot list '{}': {e}", parent.display());
    let mut found = None;
    for entry in fs::read_dir(parent).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let file_name = entry.file_name();
        let actual = file_name.to_string_lossy();
        if name == crate::ENTRY && spark_core::file_tx::is_guard_name(&actual) && !plain(&entry.path())?.is_file() {
            return Err(format!("'{}' is not a regular write guard", entry.path().display()));
        }
        if actual.eq_ignore_ascii_case(name) {
            if actual != name {
                return Err(format!("'{}' differs in case from '{name}'; use the exact spelling", entry.path().display()));
            }
            found = Some(plain(&entry.path())?);
        }
    }
    Ok(found)
}

/// Publish at the first missing component, so even a game without assets/ needs just one final rename.
fn first_missing(root: &Path) -> Result<PathBuf, String> {
    if !plain(root)?.is_dir() || !child(root, crate::ENTRY)?.is_some_and(|m| m.is_file()) {
        return Err(format!("'{}' is not a game folder: expected a regular {}", root.display(), crate::ENTRY));
    }
    let mut at = root.to_path_buf();
    for name in FOLDER.split('/') {
        let entry = child(&at, name)?;
        at.push(name);
        let Some(meta) = entry else { return Ok(at) };
        if !meta.is_dir() {
            return Err(format!("'{}' is not a directory; the starter never replaces files", at.display()));
        }
    }
    Err(format!("'{FOLDER}' already exists; the starter never merges or overwrites files"))
}

fn publish(root: &Path, target: &Path, files: &[(&str, Vec<u8>)]) -> Result<(), String> {
    let stamp = spark_core::clock::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    let stage = target.with_file_name(format!(".spark-courier-{}-{stamp}", std::process::id()));
    fs::create_dir(&stage).map_err(|e| format!("cannot stage '{FOLDER}' at '{}': {e}", stage.display()))?;
    let write = || -> Result<(), String> {
        let check_dir = |dir: &Path| -> Result<(), String> {
            if physical_directory(dir)? != dir {
                return Err("starter staging path changed; review the project and retry".into());
            }
            Ok(())
        };
        let mut dir = stage.clone();
        let folder = root.join(FOLDER);
        for part in folder.strip_prefix(target).map_err(|e| e.to_string())?.components() {
            check_dir(&dir)?;
            dir.push(part);
            fs::create_dir(&dir).map_err(|e| format!("cannot create '{}': {e}", dir.display()))?;
        }
        for (name, bytes) in files {
            check_dir(&dir)?;
            File::create_new(dir.join(name))
                .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
                .map_err(|e| format!("cannot write '{FOLDER}/{name}': {e}"))?;
        }
        // Never publish another writer's entries with our own, including extra files in a newly staged ancestor.
        check_dir(&dir)?;
        for path in dir.ancestors().take_while(|p| p.starts_with(&stage)) {
            let count = fs::read_dir(path).map_err(|e| format!("cannot list '{}': {e}", path.display()))?.count();
            let expected = if path == dir.as_path() { files.len() } else { 1 };
            if count != expected {
                return Err("starter staging contents changed; review the project and retry".into());
            }
        }
        for (name, bytes) in files {
            let path = dir.join(name);
            let meta = plain(&path)?;
            if !meta.is_file() || meta.len() != bytes.len() as u64 || fs::read(&path).as_deref().ok() != Some(bytes.as_slice()) {
                return Err(format!("staged '{FOLDER}/{name}' changed; review the project and retry"));
            }
        }
        if first_missing(root)? != target {
            return Err("starter destination changed; review the project and retry".into());
        }
        fs::rename(&stage, target).map_err(|e| format!("cannot publish '{FOLDER}': {e}"))
    };
    // Never recursively delete a path that another writer might have replaced or added files to.
    write().map_err(|e| format!("{e}; inspect the unpublished staging folder '{}'", stage.display()))
}

/// A 32 px isometric parcel with gold tape, an address label and a glint on a transparent background.
fn parcel() -> Result<Vec<u8>, String> {
    let mut pixels = Vec::with_capacity(32 * 32 * 4);
    for y in 0i32..32 {
        for x in 0i32..32 {
            let dx = (2 * x - 31).abs() / 2;
            let slope = dx / 2;
            let (top, seam, bottom) = (2 + slope, 14 - slope, 28 - slope);
            let color = if (x == 26 && y <= 6) || (y == 3 && (24..=28).contains(&x)) {
                [255, 246, 176, 255]
            } else if dx > 13 || y < top || y > bottom {
                [0, 0, 0, 0]
            } else if dx == 13 || y == top || y == bottom {
                [23, 35, 65, 255]
            } else if y <= seam && (2 * y - x - 1).abs() <= 2 {
                [255, 225, 133, 255]
            } else if y < seam {
                [112, 235, 219, 255]
            } else if (20..=24).contains(&x) && y < seam + 6 {
                [244, 151, 66, 255]
            } else if dx == 0 || y == seam {
                [23, 35, 65, 255]
            } else if (6..=11).contains(&x) && (4..=7).contains(&(y - seam)) {
                [241, 252, 240, 255]
            } else if x < 16 {
                [43, 176, 178, 255]
            } else {
                [51, 100, 158, 255]
            };
            pixels.extend(color);
        }
    }
    ImageData::new(32, 32, pixels).encode_png()
}

/// A short rising fifth. Integer triangle waves with a soft attack and release keep the PCM bytes reproducible.
fn pickup() -> Vec<u8> {
    const RATE: i32 = 24_000;
    const FRAMES: i32 = 7_200;
    fn note(t: i32, hz: i32) -> i32 {
        if !(0..4800).contains(&t) {
            return 0;
        }
        let phase = t * hz % RATE;
        let wave = RATE / 2 - (phase * 2 - RATE).abs();
        wave * t.min(144) / 256 * (4800 - t) / 4800
    }
    let data_len = (FRAMES * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0"); // PCM, mono
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data"); // 2 bytes per frame, 16 bits per sample
    wav.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..FRAMES {
        let sample = (note(i, 660) + note(i - 2400, 990)) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

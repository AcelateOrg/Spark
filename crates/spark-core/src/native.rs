//! Where a game keeps its native modules (`native.load`) and which of them may run.
//!
//! The libraries lie in `native/bin/<system>-<processor>/` of the game. They are read from there or from the pack of a
//! built game, never from a mod, and run from a copy in the user's own folder: so a library in use can be built again,
//! and a built game stays one file. While a game is made, a library runs only when it was built on this computer
//! (`spark native build`) or the user said so (`spark native trust`): a downloaded project must not run a program just
//! because it was opened.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::sha256::{Sha256, hex};
use crate::{paths, vfs};

const FOLDER: &str = "native/bin";
/// Copies nobody used for so long go.
const KEEP: Duration = Duration::from_secs(14 * 24 * 3600);

/// Folder name of this system, like `windows-x86_64`, `linux-x86_64`, `macos-aarch64`.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// File name of a library on this system: `path.dll`, `libpath.so`, `libpath.dylib`.
pub fn file_name(name: &str) -> String {
    format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)
}

/// The folder of the libraries for this system, relative to the game.
pub fn folder() -> String {
    format!("{FOLDER}/{}", platform())
}

/// Whether a build for `system` (`windows`, `linux`, `macos`, `web`) leaves a file of the game's `native` folder out:
/// sources, and what other systems need.
pub fn left_out(rel: &str, is_dir: bool, system: &str) -> bool {
    let mut parts = rel.split('/');
    if parts.next() != Some("native") {
        return false;
    }
    let ours = match (parts.next(), parts.next()) {
        (None, _) => is_dir,
        (Some("bin"), None) => is_dir,
        // Another system than this one: every processor it runs on.
        (Some("bin"), Some(folder)) if system == std::env::consts::OS => folder == platform(),
        (Some("bin"), Some(folder)) => folder.strip_prefix(system).is_some_and(|r| r.starts_with('-')),
        _ => false,
    };
    let linker = [".pdb", ".lib", ".exp", ".a", ".ilk", ".dsym"].iter().any(|e| rel.to_ascii_lowercase().ends_with(e));
    !ours || (!is_dir && linker)
}

/// All libraries of a game for this system: they may need each other.
pub struct Libraries {
    files: Vec<(String, Vec<u8>)>,
    /// Name of the copy, and what is trusted.
    pub hash: String,
    /// Part of a built game.
    built: bool,
}

impl Libraries {
    pub fn read(root: &Path) -> Result<Self, String> {
        let folder = folder();
        let mut files = Vec::new();
        let built = match vfs::mounted_pack(root) {
            Some(pack) => {
                for name in pack.names() {
                    if let Some(rel) = name.strip_prefix(&format!("{folder}/")).filter(|r| !r.contains('/')) {
                        let bytes = pack.read(name).ok_or_else(|| format!("'{name}' is missing"))??;
                        files.push((rel.to_string(), bytes));
                    }
                }
                true
            }
            None => {
                for entry in std::fs::read_dir(root.join(&folder)).into_iter().flatten().flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if entry.file_type().is_ok_and(|t| t.is_file()) && !left_out(&format!("{folder}/{name}"), false, std::env::consts::OS) {
                        let bytes = std::fs::read(entry.path()).map_err(|e| format!("cannot read '{folder}/{name}': {e}"))?;
                        files.push((name, bytes));
                    }
                }
                // `spark build --loose`: the program lies in the folder of the game.
                let home = std::env::current_exe().ok().and_then(|e| e.parent()?.canonicalize().ok());
                home.is_some() && home == root.canonicalize().ok()
            }
        };
        files.sort();
        let mut hash = Sha256::new();
        for (name, bytes) in &files {
            for part in [name.as_bytes(), bytes] {
                hash.update(&(part.len() as u64).to_le_bytes());
                hash.update(part);
            }
        }
        Ok(Self { files, hash: hex(&hash.finalize()), built })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(|(name, _)| name.as_str())
    }

    pub fn bytes(&self, file: &str) -> Option<&[u8]> {
        self.files.iter().find(|(name, _)| name == file).map(|(_, bytes)| bytes.as_slice())
    }

    /// Whether they may run here.
    pub fn trusted(&self) -> bool {
        self.built || trust_file().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|t| t.lines().any(|l| l == self.hash))
    }

    /// The user answers for them from now on.
    pub fn trust(&self) -> Result<(), String> {
        use std::io::Write;
        if self.trusted() {
            return Ok(());
        }
        let file = trust_file().ok_or("this system has no folder for the user's data")?;
        let folder = file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::File::options().create(true).append(true).open(&file))
            .and_then(|mut f| writeln!(f, "{}", self.hash))
            .map_err(|e| format!("cannot write '{}': {e}", file.display()))
    }

    /// Puts them where they can run, and gives the folder.
    pub fn unpack(&self) -> Result<PathBuf, String> {
        let all = paths::user_data_base().ok_or("this system has no folder for the user's data")?.join("SparkGames").join(".native");
        let folder = all.join(&self.hash);
        std::fs::create_dir_all(&folder).map_err(|e| format!("cannot create '{}': {e}", folder.display()))?;
        for (name, bytes) in &self.files {
            let path = folder.join(name);
            // What is there is only used when it is the same: another program could have changed it.
            if std::fs::read(&path).is_ok_and(|there| there == *bytes) {
                continue;
            }
            // Another copy of the game may do the same right now.
            let part = folder.join(format!("{name}.{}.part", std::process::id()));
            std::fs::write(&part, bytes)
                .and_then(|()| std::fs::rename(&part, &path))
                .map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
        }
        // Marks the last use.
        let _ = std::fs::write(folder.join(".used"), "");
        clean(&all, &self.hash);
        Ok(folder)
    }
}

fn trust_file() -> Option<PathBuf> {
    Some(paths::user_data_base()?.join("Spark").join("native-trusted.txt"))
}

/// Removes copies that were not used for a long time. One that still runs cannot be removed on Windows and stays.
fn clean(all: &Path, keep: &str) {
    for entry in std::fs::read_dir(all).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let copy = name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()) && name != keep;
        let used = std::fs::metadata(entry.path().join(".used")).and_then(|m| m.modified()).ok();
        if copy && used.and_then(|t| t.elapsed().ok()).is_some_and(|t| t > KEEP) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

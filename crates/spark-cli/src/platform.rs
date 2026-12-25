//! The system a build is made for. A build is the `spark` program of that system with the game packed behind it, and
//! nothing is compiled, so any system can build for any other: it only needs the other program.
//!
//! That program is in the archive a release of Spark has for the system. The archive is used as it was downloaded, from
//! a `players` folder next to `spark` or in the user's data, or from the path in `SPARK_PLAYERS`.

use std::io::Read as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Platform {
    Windows,
    Linux,
    MacOs,
}

/// A program is not larger; an archive that says so is broken.
const MAX_PLAYER_BYTES: u64 = 1024 * 1024 * 1024;

impl Platform {
    pub(crate) const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    pub(crate) fn named(name: &str) -> Result<Self, String> {
        match name.to_ascii_lowercase().as_str() {
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            "macos" => Ok(Self::MacOs),
            _ => Err(format!("--for needs windows, linux or macos, got '{name}' (for browsers: spark build --web)")),
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
        }
    }

    /// How folders of native libraries call it.
    pub(crate) const fn system(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::MacOs => "macos",
        }
    }

    pub(crate) fn exe_name(self, name: &str) -> String {
        if self == Self::Windows { format!("{name}.exe") } else { name.into() }
    }

    /// The archive of a build: what the system opens without other programs. A tar also keeps the right to run.
    pub(crate) fn archive_name(self, name: &str) -> String {
        if self == Self::Linux { format!("{name}.tar.gz") } else { format!("{name}.zip") }
    }

    /// The file of a Spark release for this system.
    const fn release(self) -> &'static str {
        match self {
            Self::Windows => "spark-windows-x64.zip",
            Self::Linux => "spark-linux-x64.tar.gz",
            Self::MacOs => "spark-macos-arm64.tar.gz",
        }
    }

    /// The `spark` program of this system.
    pub(crate) fn player(self) -> Result<Vec<u8>, String> {
        if self == Self::current() {
            let me = std::env::current_exe().map_err(|e| format!("cannot find the spark executable: {e}"))?;
            return std::fs::read(&me).map_err(|e| format!("cannot read '{}': {e}", me.display()));
        }
        let folders = folders();
        for folder in &folders {
            let archive = folder.join(self.release());
            let program = folder.join(self.release().split('.').next().unwrap_or_default()).join(self.exe_name("spark"));
            let (path, found) = if program.is_file() {
                let bytes = std::fs::read(&program).map_err(|e| e.to_string());
                (program, bytes)
            } else if archive.is_file() {
                let bytes = unpacked(&archive, &self.exe_name("spark"));
                (archive, bytes)
            } else {
                continue;
            };
            let bytes = found.map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
            self.accept(&bytes).map_err(|e| format!("'{}' {e}", path.display()))?;
            return Ok(bytes);
        }
        let places: Vec<_> = folders.iter().map(|f| format!("  {}", crate::util::plain_path(f))).collect();
        Err(format!(
            "SPK-1409: a build for {} needs the program of that system. Download '{}' of Spark {} and put it, as it is, into one of:\n{}",
            self.label(),
            self.release(),
            engine::VERSION,
            places.join("\n")
        ))
    }

    /// Refuses the program of another system or of another Spark: scripts and scenes would not match it.
    fn accept(self, program: &[u8]) -> Result<(), String> {
        let native = match self {
            Self::Windows => program.starts_with(b"MZ"),
            Self::Linux => program.starts_with(b"\x7fELF"),
            Self::MacOs => program.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]) || program.starts_with(&[0xca, 0xfe, 0xba, 0xbe]),
        };
        if !native {
            return Err(format!("is not a program for {}", self.label()));
        }
        if memchr::memmem::find(program, engine::PLAYER_MARK.as_bytes()).is_none() {
            return Err(format!("is not Spark {}", engine::VERSION));
        }
        Ok(())
    }
}

fn folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("SPARK_PLAYERS").map(PathBuf::from).into_iter().collect();
    if let Some(bin) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        folders.push(bin.join("players"));
    }
    folders.extend(engine::paths::user_data_base().map(|base| base.join("Spark").join("players").join(engine::VERSION)));
    folders
}

/// The file `name` of a release archive.
fn unpacked(archive: &Path, name: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let missing = || format!("there is no '{name}' in it");
    if archive.extension().is_some_and(|e| e == "zip") {
        let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let entry = zip.by_name(name).map_err(|_| missing())?;
        entry.take(MAX_PLAYER_BYTES).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        return Ok(bytes);
    }
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in tar.entries().map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.header().entry_type().is_file() && entry.path().is_ok_and(|p| p.strip_prefix(".").unwrap_or(&p) == Path::new(name)) {
            entry.take(MAX_PLAYER_BYTES).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            return Ok(bytes);
        }
    }
    Err(missing())
}

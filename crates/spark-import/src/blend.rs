//! `.blend` files as models. An installed Blender exports the file to GLB in the background; from there on it is a
//! glTF model like any other. The result is kept in the import cache, and an exported game holds it in place of the
//! `.blend` file, so neither a second start nor a player ever needs Blender.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::texture_import::DIRECTORY;

/// Path of the Blender program (or its folder, or `Blender.app`).
pub const PROGRAM_VARIABLE: &str = "SPARK_BLENDER";
/// Seconds one export may take.
pub const TIMEOUT_VARIABLE: &str = "SPARK_BLENDER_TIMEOUT";

const MAGIC: &[u8; 8] = b"SPKBLND1";
const GLB: &[u8; 4] = b"glTF";
/// The export itself. A change of its options makes older results stale: its hash is part of their key.
#[cfg(not(target_arch = "wasm32"))]
const SCRIPT: &str = include_str!("blend_export.py");
#[cfg(target_arch = "wasm32")]
const SCRIPT: &str = "";

/// Whether `path` names a Blender file.
pub fn is_blend(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("blend"))
}

/// The bytes a model is read from: those of the file, or what Blender makes of a `.blend` one. `bytes` that are a GLB
/// already (an exported game) stay as they are.
pub fn source<'a>(path: &Path, bytes: &'a [u8], cancelled: &dyn Fn() -> bool) -> Result<Cow<'a, [u8]>, String> {
    if !is_blend(path) || bytes.starts_with(GLB) {
        return Ok(Cow::Borrowed(bytes));
    }
    convert(path, bytes, cancelled).map(Cow::Owned)
}

/// [`source`] of a model file on disk or in the pack.
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = spark_types::vfs::read(path)?;
    let converted = match source(path, &bytes, &|| false)? {
        Cow::Borrowed(_) => None,
        Cow::Owned(glb) => Some(glb),
    };
    Ok(converted.unwrap_or(bytes))
}

/// Where the project keeps the exported form of a `.blend` file.
pub fn cache_path(root: &Path, path: &Path) -> Option<PathBuf> {
    Some(root.join(relative_cache(root, path)?))
}

fn relative_cache(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(root).ok()?;
    let mut name = relative.file_name()?.to_os_string();
    name.push(".spblend");
    Some(Path::new(DIRECTORY).join(relative.with_file_name(name)))
}

/// The game folder a file belongs to.
fn root_of(path: &Path) -> Option<&Path> {
    path.ancestors().skip(1).find(|dir| dir.join("game.toml").is_file())
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut sha = spark_codecs::sha256::Sha256::new();
    sha.update(bytes);
    sha.finalize()
}

/// An exported file: magic, hash of the `.blend`, hash of the script, length and text of the version, GLB.
fn encode(source: &[u8; 32], version: &str, glb: &[u8]) -> Vec<u8> {
    let version = &version.as_bytes()[..version.len().min(255)];
    let mut out = Vec::with_capacity(glb.len() + 80 + version.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(source);
    out.extend_from_slice(&sha256(SCRIPT.as_bytes()));
    out.push(version.len() as u8);
    out.extend_from_slice(version);
    out.extend_from_slice(glb);
    out
}

/// `(version of Blender, GLB)` when `cache` was made from this very file.
fn decode<'a>(cache: &'a [u8], source: &[u8; 32]) -> Option<(&'a [u8], &'a [u8])> {
    let rest = cache.strip_prefix(MAGIC)?.strip_prefix(source)?.strip_prefix(&sha256(SCRIPT.as_bytes()))?;
    let (&length, rest) = rest.split_first()?;
    let (version, glb) = rest.split_at_checked(length as usize)?;
    is_glb(glb).then_some((version, glb))
}

fn is_glb(bytes: &[u8]) -> bool {
    bytes.starts_with(GLB)
        && bytes.get(8..12).and_then(|n| n.try_into().ok()).is_some_and(|n| u32::from_le_bytes(n) as usize == bytes.len())
}

fn read_cache(path: &Path) -> Option<Vec<u8>> {
    let root = root_of(path)?;
    spark_types::vfs::read_cache(root, relative_cache(root, path)?.to_str()?, spark_types::vfs::MAX_FILE_BYTES).ok()?
}

/// The exported form if it is there and current. Never starts Blender: for previews made while browsing.
pub fn cached(path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(GLB) {
        return Some(bytes.to_vec());
    }
    decode(&read_cache(path)?, &sha256(bytes)).map(|(_, glb)| glb.to_vec())
}

/// A failure is remembered for a moment: a script that spawns a broken model every frame must not start Blender every
/// frame.
type Failures = Vec<(PathBuf, [u8; 32], spark_types::clock::Instant, String)>;
/// Also keeps several loading threads from starting several Blenders at once.
static CONVERTING: Mutex<Failures> = Mutex::new(Vec::new());
const REMEMBER_FAILURE: std::time::Duration = std::time::Duration::from_secs(10);

fn convert(path: &Path, bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    let error = |e: String| format!("cannot load model '{}': {e}", path.display());
    let hash = sha256(bytes);
    let mut failures = CONVERTING.lock().unwrap_or_else(|e| e.into_inner());
    if cancelled() {
        return Err("model loading cancelled".into());
    }
    let cache = read_cache(path);
    let known = cache.as_deref().and_then(|cache| decode(cache, &hash));
    let blender = match find() {
        Ok(blender) => blender,
        // Made by someone who has Blender (it may be under version control), or before it was removed.
        Err(why) => return known.map(|(_, glb)| glb.to_vec()).ok_or_else(|| error(why)),
    };
    if let Some((version, glb)) = known
        && version == blender.version.as_bytes()
    {
        return Ok(glb.to_vec());
    }
    failures.retain(|(.., at, _)| at.elapsed() < REMEMBER_FAILURE);
    if let Some((.., why)) = failures.iter().find(|(p, h, ..)| p == path && *h == hash) {
        return Err(why.clone());
    }
    log::info!("{}: exporting with Blender {} ...", path.display(), blender.version);
    let glb = match export(&blender, path, cancelled) {
        Ok(glb) => glb,
        Err(why) => {
            let why = error(why);
            if !cancelled() {
                failures.push((path.to_path_buf(), hash, spark_types::clock::Instant::now(), why.clone()));
            }
            return Err(why);
        }
    };
    if let Err(why) = write_cache(path, &encode(&hash, &blender.version, &glb)) {
        log::warn!("{}: the exported model is not kept, so the next start exports it again: {why}", path.display());
    }
    Ok(glb)
}

fn write_cache(path: &Path, data: &[u8]) -> Result<(), String> {
    let root = root_of(path).ok_or("the file is not in a game folder")?;
    let relative = relative_cache(root, path).ok_or("the file is not in a game folder")?;
    // Refuses links that lead out of the project.
    let target = spark_types::vfs::cache_path(root, relative.to_str().ok_or("the path is not Unicode")?)?;
    let text = |e: std::io::Error| format!("{}: {e}", target.display());
    std::fs::create_dir_all(target.parent().ok_or("no folder")?).map_err(text)?;
    let temp = target.with_extension(format!("{}.tmp", std::process::id()));
    let result = std::fs::write(&temp, data).and_then(|()| std::fs::rename(&temp, &target));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(text)
}

/// An installed Blender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blender {
    pub program: PathBuf,
    /// `4.2`, or `4.2.1` where only the program itself could tell.
    pub version: String,
}

/// The program chosen in the editor's settings; [`PROGRAM_VARIABLE`] goes first.
static CHOSEN: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn choose(program: Option<PathBuf>) {
    *CHOSEN.lock().unwrap_or_else(|e| e.into_inner()) = program;
}

pub fn chosen() -> Option<PathBuf> {
    CHOSEN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The Blender to use: the environment variable, the editor's setting, `PATH`, then the usual folders, newest first.
pub fn find() -> Result<Blender, String> {
    if cfg!(target_arch = "wasm32") {
        return Err("a browser cannot run Blender: export the game, or save the model as .glb".into());
    }
    let named = std::env::var_os(PROGRAM_VARIABLE).filter(|v| !v.is_empty()).map(|v| (PathBuf::from(v), PROGRAM_VARIABLE));
    let chosen = || chosen().map(|path| (path, "the editor's settings"));
    if let Some((path, place)) = named.or_else(chosen) {
        let program = program_in(&path).ok_or_else(|| format!("{place}: there is no Blender at '{}'", path.display()))?;
        let version = version_of(&program).ok_or_else(|| format!("{place}: '{}' does not run as Blender", program.display()))?;
        return Ok(Blender { program, version });
    }
    // Only full paths: a game folder must not be able to supply the program.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(PROGRAM)).find(|p| p.is_file());
    if let Some(program) = on_path
        && let Some(version) = version_of(&program)
    {
        return Ok(Blender { program, version });
    }
    let mut found: Vec<Blender> =
        installed().into_iter().filter_map(|program| Some(Blender { version: version_of(&program)?, program })).collect();
    found.sort_by_key(|b| numbers(&b.version));
    found.pop().ok_or_else(|| {
        format!(
            "a .blend file needs Blender to be read, and none was found. Install it from blender.org, set {PROGRAM_VARIABLE} (or \
             the path in the editor's settings) to its program, or export the model as .glb"
        )
    })
}

const PROGRAM: &str = if cfg!(windows) { "blender.exe" } else { "blender" };

fn numbers(version: &str) -> Vec<u32> {
    version.split('.').map_while(|n| n.parse().ok()).collect()
}

/// The program itself from what a person may give: the file, its folder or a macOS bundle.
fn program_in(path: &Path) -> Option<PathBuf> {
    [path.to_path_buf(), path.join(PROGRAM), path.join("Contents/MacOS/Blender")].into_iter().find(|p| p.is_file())
}

/// Every Blender in the folders its installers use.
fn installed() -> Vec<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let mut found = Vec::new();
    // Folders whose entries named `Blender...` hold the program.
    let mut parents = Vec::new();
    if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"].into_iter().filter_map(variable) {
            parents.push(base.join("Blender Foundation"));
            parents.push(base.join("Steam/steamapps/common"));
        }
        parents.extend(variable("LOCALAPPDATA").map(|base| base.join("Programs")));
    } else if cfg!(target_os = "macos") {
        parents.push("/Applications".into());
        parents.extend(variable("HOME").map(|home| home.join("Applications")));
    } else {
        found.push("/snap/bin/blender".into());
        parents.extend(["/opt", "/usr/local"].map(PathBuf::from));
        parents.extend(variable("HOME"));
    }
    for parent in parents {
        let Ok(entries) = std::fs::read_dir(parent) else { continue };
        found.extend(
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("blender"))
                .filter_map(|e| program_in(&e.path())),
        );
    }
    found.retain(|p| p.is_file());
    found.sort();
    found.dedup();
    found
}

/// Versions of programs that had to be asked.
static ASKED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

fn version_of(program: &Path) -> Option<String> {
    // Every release keeps its data in a folder named like the version: no need to start anything.
    let real = program.canonicalize().ok()?;
    let near = [real.parent()?.to_path_buf(), real.parent()?.join("../Resources")];
    let mut versions: Vec<Vec<u32>> = near
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains('.') && name.split('.').all(|n| n.parse::<u32>().is_ok()))
        .map(|name| numbers(&name))
        .collect();
    versions.sort();
    if let Some(newest) = versions.pop() {
        return Some(newest.iter().map(u32::to_string).collect::<Vec<_>>().join("."));
    }
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, version)) = asked.iter().find(|(p, _)| *p == real) {
        return Some(version.clone());
    }
    let version = ask_version(program)?;
    asked.push((real, version.clone()));
    Some(version)
}

#[cfg(not(target_arch = "wasm32"))]
mod run {
    use spark_types::clock::Instant;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::Duration;

    use super::Blender;

    const TIMEOUT: Duration = Duration::from_secs(300);

    /// A folder of its own for one run, removed afterwards.
    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Result<Self, String> {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let temp = std::env::temp_dir();
            for _ in 0..100 {
                let dir = temp.join(format!("spark-blend-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Ok(Self(dir)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("cannot create '{}': {e}", dir.display())),
                }
            }
            Err(format!("cannot create a folder in '{}'", temp.display()))
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            // A program that was just ended holds its folder a moment longer.
            for _ in 0..20 {
                match std::fs::remove_dir_all(&self.0) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(25)),
                    _ => break,
                }
            }
        }
    }

    enum Ended {
        Exit(ExitStatus),
        Late,
        Cancelled,
    }

    /// Runs `command` with its output in a file (a full pipe would stop it) and ends it when it takes too long.
    fn wait(command: &mut Command, output: &Path, limit: Duration, cancelled: &dyn Fn() -> bool) -> Result<Ended, String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let failed = |e: std::io::Error| format!("cannot run '{program}': {e}");
        let file = std::fs::File::create(output).map_err(failed)?;
        let errors = file.try_clone().map_err(failed)?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        let mut child = command.stdin(Stdio::null()).stdout(file).stderr(errors).spawn().map_err(failed)?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(failed)? {
                return Ok(Ended::Exit(status));
            }
            let late = started.elapsed() > limit;
            if late || cancelled() {
                end_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Ok(if late { Ended::Late } else { Ended::Cancelled });
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// `blender` may be a launcher or a script: the program it started must end with it.
    fn end_tree(id: u32) {
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new("taskkill");
            command.args(["/T", "/F", "/PID", &id.to_string()]).creation_flags(0x0800_0000);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = Command::new("kill");
            command.args(["-KILL", "--", &format!("-{id}")]);
            command
        };
        let _ = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }

    /// Blender does not take the `\\?\` form of Windows paths everywhere.
    fn plain(path: PathBuf) -> PathBuf {
        let Some(rest) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) else { return path };
        match rest.strip_prefix(r"UNC\") {
            Some(share) => PathBuf::from(format!(r"\\{share}")),
            None => PathBuf::from(rest),
        }
    }

    /// The end of what Blender wrote: its errors come last.
    fn last_lines(output: &Path) -> String {
        let text = std::fs::read(output).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
        let from = lines.iter().rposition(|l| l.starts_with("SPARK:")).unwrap_or(lines.len().saturating_sub(6));
        let end: String = lines[from..].join("\n").chars().take(1500).collect();
        if end.is_empty() { "it wrote nothing".into() } else { format!("it wrote:\n{end}") }
    }

    pub fn ask_version(program: &Path) -> Option<String> {
        let work = Workspace::new().ok()?;
        let output = work.0.join("version.txt");
        let ended = wait(Command::new(program).arg("--version").current_dir(&work.0), &output, Duration::from_secs(60), &|| false).ok()?;
        if !matches!(ended, Ended::Exit(status) if status.success()) {
            return None;
        }
        let text = String::from_utf8_lossy(&std::fs::read(&output).ok()?).into_owned();
        let version = text.lines().find_map(|l| l.trim().strip_prefix("Blender "))?.split_whitespace().next()?.to_owned();
        version.starts_with(|c: char| c.is_ascii_digit()).then_some(version)
    }

    pub fn export(blender: &Blender, source: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        let source = plain(std::path::absolute(source).map_err(|e| e.to_string())?);
        let work = Workspace::new()?;
        let (script, glb, output) = (work.0.join("export.py"), work.0.join("model.glb"), work.0.join("output.txt"));
        std::fs::write(&script, super::SCRIPT).map_err(|e| format!("cannot write '{}': {e}", script.display()))?;
        let limit = std::env::var(super::TIMEOUT_VARIABLE).ok().and_then(|v| v.trim().parse().ok()).map_or(TIMEOUT, Duration::from_secs);
        // The file comes from wherever the asset came from. Its own scripts and drivers stay off; the script opens it
        // the same way.
        let mut command = Command::new(&blender.program);
        command.args(["--background", "--factory-startup", "--disable-autoexec", "--python-exit-code", "3", "--python"]);
        command.arg(&script).arg("--").arg(&source).arg(&glb).current_dir(&work.0);
        let named = format!("Blender {} ({})", blender.version, blender.program.display());
        match wait(&mut command, &output, limit, cancelled)? {
            Ended::Cancelled => return Err("model loading cancelled".into()),
            Ended::Late => {
                return Err(format!(
                    "{named} did not finish the export in {} s and was stopped. {} sets another limit",
                    limit.as_secs(),
                    super::TIMEOUT_VARIABLE
                ));
            }
            Ended::Exit(status) if status.code() == Some(3) => {
                return Err(format!("{named} could not export the file; {}", last_lines(&output)));
            }
            Ended::Exit(status) if !status.success() => {
                return Err(format!("{named} crashed ({status}); {}", last_lines(&output)));
            }
            Ended::Exit(_) => {}
        }
        let bytes = std::fs::read(&glb).map_err(|_| format!("{named} ended without exporting a model; {}", last_lines(&output)))?;
        if !super::is_glb(&bytes) {
            return Err(format!("{named} wrote a damaged GLB file; {}", last_lines(&output)));
        }
        Ok(bytes)
    }
}

#[cfg(not(target_arch = "wasm32"))]
use run::{ask_version, export};

#[cfg(target_arch = "wasm32")]
fn ask_version(_program: &Path) -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
fn export(_blender: &Blender, _source: &Path, _cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    Err("a browser cannot run Blender".into())
}

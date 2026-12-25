//! Packages of a game (ADR 0007): `[dependencies]` in `game.toml`, vendored into `packages/<name>/`, pinned by
//! `spark.lock`. [`crate::registry`] resolves `spark add NAME[@version]` and `spark update` through an index.
//!
//! This module has no network code: `git` sources run the `git` program.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
mod windows;

/// Folder of the vendored packages, inside the game folder.
pub const DIR: &str = "packages";
/// The lock file, next to `game.toml`.
pub const LOCK: &str = "spark.lock";
/// The manifest of a package.
pub const PACKAGE_FILE: &str = "package.toml";
const LOCK_FORMAT: i64 = 1;
const GUARD_FILE: &str = ".spark-packages.guard";
const MARKER_FILE: &str = ".spark-packages.lock";
const PREPARING_MARKER: &str = "spark package transaction v1\n";
const ACTIVE: &str = ".spark-install-";
// No live data depends on directories with this prefix. It is safe to resume deleting them after a crash.
const SCRATCH: &str = ".spark-package-scratch-";

/// Where a dependency comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A folder on this machine (relative to the game folder, or absolute).
    Path(String),
    /// A git repository; `rev` is a branch, tag or commit (`None` = the default branch).
    Git { url: String, rev: Option<String> },
}

/// One `[dependencies]` entry of `game.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    pub source: Source,
    /// Semver range of a package added from the registry (`^1.2`); `spark update` resolves it again. `None` for a
    /// hand-written path/git dependency, which update leaves alone.
    pub version: Option<String>,
}

/// `package.toml` of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageInfo {
    pub name: String,
    pub version: String,
    pub spark: Option<String>,
    pub about: crate::about::About,
}

/// One package in `spark.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locked {
    pub name: String,
    pub version: String,
    /// `path:<dir>` or `git:<url>`.
    pub source: String,
    /// The git commit that was vendored.
    pub commit: Option<String>,
    /// SHA-256 of the vendored files (see [`tree_hash`]).
    pub hash: String,
}

/// State of a vendored package against the lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// Declared in `game.toml` but not in `packages/` (or not locked).
    Missing,
    /// Its files differ from what was locked.
    Changed,
    /// In the lock or `packages/` but not declared.
    Unused,
}

/// A package name: lowercase letters, digits and '-', not starting with '-', at most 64 characters.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn name_error(name: &str) -> String {
    format!("package name '{name}': use lowercase letters, digits and '-' (e.g. \"ui-kit\")")
}

/// The `[dependencies]` table of a `game.toml` text.
pub fn dependencies_of(table: &toml::Table) -> Result<Vec<Dependency>, String> {
    let Some(deps) = table.get("dependencies") else { return Ok(Vec::new()) };
    let deps = deps.as_table().ok_or("[dependencies] must be a table: name = { path = \"...\" } or { git = \"...\" }")?;
    let mut out = Vec::new();
    for (name, spec) in deps {
        if !valid_name(name) {
            return Err(name_error(name));
        }
        let spec = spec
            .as_table()
            .ok_or_else(|| format!("dependency '{name}': expected {{ path = \"...\" }} or {{ git = \"...\", rev = \"...\" }}"))?;
        let get = |k: &str| {
            spec.get(k).map(|v| v.as_str().map(str::to_string).ok_or_else(|| format!("dependency '{name}': {k} must be a \"string\"")))
        };
        for key in spec.keys() {
            if !matches!(key.as_str(), "path" | "git" | "rev" | "version") {
                return Err(format!("dependency '{name}': unknown key '{key}' (allowed: path, git, rev, version)"));
            }
        }
        let version = get("version").transpose()?;
        if let Some(version) = &version {
            crate::registry::VersionReq::parse(version).map_err(|e| format!("dependency '{name}': version: {e}"))?;
        }
        let source = match (get("path").transpose()?, get("git").transpose()?, get("rev").transpose()?) {
            (Some(p), None, None) => {
                if version.is_some() {
                    return Err(format!("dependency '{name}': version belongs to a registry (git) source"));
                }
                Source::Path(p)
            }
            (None, Some(url), rev) => Source::Git { url, rev },
            (Some(_), Some(_), _) => return Err(format!("dependency '{name}': either path or git, not both")),
            (Some(_), None, Some(_)) => return Err(format!("dependency '{name}': rev belongs to a git source")),
            (None, None, _) => return Err(format!("dependency '{name}': needs path = \"...\" or git = \"...\"")),
        };
        out.push(Dependency { name: name.clone(), source, version });
    }
    Ok(out)
}

/// Reads `package.toml` of the package in `dir`.
pub fn read_package(dir: &Path) -> Result<PackageInfo, String> {
    let file = dir.join(PACKAGE_FILE);
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e} (a package has a package.toml)", file.display()))?;
    let t: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("{}: {}", file.display(), e.message()))?;
    let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_string);
    for key in t.keys() {
        if !matches!(key.as_str(), "name" | "version" | "spark") && !crate::about::KEYS.contains(&key.as_str()) {
            let allowed = crate::about::KEYS.join(", ");
            return Err(format!("{}: unknown key '{key}' (allowed: name, version, spark, {allowed})", file.display()));
        }
    }
    let name = s("name").ok_or_else(|| format!("{}: needs name = \"...\"", file.display()))?;
    if !valid_name(&name) {
        return Err(format!("{}: {}", file.display(), name_error(&name)));
    }
    let version = s("version").ok_or_else(|| format!("{}: needs version = \"1.0.0\"", file.display()))?;
    if crate::manifest::parse_version(&version).is_none() {
        return Err(format!("{}: version must look like \"1.2.0\", got \"{version}\"", file.display()));
    }
    // Models, textures and sounds alone are a package too.
    if !dir.join("init.luau").is_file() && package_files(dir)?.iter().all(|(file, _)| file == PACKAGE_FILE) {
        return Err(format!("{}: the package is empty; add an init.luau (what require(\"@pkg/{name}\") returns) or assets", dir.display()));
    }
    let about = crate::about::About::read(&t).map_err(|e| format!("{}: {e}", file.display()))?;
    if let Some(preview) = &about.preview
        && !dir.join(preview).is_file()
    {
        return Err(format!("{}: preview '{preview}' is not there", file.display()));
    }
    let spark = s("spark");
    if t.contains_key("spark") && spark.as_deref().and_then(crate::manifest::parse_version).is_none() {
        return Err(format!("{}: spark must be an engine version such as \"0.1\"", file.display()));
    }
    Ok(PackageInfo { name, version, spark, about })
}

/// Files of a package that are vendored and hashed: everything but dot-files and dot-folders (`.git`).
fn package_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), dir.to_path_buf())];
    while let Some((rel, path)) = stack.pop() {
        let entries = std::fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for e in entries {
            let e = e.map_err(|e| format!("{}: {e}", path.display()))?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let kind = e.file_type().map_err(|e| format!("{}: {e}", e))?;
            let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            // Links are not followed: a package never reaches outside its folder.
            if kind.is_dir() {
                stack.push((child, e.path()));
            } else if kind.is_file() {
                out.push((child, e.path()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// SHA-256 over the sorted `(path, length, contents)` of the files of `dir`: the same on every system.
pub fn tree_hash(dir: &Path) -> Result<String, String> {
    files_hash(&package_files(dir)?)
}

fn files_hash(files: &[(String, PathBuf)]) -> Result<String, String> {
    let mut h = crate::sha256::Sha256::new();
    for (rel, path) in files {
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        h.update(rel.as_bytes());
        h.update(&[0]);
        h.update(&(data.len() as u64).to_le_bytes());
        h.update(&data);
    }
    Ok(crate::sha256::hex(&h.finalize()))
}

/// Copies the package files of `from` into `to` (replaced as a whole: a half-copied package is never left).
fn vendor(from: &Path, to: &Path) -> Result<(), String> {
    let parent = to.parent().ok_or("bad package folder")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let stage = parent.join(format!(".{}.{}.spark-tmp", to.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    let copy = || -> Result<(), String> {
        for (rel, path) in package_files(from)? {
            let dst = stage.join(&rel);
            if let Some(d) = dst.parent() {
                std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            copy_synced(&path, &dst).map_err(|e| format!("{} -> {}: {e}", path.display(), dst.display()))?;
        }
        Ok(())
    };
    if let Err(e) = copy() {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(e);
    }
    let old = parent.join(format!(".{}.{}.spark-old", to.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let had = to.exists();
    if had {
        std::fs::rename(to, &old).map_err(|e| format!("cannot replace {}: {e}", to.display()))?;
    }
    if let Err(e) = std::fs::rename(&stage, to) {
        if had {
            let _ = std::fs::rename(&old, to);
        }
        let _ = std::fs::remove_dir_all(&stage);
        return Err(format!("cannot move the package into {}: {e}", to.display()));
    }
    if had {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(())
}

pub(crate) fn git(args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new("git");
    // The transports a package may use (see [`check_git_url`]): a transport helper (`ext::`, `fd::`) runs a local
    // command, so it stays disabled for every git call, not only for the clone.
    cmd.env("GIT_ALLOW_PROTOCOL", "https:http:ssh:file");
    cmd.args(["-c", "protocol.ext.allow=never", "-c", "protocol.fd.allow=never"]);
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    if !io::IsTerminal::is_terminal(&io::stdin()) {
        // Nobody can answer (the editor, a build server): fail with a reason instead of waiting for a password.
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("cannot run git ({e}); install git to use git packages"))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Checks a git source before it reaches `git`.
///
/// Git reads `ext::cmd`, `fd::n` and other `<helper>::` prefixes as *transport helpers* and runs them on this machine,
/// so a `game.toml` from an untrusted game folder could execute a command through `spark install`. Only transports
/// that git serves itself are accepted: `https://`, `http://`, `ssh://`, `git@host:path` (scp syntax, which uses ssh)
/// and a local folder. Everything else is refused, naming the transport that was used.
pub fn check_git_url(url: &str) -> Result<(), String> {
    const ALLOWED: &str = "https://, http://, ssh://, git@host:path and local folders";
    let refuse = |why: &str| -> Result<(), String> { Err(format!("git url '{url}' {why}; allowed: {ALLOWED}")) };
    if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
        return refuse("is empty or starts with an option");
    }
    // An explicit local path may contain ':' (a legal character in a Unix file name), so it is recognised first.
    let local_prefix = ["/", "\\", "./", ".\\", "../", "..\\", "~/"].iter().any(|p| url.starts_with(*p));
    if local_prefix {
        return Ok(());
    }
    let Some((head, rest)) = url.split_once(':') else { return Ok(()) }; // no colon: a relative folder
    let scheme = head.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && head.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !scheme {
        // `git@host:path`: no helper involved (the part before ':' is not a scheme).
        return match head.split_once('@') {
            Some((user, host)) if !user.is_empty() && !host.is_empty() && !host.starts_with('-') && !rest.is_empty() => Ok(()),
            _ => refuse("is not a URL git can read without a transport helper"),
        };
    }
    match head.to_ascii_lowercase().as_str() {
        "https" | "http" | "ssh" => {
            let authority = rest.strip_prefix("//").unwrap_or("");
            if authority.is_empty() || authority.starts_with('-') { refuse("has no host") } else { Ok(()) }
        }
        // A Windows drive letter: `C:\repo` or `C:/repo`.
        _ if head.len() == 1 && (rest.starts_with('\\') || rest.starts_with('/')) => Ok(()),
        _ => Err(format!(
            "git url '{url}' uses the transport '{}', which can run local commands; allowed: {ALLOWED}",
            head.to_ascii_lowercase()
        )),
    }
}

/// Fetches a git source into a temporary folder at `rev` (or `commit`, which wins: the lock pins it). Returns the folder
/// and the commit.
pub(crate) fn fetch_git(url: &str, rev: Option<&str>, commit: Option<&str>) -> Result<(PathBuf, String), String> {
    check_git_url(url)?;
    let tmp = std::env::temp_dir().join(format!("spark-pkg-{}-{}", std::process::id(), unique()));
    let _ = std::fs::remove_dir_all(&tmp);
    let tmp_s = tmp.to_string_lossy().into_owned();
    // The files exactly as committed (no line-ending conversion): the lock hash must be the same on every machine.
    let target = commit.or(rev).unwrap_or("HEAD");
    if target.starts_with('-') {
        return Err(format!("git rev '{target}' is not a revision"));
    }
    let checkout = (|| {
        let mut clone = vec!["-c", "core.autocrlf=false", "-c", "core.eol=lf", "clone", "--quiet", "--no-checkout"];
        if target == "HEAD" {
            clone.extend(["--depth", "1"]);
        }
        clone.extend(["--", url, &tmp_s]);
        git(&clone, None)?;
        git(&["config", "core.autocrlf", "false"], Some(&tmp))?;
        git(&["checkout", "--quiet", "--detach", target], Some(&tmp))?;
        git(&["rev-parse", "HEAD"], Some(&tmp))
    })();
    match checkout {
        Ok(c) => Ok((tmp, c)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(e)
        }
    }
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

// Only wrap a successfully acquired lock. On Unix an unrelated fork can briefly
// share the open file description, so closing our handle alone may not release it.
struct PackageLock(std::fs::File);

impl Drop for PackageLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Remove the operation marker before releasing the exclusive lock.
struct InstallGuard {
    path: PathBuf,
    _lock: PackageLock,
    recovered: bool,
}

/// A pre-protocol marker only has a PID and is not protected by our OS lock.
/// Refuse to remove it unless the platform positively reports that PID absent.
#[cfg(windows)]
fn legacy_process_gone(pid: u32) -> bool {
    windows::process_gone(pid)
}

#[cfg(unix)]
fn legacy_process_gone(pid: u32) -> bool {
    pid != 0 && i32::try_from(pid).is_ok() && process_alive::state(pid.into()) == process_alive::State::Dead
}

#[cfg(not(any(windows, unix)))]
fn legacy_process_gone(_pid: u32) -> bool {
    false
}

impl InstallGuard {
    fn acquire(game: &Path) -> Result<Self, String> {
        let guard_path = game.join(GUARD_FILE);
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&guard_path)
            .map_err(|e| format!("{}: {e}", guard_path.display()))?;
        lock.try_lock().map_err(|e| format!("{}: {e}; another package operation may be running", guard_path.display()))?;
        let lock = PackageLock(lock);
        let path = game.join(MARKER_FILE);
        match std::fs::read_to_string(&path) {
            Ok(marker) if stale_marker(&marker) => {
                std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Ok(_) => {
                return Err(format!(
                    "{}: another package operation may be running; check the legacy marker before removing it",
                    path.display()
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        // Publish a complete marker or none. An empty marker is indistinguishable from a legacy
        // installer just starting up, so it cannot safely be removed automatically.
        let temporary = game.join(".spark-packages.marker-tmp");
        match std::fs::remove_file(&temporary) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(format!("{}: {e}", temporary.display())),
            _ => {}
        }
        let marker = format!("pid={}\nprotocol=2\n", std::process::id());
        let result = write_synced(&temporary, marker.as_bytes()).and_then(|()| publish_marker(&temporary, &path));
        let _ = std::fs::remove_file(&temporary);
        result.map_err(|e| format!("{}: {e}; another package operation may be running", path.display()))?;
        let mut guard = Self { path, _lock: lock, recovered: false };
        // A previous rollback may have left the original packages in its backup directory.
        // Do not allow another operation to overwrite the remaining recovery evidence.
        let entries = std::fs::read_dir(game).map_err(|e| format!("{}: {e}", game.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", game.display()))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.strip_prefix(SCRATCH).is_some_and(stage_suffix) {
                // A previously completed transaction or a stage not yet published. It cannot
                // block package operations even if an antivirus still has a file open there.
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            } else if name.starts_with(ACTIVE) {
                let stage = entry.path();
                let kind = entry.file_type().map_err(|e| format!("{}: {e}", stage.display()))?;
                if !kind.is_dir() {
                    return Err(format!("{}: transaction path is not a directory", stage.display()));
                }
                if stage.join("transaction.toml").is_file() {
                    recover_transaction(game, &stage)?;
                } else if std::fs::read_to_string(stage.join("preparing")).ok().as_deref() == Some(PREPARING_MARKER)
                    && !stage.join("backup").exists()
                {
                    retire_stage(game, &stage)?;
                } else {
                    return Err(format!(
                        "unfinished package transaction at {}; inspect and recover it before starting another package operation",
                        stage.display()
                    ));
                }
                guard.recovered = true;
            }
        }
        Ok(guard)
    }
}

fn stale_marker(marker: &str) -> bool {
    let mut lines = marker.lines();
    let Some(pid) = lines.next().and_then(|line| line.strip_prefix("pid=")).and_then(|pid| pid.parse().ok()) else { return false };
    match (lines.next(), lines.next()) {
        (Some("protocol=2"), None) => true, // the caller owns the protocol-2 OS lock
        (None, None) => legacy_process_gone(pid),
        _ => false,
    }
}

fn publish_marker(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return windows::rename(from, to, false);
    // No overwrite: older installers still use create_new and do not take the OS lock.
    #[cfg(not(windows))]
    std::fs::hard_link(from, to)
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Finish recovery without resolving, copying or refreshing any package source.
pub fn recover(game: &Path) -> Result<bool, String> {
    Ok(InstallGuard::acquire(game)?.recovered)
}

/// Vendors one dependency into `game/packages/<name>/` and returns its lock entry. `pinned`: the commit of the lock,
/// used instead of `rev` (`spark install` gives back exactly what was locked).
pub fn install_one(game: &Path, dep: &Dependency, pinned: Option<&str>) -> Result<Locked, String> {
    install_into(game, &game.join(DIR), dep, pinned)
}

fn install_into(game: &Path, destination: &Path, dep: &Dependency, pinned: Option<&str>) -> Result<Locked, String> {
    let (dir, commit, cleanup, source) = match &dep.source {
        Source::Path(p) => {
            let dir = if Path::new(p).is_absolute() { PathBuf::from(p) } else { game.join(p) };
            (dir, None, false, format!("path:{p}"))
        }
        Source::Git { url, rev } => {
            let (dir, commit) = fetch_git(url, rev.as_deref(), pinned)?;
            (dir, Some(commit), true, format!("git:{url}"))
        }
    };
    let result = (|| {
        let info = read_package(&dir)?;
        if info.name != dep.name {
            return Err(format!(
                "dependency '{}' points at the package '{}' (the name in its package.toml); use that name",
                dep.name, info.name
            ));
        }
        let manifest = crate::manifest::Manifest { spark: info.spark.clone(), ..Default::default() };
        if let Some(warning) = manifest.version_warning(spark_core::VERSION) {
            return Err(format!("package '{}': {}", dep.name, warning.replace("this game", "this package")));
        }
        let to = destination.join(&dep.name);
        if dir.canonicalize().ok() == game.join(DIR).join(&dep.name).canonicalize().ok() {
            return Err(format!("dependency '{}' points at its own vendored folder", dep.name));
        }
        vendor(&dir, &to)?;
        let hash = tree_hash(&to)?;
        Ok(Locked { name: dep.name.clone(), version: info.version, source: source.clone(), commit: commit.clone(), hash })
    })();
    if cleanup {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

/// Reads `spark.lock` (missing = empty).
pub fn read_lock(game: &Path) -> Result<Vec<Locked>, String> {
    let path = game.join(LOCK);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let t: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()))?;
    if t.get("format").and_then(|v| v.as_integer()) != Some(LOCK_FORMAT) {
        return Err(format!("{}: format = {LOCK_FORMAT} expected (made by a newer Spark?)", path.display()));
    }
    let mut out = Vec::new();
    let packages = match t.get("package") {
        None => &[][..],
        Some(value) => {
            value.as_array().map(Vec::as_slice).ok_or_else(|| format!("{}: package must be an array of tables", path.display()))?
        }
    };
    for p in packages {
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let need = |k: &str| s(k).ok_or_else(|| format!("{}: a [[package]] without {k}", path.display()));
        let entry =
            Locked { name: need("name")?, version: need("version")?, source: need("source")?, commit: s("commit"), hash: need("hash")? };
        let hex = |s: &str| s.bytes().all(|c| c.is_ascii_hexdigit());
        if !valid_name(&entry.name) || out.iter().any(|existing: &Locked| existing.name == entry.name) {
            return Err(format!("{}: invalid or duplicate package name '{}'", path.display(), entry.name));
        }
        if crate::manifest::parse_version(&entry.version).is_none() {
            return Err(format!("{}: invalid version for package '{}'", path.display(), entry.name));
        }
        if entry.hash.len() != 64 || !hex(&entry.hash) {
            return Err(format!("{}: invalid hash for package '{}'", path.display(), entry.name));
        }
        let source_valid = if let Some(source) = entry.source.strip_prefix("path:") {
            !source.is_empty() && entry.commit.is_none()
        } else if let Some(source) = entry.source.strip_prefix("git:") {
            !source.is_empty() && entry.commit.as_ref().is_some_and(|c| matches!(c.len(), 40 | 64) && hex(c))
        } else {
            false
        };
        if !source_valid {
            return Err(format!("{}: invalid source or commit for package '{}'", path.display(), entry.name));
        }
        out.push(entry);
    }
    Ok(out)
}

/// Writes `spark.lock` (sorted by name).
pub fn write_lock(game: &Path, locked: &[Locked]) -> Result<(), String> {
    let mut sorted = locked.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut text = String::from("# Written by `spark add` / `spark install`. Commit it with the game.\nformat = 1\n");
    let q = |s: &str| toml_edit::Value::from(s).to_string();
    for l in &sorted {
        text.push_str(&format!("\n[[package]]\nname = {}\nversion = {}\nsource = {}\n", q(&l.name), q(&l.version), q(&l.source)));
        if let Some(c) = &l.commit {
            text.push_str(&format!("commit = {}\n", q(c)));
        }
        text.push_str(&format!("hash = {}\n", q(&l.hash)));
    }
    let path = game.join(LOCK);
    replace_synced(&path, text.as_bytes())
}

// A crash before publishing spark.lock must not strand its partially written temporary in the game.
// The active journal owns both the temporary and the completed file until the final atomic move.
fn commit_lock(game: &Path, stage: &Path, locked: &[Locked]) -> Result<(), String> {
    write_lock(stage, locked)?;
    durable_rename(&stage.join(LOCK), &game.join(LOCK))
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = std::fs::File::create_new(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn copy_synced(from: &Path, to: &Path) -> io::Result<()> {
    let mut src = std::fs::File::open(from)?;
    let mut dst = std::fs::File::create_new(to)?;
    io::copy(&mut src, &mut dst)?;
    // Keep the Unix executable bit. On Windows do not copy a read-only attribute to the vendored
    // copy or journal: the installer must be able to replace and clean up those files.
    #[cfg(unix)]
    dst.set_permissions(src.metadata()?.permissions())?;
    dst.sync_all()
}

fn replace_synced(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.{}.spark-tmp", std::process::id(), unique()));
    write_synced(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    durable_rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Files are flushed when written. On Unix flush directory entries bottom-up before publication.
#[cfg(unix)]
fn sync_tree(path: &Path) -> Result<(), String> {
    for entry in std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
        if entry.file_type().map_err(|e| format!("{}: {e}", entry.path().display()))?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    sync_directory(path)
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    std::fs::File::open(path).and_then(|file| file.sync_all()).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// All live-state transitions use same-volume atomic moves. On Windows request write-through;
/// on Unix make both sides of the rename durable before performing the next transition.
fn durable_rename(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let result = windows::rename(from, to, true);
    #[cfg(not(windows))]
    let result = std::fs::rename(from, to);
    result.map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))?;
    if let Some(parent) = to.parent() {
        sync_directory(parent)?;
    }
    if let Some(parent) = from.parent().filter(|p| Some(*p) != to.parent()) {
        sync_directory(parent)?;
    }
    Ok(())
}

fn present(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The dependencies declared in `game/game.toml`.
pub fn declared(game: &Path) -> Result<Vec<Dependency>, String> {
    let path = game.join(crate::manifest::FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let t: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()))?;
    dependencies_of(&t).map_err(|e| format!("{}: {e}", path.display()))
}

fn source_key(source: &Source) -> String {
    match source {
        Source::Path(path) => format!("path:{path}"),
        Source::Git { url, .. } => format!("git:{url}"),
    }
}

/// A read of the committed package set. No files are created by readers, including in a fresh checkout.
pub struct ReadAccess<'a> {
    game: &'a Path,
    guard: Option<PackageLock>,
}

pub struct InstalledPackages {
    pub states: BTreeMap<String, Health>,
    pub locks: Vec<Locked>,
    /// Files that must be included when exporting the declared, verified packages.
    pub required_files: Vec<PathBuf>,
}

/// Read the package set without racing a cooperating package writer or accepting an unfinished journal.
pub fn read_access(game: &Path) -> Result<ReadAccess<'_>, String> {
    let path = game.join(GUARD_FILE);
    let guard = match std::fs::File::open(&path) {
        Ok(file) => {
            file.try_lock_shared().map_err(|e| format!("{}: {e}; another package operation may be running", path.display()))?;
            Some(PackageLock(file))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let access = ReadAccess { game, guard };
    access.verify()?;
    Ok(access)
}

impl ReadAccess<'_> {
    /// Call after using project files and before reporting success or publishing a build.
    pub fn verify(&self) -> Result<(), String> {
        let entries = std::fs::read_dir(self.game).map_err(|e| format!("{}: {e}", self.game.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", self.game.display()))?;
            if entry.file_name().to_string_lossy().starts_with(ACTIVE) {
                return Err(format!("unfinished package transaction at {}; run `spark install --recover`", entry.path().display()));
            }
        }
        if present(&self.game.join(MARKER_FILE))? {
            return Err("unfinished package operation; wait for the writer to exit, then run `spark install --recover`".into());
        }
        // A writer always creates this persistent guard before changing files. A fresh checkout can
        // be read without creating the guard, but if one appeared during the read, retry under it.
        if self.guard.is_none() && present(&self.game.join(GUARD_FILE))? {
            return Err("a package operation started while reading the project; retry".into());
        }
        Ok(())
    }

    /// Resolve the index from the same committed manifest as the dependency ranges.
    /// Consume the shared guard so a subsequent add can acquire the writer lock.
    pub(crate) fn load_registry(self, source: Option<&str>) -> Result<crate::registry::Loaded, String> {
        let source = match source {
            Some(source) => source.to_string(),
            None => crate::registry::configured_source(self.game)?,
        };
        // On a fresh checkout, detect a first writer before fetching or caching the wrong index.
        self.verify()?;
        let loaded = crate::registry::load_source(self.game, &source)?;
        self.verify()?;
        Ok(loaded)
    }

    /// Every package the game declares, locks or has in `packages/`, with its state.
    pub fn installed(&self) -> Result<InstalledPackages, String> {
        let installed = installed_packages(self.game)?;
        self.verify()?;
        Ok(installed)
    }
}

pub fn health(game: &Path) -> Result<BTreeMap<String, Health>, String> {
    Ok(read_access(game)?.installed()?.states)
}

fn installed_packages(game: &Path) -> Result<InstalledPackages, String> {
    let declared = declared(game)?;
    let lock = read_lock(game)?;
    let mut out = BTreeMap::new();
    let mut required_files = Vec::new();
    for d in &declared {
        let state = match lock.iter().find(|l| l.name == d.name) {
            None => Health::Missing,
            Some(l) => {
                let dir = game.join(DIR).join(&d.name);
                if !dir.join(PACKAGE_FILE).is_file() {
                    Health::Missing
                } else if l.source != source_key(&d.source) {
                    Health::Changed
                } else {
                    let files = package_files(&dir)?;
                    if files_hash(&files)? == l.hash {
                        required_files.extend(files.into_iter().map(|(rel, _)| Path::new(DIR).join(&d.name).join(rel)));
                        Health::Ok
                    } else {
                        Health::Changed
                    }
                }
            }
        };
        out.insert(d.name.clone(), state);
    }
    let directory = game.join(DIR);
    let mut vendored = Vec::new();
    match std::fs::read_dir(&directory) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|e| format!("{}: {e}", directory.display()))?;
                let kind = entry.file_type().map_err(|e| format!("{}: {e}", entry.path().display()))?;
                if kind.is_dir() {
                    vendored.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", directory.display())),
    }
    for name in lock.iter().map(|l| l.name.clone()).chain(vendored.into_iter().filter(|n| !n.starts_with('.'))) {
        out.entry(name).or_insert(Health::Unused);
    }
    if !required_files.is_empty() {
        required_files.extend([PathBuf::from(crate::manifest::FILE), PathBuf::from(LOCK)]);
    }
    Ok(InstalledPackages { states: out, locks: lock, required_files })
}

/// Rewrites the `[dependencies]` table of `game.toml` (other keys, comments and their order stay as they are).
pub fn set_dependency(game: &Path, name: &str, source: Option<&Source>) -> Result<(), String> {
    let text = dependency_document(game, name, source, None)?;
    replace_synced(&game.join(crate::manifest::FILE), text.as_bytes())
}

fn dependency_document(game: &Path, name: &str, source: Option<&Source>, version: Option<&str>) -> Result<String, String> {
    let path = game.join(crate::manifest::FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| format!("{}: {e}", path.display()))?;
    let deps = doc.entry("dependencies").or_insert(toml_edit::table());
    let deps = deps.as_table_mut().ok_or_else(|| format!("{}: dependencies must be a [dependencies] table", path.display()))?;
    match source {
        None => {
            deps.remove(name);
        }
        Some(src) => {
            let mut t = toml_edit::InlineTable::new();
            match src {
                Source::Path(p) => {
                    t.insert("path", p.as_str().into());
                }
                Source::Git { url, rev } => {
                    t.insert("git", url.as_str().into());
                    if let Some(r) = rev {
                        t.insert("rev", r.as_str().into());
                    }
                    if let Some(version) = version {
                        t.insert("version", version.into());
                    }
                }
            }
            deps[name] = toml_edit::value(t);
        }
    }
    let empty = deps.is_empty();
    if empty {
        doc.remove("dependencies");
    }
    Ok(doc.to_string())
}

/// `spark add`: declares, vendors and locks one package.
pub fn add(game: &Path, name: &str, source: Source) -> Result<Locked, String> {
    add_package(game, name, source, None, None)
}

/// [`add`] for a source whose package name is not known yet.
pub fn add_from(game: &Path, source: Source) -> Result<Locked, String> {
    let name = match &source {
        Source::Path(path) => read_package(&game.join(path))?.name,
        Source::Git { url, rev } => {
            let (dir, _) = fetch_git(url, rev.as_deref(), None)?;
            let info = read_package(&dir);
            let _ = std::fs::remove_dir_all(&dir);
            info?.name
        }
    };
    add(game, &name, source)
}

/// Writes `registry = "..."` into `game.toml`; empty = the default again.
pub fn set_registry(game: &Path, source: &str) -> Result<(), String> {
    let path = game.join(crate::manifest::FILE);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", path.display())),
        text => text.unwrap_or_default(),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| format!("{}: {e}", path.display()))?;
    match source.trim() {
        "" => drop(doc.remove("registry")),
        source => doc["registry"] = toml_edit::value(source),
    }
    replace_synced(&path, doc.to_string().as_bytes())
}

/// `spark add NAME[@version]` from the registry: resolves the newest compatible version and vendors it.
pub fn add_named(game: &Path, spec: &str) -> Result<Locked, String> {
    add_named_with_registry(game, spec, None)
}

/// [`add_named`] with an explicit index (`--registry URL`); `None` uses `game.toml` or the default.
pub fn add_named_with_registry(game: &Path, spec: &str, registry: Option<&str>) -> Result<Locked, String> {
    let (name, requirement, requested) = package_spec(spec)?;
    let loaded = crate::registry::load_with(game, registry)?;
    let selected = loaded.index.select(&name, &requirement, spark_core::VERSION)?;
    // Without an explicit `@range`, stay on the compatibility line of the version that was picked.
    let version = requested.unwrap_or_else(|| format!("^{}", selected.version));
    let source = Source::Git { url: selected.git, rev: Some(selected.rev) };
    add_package(game, &name, source, Some(&version), Some(&selected.sha256))
}

fn package_spec(spec: &str) -> Result<(String, crate::registry::VersionReq, Option<String>), String> {
    let (name, version) = match spec.split_once('@') {
        Some((name, version)) => (name, Some(version)),
        None => (spec, None),
    };
    if !valid_name(name) {
        return Err(name_error(name));
    }
    let requested = match version {
        Some(version) if version.trim().is_empty() => return Err(format!("package '{name}': empty version after '@'")),
        Some(version) => Some(version.trim().to_string()),
        None => None,
    };
    let requirement = match &requested {
        Some(version) => crate::registry::VersionReq::parse(version)?,
        None => crate::registry::VersionReq::any(),
    };
    Ok((name.to_string(), requirement, requested))
}

fn add_package(game: &Path, name: &str, source: Source, version: Option<&str>, expected_sha: Option<&str>) -> Result<Locked, String> {
    // A path is written with '/' so the game works on every system.
    let source = match source {
        Source::Path(p) => Source::Path(p.replace('\\', "/")),
        other => other,
    };
    edit_package(game, name, Some(source), version, expected_sha)?.ok_or_else(|| format!("package '{name}' was not prepared"))
}

/// `spark remove`: the package leaves `game.toml`, `spark.lock` and `packages/`.
pub fn remove(game: &Path, name: &str) -> Result<(), String> {
    edit_package(game, name, None, None, None).map(|_| ())
}

/// `spark update [NAME]`: resolves the declared registry range again and vendors the newest compatible version.
pub fn update(game: &Path, name: Option<&str>, registry: Option<&str>) -> Result<Vec<Locked>, String> {
    let access = read_access(game)?;
    let declared = declared(game)?;
    access.verify()?; // A missing game.toml during replacement is not an empty dependency set.
    let targets: Vec<&Dependency> = match name {
        Some(name) => {
            let Some(found) = declared.iter().find(|dependency| dependency.name == name) else {
                return Err(format!("no package '{name}' in this game"));
            };
            if found.version.is_none() {
                return Err(format!("package '{name}' is not from the registry (it has no version = range)"));
            }
            vec![found]
        }
        None => declared.iter().filter(|dependency| dependency.version.is_some()).collect(),
    };
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let loaded = access.load_registry(registry)?;
    let mut updated = Vec::with_capacity(targets.len());
    for dependency in targets {
        let range = dependency.version.as_deref().ok_or_else(|| format!("package '{}' is not from the registry", dependency.name))?;
        let requirement = crate::registry::VersionReq::parse(range)?;
        let selected = loaded.index.select(&dependency.name, &requirement, spark_core::VERSION)?;
        let source = Source::Git { url: selected.git, rev: Some(selected.rev) };
        let locked = add_package(game, &dependency.name, source, Some(range), Some(&selected.sha256))?;
        updated.push(locked);
    }
    Ok(updated)
}

fn edit_package(
    game: &Path,
    name: &str,
    source: Option<Source>,
    version: Option<&str>,
    expected_sha: Option<&str>,
) -> Result<Option<Locked>, String> {
    if !valid_name(name) {
        return Err(name_error(name));
    }
    let _guard = InstallGuard::acquire(game)?;
    let declared = declared(game)?;
    let mut lock = read_lock(game)?;
    let package = Path::new(DIR).join(name);
    if source.is_none() && !declared.iter().any(|d| d.name == name) && !lock.iter().any(|l| l.name == name) && !game.join(&package).exists()
    {
        return Err(format!("no package '{name}' in this game"));
    }
    let manifest = dependency_document(game, name, source.as_ref(), version)?;
    let adding = source.is_some();
    let stage = create_stage(game)?;
    let incoming = stage.join("incoming");
    let prepared = (|| {
        write_synced(&incoming.join(crate::manifest::FILE), manifest.as_bytes()).map_err(|e| format!("{}: {e}", incoming.display()))?;
        source
            .map(|source| {
                ensure_packages_dir(game, &stage)?;
                let installed = install_into(
                    game,
                    &incoming.join(DIR),
                    &Dependency { name: name.to_string(), source, version: version.map(str::to_string) },
                    None,
                )?;
                if let Some(expected) = expected_sha
                    && installed.hash != expected
                {
                    return Err(format!(
                        "package '{name}' {}: the files at its source do not match the index sha256 (expected {expected}, got {})",
                        installed.version, installed.hash
                    ));
                }
                Ok(installed)
            })
            .transpose()
    })();
    let locked = finish_preparation(&stage, prepared)?;
    lock.retain(|l| l.name != name);
    if let Some(entry) = &locked {
        lock.push(entry.clone());
    }
    let changes = [(package.as_path(), adding), (Path::new(crate::manifest::FILE), true)];
    commit_changes(game, &stage, changes, |active| commit_lock(game, active, &lock))?;
    Ok(locked)
}

/// `spark search WORD`: packages of the configured index whose name or description contains `word`.
pub fn search(game: &Path, word: &str, registry: Option<&str>) -> Result<Vec<crate::registry::Hit>, String> {
    let word = word.trim();
    if word.is_empty() {
        return Err("search needs a word".into());
    }
    let loaded = crate::registry::load_with(game, registry)?;
    Ok(loaded.index.search(word, spark_core::VERSION))
}

/// `spark install`: vendors every declared package again (git ones at the locked commit), drops undeclared ones and
/// rewrites the lock. Stops at the first failure, with the lock as it was.
pub fn install(game: &Path) -> Result<Vec<Locked>, String> {
    install_with_lock(game, false)
}

/// Installs only the exact dependency set and content recorded in spark.lock.
pub fn install_locked(game: &Path) -> Result<Vec<Locked>, String> {
    install_with_lock(game, true)
}

fn install_with_lock(game: &Path, strict: bool) -> Result<Vec<Locked>, String> {
    let _guard = InstallGuard::acquire(game)?;
    let declared = declared(game)?;
    let old = read_lock(game)?;
    if strict {
        if old.len() != declared.len() {
            return Err("spark.lock does not match the dependency set; run spark install to refresh it".into());
        }
        for dep in &declared {
            let Some(entry) = old.iter().find(|l| l.name == dep.name && l.source == source_key(&dep.source)) else {
                return Err(format!("package '{}': source is not locked; run spark install to refresh spark.lock", dep.name));
            };
            if matches!(dep.source, Source::Git { .. }) && entry.commit.is_none() {
                return Err(format!("package '{}': no git commit in spark.lock", dep.name));
            }
        }
    }
    // Resolve, copy and hash every dependency before touching the working package tree.
    let stage = create_stage(game)?;
    let incoming = stage.join("incoming");
    let prepared = (|| {
        ensure_packages_dir(game, &stage)?;
        let mut locked = Vec::new();
        for d in &declared {
            let pinned = match &d.source {
                Source::Git { url, .. } => {
                    old.iter().find(|l| l.name == d.name && l.source == format!("git:{url}")).and_then(|l| l.commit.clone())
                }
                Source::Path(_) => None,
            };
            let installed = install_into(game, &incoming.join(DIR), d, pinned.as_deref()).map_err(|e| format!("{}: {e}", d.name))?;
            if strict && !old.contains(&installed) {
                return Err(format!(
                    "package '{}': content differs from spark.lock; restore the locked source or run spark install to refresh",
                    d.name
                ));
            }
            locked.push(installed);
        }
        Ok(locked)
    })();
    let locked = finish_preparation(&stage, prepared)?;
    let packages = game.join(DIR);
    let entries = match std::fs::read_dir(&packages) {
        Ok(entries) => entries,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(format!("{}: {e}", packages.display()));
        }
    };
    let mut paths: Vec<_> = declared.iter().map(|d| (Path::new(DIR).join(&d.name), true)).collect();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(format!("{}: {e}", packages.display()));
            }
        };
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(format!("{}: {e}", entry.path().display()));
            }
        };
        if file_type.is_dir() && !name_text.starts_with('.') && !declared.iter().any(|d| d.name == name_text) {
            paths.push((Path::new(DIR).join(name), false));
        }
    }
    commit_changes(game, &stage, paths.iter().map(|(path, replace)| (path.as_path(), *replace)), |active| {
        if strict { Ok(()) } else { commit_lock(game, active, &locked) }
    })?;
    Ok(locked)
}

fn create_stage(game: &Path) -> Result<PathBuf, String> {
    let stage = game.join(format!("{SCRATCH}{}-{}", std::process::id(), unique()));
    std::fs::create_dir(&stage).map_err(|e| format!("{}: {e}", stage.display()))?;
    finish_preparation(&stage, std::fs::create_dir(stage.join("incoming")).map_err(|e| format!("{}: {e}", stage.display())))?;
    Ok(stage)
}

fn stage_suffix(suffix: &str) -> bool {
    suffix.split_once('-').is_some_and(|(pid, serial)| pid.parse::<u32>().is_ok() && serial.parse::<u64>().is_ok())
}

fn ensure_packages_dir(game: &Path, stage: &Path) -> Result<(), String> {
    let target = game.join(DIR);
    if target.is_dir() {
        return Ok(());
    }
    let empty = stage.join("empty-packages");
    std::fs::create_dir(&empty).map_err(|e| format!("{}: {e}", empty.display()))?;
    sync_directory(&empty)?;
    durable_rename(&empty, &target)
}

fn publish_stage(game: &Path, stage: &Path) -> Result<PathBuf, String> {
    let suffix = stage
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(SCRATCH))
        .ok_or_else(|| format!("invalid scratch stage path: {}", stage.display()))?;
    let active = game.join(format!("{ACTIVE}{suffix}"));
    durable_rename(stage, &active)?;
    Ok(active)
}

/// Never delete a live journal one file at a time. A crash during recursive removal must not
/// leave a recoverable-looking transaction with missing backups or a missing commit marker.
fn retire_stage(game: &Path, stage: &Path) -> Result<(), String> {
    let retired = game.join(format!("{SCRATCH}{}-{}", std::process::id(), unique()));
    durable_rename(stage, &retired)?;
    let _ = std::fs::remove_dir_all(retired);
    Ok(())
}

fn finish_preparation<T>(stage: &Path, result: Result<T, String>) -> Result<T, String> {
    if result.is_err() {
        let _ = std::fs::remove_dir_all(stage);
    }
    result
}

// A journal truncated at a table boundary can still parse as valid TOML. Check the actual backups
// before moving anything, including for v1 journals written before change_count was added.
fn verify_backups(stage: &Path, listed: &BTreeSet<&Path>) -> Result<(), String> {
    let backup = stage.join("backup");
    for relative in [Path::new(""), Path::new(DIR)] {
        let dir = backup.join(relative);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = relative.join(entry.file_name());
            if path == Path::new(DIR) && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if !listed.contains(path.as_path()) {
                return Err(format!("{}: backup not listed in transaction journal", entry.path().display()));
            }
        }
    }
    Ok(())
}

/// Roll back a journaled transaction. The journal and backups are kept until every restore succeeds.
fn recover_transaction(game: &Path, stage: &Path) -> Result<(), String> {
    let journal = stage.join("transaction.toml");
    let text = std::fs::read_to_string(&journal).map_err(|e| format!("{}: {e}", journal.display()))?;
    let plan: toml::Table = text.parse().map_err(|e| format!("{}: {e}", journal.display()))?;
    if plan.get("format").and_then(toml::Value::as_integer) != Some(1) {
        return Err(format!("{}: unsupported transaction journal", journal.display()));
    }
    let marker = stage.join("committed");
    let committed = present(&marker)?;
    if committed && !marker.is_file() {
        return Err(format!("{}: invalid transaction commit marker", marker.display()));
    }
    let lock_existed =
        plan.get("lock_existed").and_then(toml::Value::as_bool).ok_or_else(|| format!("{}: missing lock flag", journal.display()))?;
    let original_lock = stage.join("original-lock");
    if !lock_existed && present(&original_lock)? {
        return Err(format!("{}: original lock backup not listed in transaction journal", original_lock.display()));
    }
    let original = if lock_existed && !committed {
        Some(std::fs::read(&original_lock).map_err(|e| format!("{}: cannot read original lock backup: {e}", original_lock.display()))?)
    } else {
        None
    };
    let entries = match plan.get("change") {
        None => &[][..],
        Some(entries) => entries.as_array().map(Vec::as_slice).ok_or_else(|| format!("{}: invalid changes", journal.display()))?,
    };
    if let Some(count) = plan.get("change_count")
        && count.as_integer().and_then(|n| usize::try_from(n).ok()) != Some(entries.len())
    {
        return Err(format!("{}: incomplete transaction journal", journal.display()));
    }
    let mut restore = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in entries {
        let name = entry.get("path").and_then(toml::Value::as_str).ok_or_else(|| format!("{}: missing path", journal.display()))?;
        let path = Path::new(name);
        let parts: Vec<_> = path.components().collect();
        let valid = matches!(parts.as_slice(), [std::path::Component::Normal(name)] if *name == crate::manifest::FILE)
            || matches!(parts.as_slice(), [std::path::Component::Normal(dir), std::path::Component::Normal(_)] if *dir == DIR);
        if !valid || !seen.insert(path) {
            return Err(format!("{}: invalid or duplicate transaction path {name:?}", journal.display()));
        }
        let had =
            entry.get("original").and_then(toml::Value::as_bool).ok_or_else(|| format!("{}: missing original flag", journal.display()))?;
        let replace = entry
            .get("replace")
            .and_then(toml::Value::as_bool)
            .ok_or_else(|| format!("{}: missing replacement flag", journal.display()))?;
        if committed {
            continue;
        }
        let target = game.join(path);
        let saved = stage.join("backup").join(path);
        let incoming = stage.join("incoming").join(path);
        let (target_exists, backup_exists, incoming_exists) = (present(&target)?, present(&saved)?, present(&incoming)?);
        // Both an interrupted commit and an interrupted rollback use these same states. Anything
        // else is ambiguous (lost metadata or an external edit); leave the evidence intact.
        let move_incoming = match (had, replace, target_exists, backup_exists, incoming_exists) {
            (true, true, true, true, false) | (false, true, true, false, false) => true,
            (true, true, true, false, true)
            | (true, true, false, true, true)
            | (true, false, true, false, false)
            | (true, false, false, true, false)
            | (false, true, false, false, true)
            | (false, false, false, false, false) => false,
            _ => return Err(format!("{}: inconsistent transaction state; recovery stopped at {}", journal.display(), target.display())),
        };
        restore.push((target, saved, incoming, move_incoming, backup_exists));
    }
    verify_backups(stage, &seen)?;
    if committed {
        return retire_stage(game, stage);
    }
    for (target, saved, incoming, move_incoming, backup_exists) in restore.into_iter().rev() {
        if move_incoming {
            if let Some(parent) = incoming.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            durable_rename(&target, &incoming)?;
        }
        if backup_exists {
            durable_rename(&saved, &target)?;
        }
    }
    let lock = game.join(LOCK);
    if let Some(original) = original {
        if !std::fs::read(&lock).is_ok_and(|current| current == original) {
            let temporary = stage.join("restore-lock.tmp");
            if present(&temporary)? {
                std::fs::remove_file(&temporary).map_err(|e| format!("{}: {e}", temporary.display()))?;
            }
            write_synced(&temporary, &original).map_err(|e| format!("{}: {e}", temporary.display()))?;
            durable_rename(&temporary, &lock)?;
        }
    } else if present(&lock)? {
        durable_rename(&lock, &stage.join("discarded-lock"))?;
    }
    retire_stage(game, stage)
}

/// Moves prepared replacements and removals, then commits the lock. Backups keep their paths relative to the game.
fn commit_changes<'a>(
    game: &Path,
    stage: &Path,
    paths: impl IntoIterator<Item = (&'a Path, bool)>,
    write_metadata: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let paths: Vec<_> = paths.into_iter().collect();
    let prepared = (|| {
        let lock = game.join(LOCK);
        let lock_existed = present(&lock)?;
        if lock_existed {
            copy_synced(&lock, &stage.join("original-lock")).map_err(|e| format!("{}: {e}", lock.display()))?;
        }
        let mut journal = format!("format = 1\nchange_count = {}\nlock_existed = {lock_existed}\n", paths.len());
        let mut plan = Vec::with_capacity(paths.len());
        for (path, replace) in paths {
            let name = path.to_str().ok_or_else(|| format!("{}: transaction path is not UTF-8", path.display()))?.replace('\\', "/");
            let original = present(&game.join(path))?;
            if original {
                let dir = stage.join("backup").join(path.parent().unwrap_or(Path::new("")));
                std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            if replace && !present(&stage.join("incoming").join(path))? {
                return Err(format!("{}: prepared replacement is missing", path.display()));
            }
            journal
                .push_str(&format!("\n[[change]]\npath = {}\noriginal = {original}\nreplace = {replace}\n", toml_edit::Value::from(name)));
            plan.push((path, replace, original));
        }
        let journal_path = stage.join("transaction.toml");
        write_synced(&journal_path, journal.as_bytes()).map_err(|e| format!("{}: {e}", journal_path.display()))?;
        #[cfg(unix)]
        sync_tree(stage)?;
        Ok(plan)
    })();
    let plan = finish_preparation(stage, prepared)?;
    let stage = publish_stage(game, stage)?;
    let incoming = stage.join("incoming");
    let backup = stage.join("backup");
    let commit = (|| {
        for (path, replace, original) in plan {
            let target = game.join(path);
            if present(&target)? != original {
                return Err(format!("{}: changed while preparing the package operation", target.display()));
            }
            if original {
                durable_rename(&target, &backup.join(path))?;
            }
            if replace {
                durable_rename(&incoming.join(path), &target)?;
            }
        }
        write_metadata(&stage)?;
        let temporary = stage.join("committed.tmp");
        write_synced(&temporary, b"committed\n").map_err(|e| format!("{}: {e}", temporary.display()))?;
        durable_rename(&temporary, &stage.join("committed"))
    })();
    match commit {
        Ok(()) => retire_stage(game, &stage).map_err(|e| format!("packages committed; could not retire the journal: {e}")),
        Err(error) => match recover_transaction(game, &stage) {
            Ok(()) => Err(error),
            Err(rollback) => Err(format!("{error}; recovery failed: {rollback}; see {}", stage.display())),
        },
    }
}

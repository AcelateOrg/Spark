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
    pub description: Option<String>,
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
        if !matches!(key.as_str(), "name" | "version" | "spark" | "description") {
            return Err(format!("{}: unknown key '{key}' (allowed: name, version, spark, description)", file.display()));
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
    if !dir.join("init.luau").is_file() {
        return Err(format!("{}: a package needs an init.luau (what require(\"@pkg/{name}\") returns)", dir.display()));
    }
    let spark = s("spark");
    if t.contains_key("spark") && spark.as_deref().and_then(crate::manifest::parse_version).is_none() {
        return Err(format!("{}: spark must be an engine version such as \"0.1\"", file.display()));
    }
    Ok(PackageInfo { name, version, spark, description: s("description") })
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
        git(&["-c", "core.autocrlf=false", "-c", "core.eol=lf", "clone", "--quiet", "--no-checkout", "--", url, &tmp_s], None)?;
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
    #[cfg(test)]
    if path.ends_with(LOCK) && tests::FAIL_LOCK_WRITE.get() {
        // Leave the actual temporary behind, as if interrupted between sync and rename.
        return Err("test: interrupted spark.lock write".into());
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    std::thread_local! {
        pub(super) static FAIL_LOCK_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("spark-packages-{name}-{}-{}", std::process::id(), unique()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn package(dir: &Path, name: &str, version: &str, body: &str) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join(PACKAGE_FILE), format!("name = \"{name}\"\nversion = \"{version}\"\nspark = \"1.0\"\n")).unwrap();
        std::fs::write(dir.join("init.luau"), body).unwrap();
        std::fs::write(dir.join("src/util.luau"), "return 1\n").unwrap();
    }

    fn game(dir: &Path) {
        std::fs::write(dir.join("main.luau"), "").unwrap();
        std::fs::write(dir.join("game.toml"), "# my game\ntitle = \"Test\"\n").unwrap();
    }

    #[test]
    fn concurrent_package_mutators_are_refused() {
        let root = temp("lock-operation");
        let fresh_reader = read_access(&root).unwrap();
        let guard = InstallGuard::acquire(&root).unwrap();
        assert!(fresh_reader.verify().is_err(), "the first writer invalidates a read without a guard");
        assert!(read_access(&root).is_err());
        assert!(install(&root).unwrap_err().contains("another package operation"));
        assert!(InstallGuard::acquire(&root).is_err());
        drop(guard);
        let reader = read_access(&root).unwrap();
        assert!(install(&root).unwrap_err().contains("another package operation"));
        drop(reader);
        assert!(InstallGuard::acquire(&root).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn inherited_handles_do_not_extend_package_locks() {
        let root = temp("inherited-lock");
        // Like fork before exec, try_clone keeps the same open file description alive.
        let writer = InstallGuard::acquire(&root).unwrap();
        let writer_copy = writer._lock.0.try_clone().unwrap();
        assert!(read_access(&root).is_err());
        drop(writer);
        let reader = read_access(&root).unwrap();
        let reader_copy = reader.guard.as_ref().unwrap().0.try_clone().unwrap();
        let other = read_access(&root).unwrap();
        drop(reader);
        assert!(InstallGuard::acquire(&root).is_err(), "an independent reader still owns its lock");
        drop(other);
        let writer = InstallGuard::acquire(&root).unwrap();
        drop((writer_copy, reader_copy));
        assert!(read_access(&root).is_err(), "dropping old copies must not release a new writer");
        drop(writer);

        // A pre-existing marker fails verification after the lock is acquired, on both paths.
        let marker = root.join(MARKER_FILE);
        std::fs::write(&marker, "incomplete").unwrap();
        assert!(read_access(&root).is_err());
        assert!(InstallGuard::acquire(&root).is_err());
        std::fs::remove_file(marker).unwrap();
        drop(InstallGuard::acquire(&root).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_legacy_marker_is_removed_only_after_its_process_exits() {
        let root = temp("legacy-marker");
        let marker = root.join(".spark-packages.lock");
        std::fs::write(&marker, format!("pid={}\n", std::process::id())).unwrap();
        assert!(InstallGuard::acquire(&root).err().unwrap().contains("legacy marker"));
        std::fs::write(&marker, "").unwrap();
        assert!(InstallGuard::acquire(&root).is_err());
        let mut child = Command::new(std::env::current_exe().unwrap()).arg("--list").stdout(std::process::Stdio::null()).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        std::fs::write(&marker, format!("pid={pid}\n")).unwrap();
        std::fs::write(root.join(".spark-packages.marker-tmp"), "partial write").unwrap();
        drop(InstallGuard::acquire(&root).unwrap());
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_keeps_committed_data_and_ignores_partial_scratch_cleanup() {
        let root = temp("cleanup");
        let stage = create_stage(&root).unwrap();
        std::fs::write(stage.join("transaction.toml"), "format=1\nlock_existed=false\n").unwrap();
        let active = publish_stage(&root, &stage).unwrap();
        std::fs::write(active.join("committed"), "committed\n").unwrap();
        std::fs::write(root.join(LOCK), "new lock").unwrap();
        let unprepared = create_stage(&root).unwrap();
        let guard = InstallGuard::acquire(&root).unwrap();
        assert!(!active.exists() && !unprepared.exists());
        assert_eq!(std::fs::read_to_string(root.join(LOCK)).unwrap(), "new lock");
        drop(guard);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn interrupted_transaction_restores_packages_manifest_and_lock() {
        let root = temp("recover");
        game(&root);
        std::fs::create_dir_all(root.join("packages/kit")).unwrap();
        std::fs::write(root.join("packages/kit/init.luau"), "old").unwrap();
        std::fs::write(root.join(LOCK), "old lock").unwrap();
        let stage = create_stage(&root).unwrap();
        std::fs::create_dir_all(stage.join("backup/packages")).unwrap();
        std::fs::create_dir_all(stage.join("incoming/packages")).unwrap();
        std::fs::copy(root.join(LOCK), stage.join("original-lock")).unwrap();
        std::fs::write(
            stage.join("transaction.toml"),
            r#"format = 1
lock_existed = true
[[change]]
path = "packages/kit"
original = true
replace = true
[[change]]
path = "game.toml"
original = true
replace = true
"#,
        )
        .unwrap();
        let stage = publish_stage(&root, &stage).unwrap();
        std::fs::rename(root.join("packages/kit"), stage.join("backup/packages/kit")).unwrap();
        std::fs::create_dir(root.join("packages/kit")).unwrap();
        std::fs::write(root.join("packages/kit/init.luau"), "new").unwrap();
        std::fs::rename(root.join("game.toml"), stage.join("backup/game.toml")).unwrap();
        // A crash between the two manifest renames must not look like a project without dependencies.
        let registry = Some("missing-local-index");
        for error in [
            update(&root, None, registry).unwrap_err(),
            update(&root, Some("kit"), registry).unwrap_err(),
            search(&root, "kit", registry).unwrap_err(),
            add_named_with_registry(&root, "kit", registry).unwrap_err(),
        ] {
            assert!(error.contains("spark install --recover"), "{error}");
        }
        assert!(!root.join("game.toml").exists() && stage.join("backup/game.toml").exists());
        std::fs::write(root.join("game.toml"), "new manifest").unwrap();
        std::fs::write(root.join(LOCK), "new lock").unwrap();
        std::fs::write(root.join(".spark-packages.lock"), "pid=999999\nprotocol=2\n").unwrap();
        let guard = InstallGuard::acquire(&root).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("packages/kit/init.luau")).unwrap(), "old");
        assert!(std::fs::read_to_string(root.join("game.toml")).unwrap().contains("Test"));
        assert_eq!(std::fs::read_to_string(root.join(LOCK)).unwrap(), "old lock");
        assert!(!stage.exists());
        drop(guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incomplete_journal_preserves_unlisted_backups_before_any_rollback() {
        let root = temp("incomplete-journal");
        game(&root);
        let stage = create_stage(&root).unwrap();
        for name in ["alpha", "kit"] {
            package(&stage.join("backup/packages").join(name), name, "1.0.0", "old");
            package(&root.join(DIR).join(name), name, "2.0.0", "new");
        }
        std::fs::create_dir(stage.join("incoming/packages")).unwrap();
        std::fs::write(stage.join("original-lock"), "old lock").unwrap();
        std::fs::write(root.join(LOCK), "new lock").unwrap();
        let stage = publish_stage(&root, &stage).unwrap();
        let journal = stage.join("transaction.toml");
        let alpha = "[[change]]\npath = 'packages/alpha'\noriginal = true\nreplace = true\n";
        let kit = "[[change]]\npath = 'packages/kit'\noriginal = true\nreplace = true\n";
        let header = "format = 1\nlock_existed = true\n";
        for (count, reason) in [("change_count = 2\n", "incomplete transaction"), ("", "backup not listed")] {
            std::fs::write(&journal, format!("{header}{count}{alpha}")).unwrap();
            assert!(recover(&root).unwrap_err().contains(reason));
            assert_eq!(std::fs::read(stage.join("backup/packages/kit/init.luau")).unwrap(), b"old");
            assert_eq!(std::fs::read(root.join("packages/kit/init.luau")).unwrap(), b"new");
            assert_eq!(std::fs::read(root.join("packages/alpha/init.luau")).unwrap(), b"new");
            assert_eq!(std::fs::read(root.join(LOCK)).unwrap(), b"new lock");
        }
        // An intact older journal can resume even if rollback already moved one replacement back.
        std::fs::write(&journal, format!("{header}{alpha}{kit}")).unwrap();
        std::fs::rename(root.join("packages/kit"), stage.join("incoming/packages/kit")).unwrap();
        assert!(recover(&root).unwrap());
        assert_eq!(std::fs::read(root.join("packages/kit/init.luau")).unwrap(), b"old");
        assert_eq!(std::fs::read(root.join("packages/alpha/init.luau")).unwrap(), b"old");
        assert_eq!(std::fs::read(root.join(LOCK)).unwrap(), b"old lock");
        assert!(!recover(&root).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn killed_package_process_releases_lock_and_recovers() {
        const CHILD: &str = "SPARK_PACKAGE_RECOVERY_CHILD";
        if let Some(directory) = std::env::var_os(CHILD) {
            let root = PathBuf::from(directory);
            let _guard = InstallGuard::acquire(&root).unwrap();
            let stage = create_stage(&root).unwrap();
            let dep = Dependency { name: "kit".into(), source: Source::Path("kit-source".into()), version: None };
            let installed = install_into(&root, &stage.join("incoming/packages"), &dep, None).unwrap();
            // Pause the real commit after the new lock is published, before the committed marker.
            commit_changes(&root, &stage, [(Path::new("packages/kit"), true)], |active| {
                commit_lock(&root, active, &[installed])?;
                std::fs::write(root.join("ready"), "").map_err(|e| e.to_string())?;
                loop {
                    std::thread::park();
                }
            })
            .unwrap();
            unreachable!("the parent kills the process before commit");
        }
        let root = temp("kill-recovery");
        game(&root);
        let source = root.join("kit-source");
        package(&source, "kit", "1.0.0", "return 1\n");
        add(&root, "kit", Source::Path("kit-source".into())).unwrap();
        let old_lock = std::fs::read(root.join(LOCK)).unwrap();
        package(&source, "kit", "2.0.0", "return 2\n");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "packages::tests::killed_package_process_releases_lock_and_recovers"])
            .env(CHILD, &root)
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        while !root.join("ready").exists() && start.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let ready = root.join("ready").exists();
        let _ = child.kill();
        let _ = child.wait();
        assert!(ready, "child did not reach the interrupted transaction");
        assert_eq!(std::fs::read(root.join("packages/kit/init.luau")).unwrap(), b"return 2\n");
        assert_ne!(std::fs::read(root.join(LOCK)).unwrap(), old_lock);
        assert!(health(&root).unwrap_err().contains("spark install --recover"));
        std::fs::rename(&source, root.join("offline-source")).unwrap();
        assert!(recover(&root).unwrap());
        assert_eq!(std::fs::read(root.join("packages/kit/init.luau")).unwrap(), b"return 1\n");
        assert_eq!(std::fs::read(root.join(LOCK)).unwrap(), old_lock);
        assert_eq!(health(&root).unwrap()["kit"], Health::Ok);
        assert!(!recover(&root).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn locked_install_refuses_changed_path_content_without_mutating() {
        let root = temp("locked");
        let (g, p) = (root.join("game"), root.join("kit"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&p, "ui-kit", "1.2.0", "return 1");
        add(&g, "ui-kit", Source::Path("../kit".into())).unwrap();
        let lock = std::fs::read(g.join(LOCK)).unwrap();
        std::fs::write(p.join("init.luau"), "return 2").unwrap();
        assert!(install_locked(&g).unwrap_err().contains("content differs"));
        assert_eq!(std::fs::read(g.join(LOCK)).unwrap(), lock);
        assert_eq!(std::fs::read_to_string(g.join(DIR).join("ui-kit/init.luau")).unwrap(), "return 1");
        std::fs::write(p.join("init.luau"), "return 1").unwrap();
        std::fs::write(g.join(DIR).join("ui-kit/init.luau"), "return 3").unwrap();
        install_locked(&g).unwrap();
        assert_eq!(std::fs::read(g.join(LOCK)).unwrap(), lock);
        assert_eq!(health(&g).unwrap()["ui-kit"], Health::Ok);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn health_detects_dependency_source_changes() {
        let root = temp("source-change");
        let (g, p) = (root.join("game"), root.join("kit"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&p, "ui-kit", "1.2.0", "return {}");
        add(&g, "ui-kit", Source::Path("../kit".into())).unwrap();
        set_dependency(&g, "ui-kit", Some(&Source::Path("../other".into()))).unwrap();
        assert_eq!(health(&g).unwrap()["ui-kit"], Health::Changed);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unreadable_lock_is_not_treated_as_missing() {
        let root = temp("bad-lock");
        std::fs::write(root.join(LOCK), [0xff, 0xfe]).unwrap();
        assert!(read_lock(&root).unwrap_err().contains(LOCK));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn malformed_lock_and_unfinished_backup_block_mutation() {
        let root = temp("invalid-lock");
        game(&root);
        std::fs::write(root.join(LOCK), "format = 1\npackage = 1\n").unwrap();
        assert!(read_lock(&root).unwrap_err().contains("array of tables"));
        let entry = format!("[[package]]\nname = \"kit\"\nversion = \"1.0.0\"\nsource = \"path:kit\"\nhash = \"{}\"\n", "a".repeat(64));
        std::fs::write(root.join(LOCK), format!("format = 1\n{entry}{entry}")).unwrap();
        assert!(read_lock(&root).unwrap_err().contains("duplicate"));
        std::fs::create_dir_all(root.join(".spark-install-old/backup/packages/kit")).unwrap();
        assert!(install(&root).unwrap_err().contains("unfinished package transaction"));
        assert!(root.join(".spark-install-old/backup/packages/kit").is_dir());
        assert!(!root.join(".spark-packages.lock").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_install_does_not_replace_earlier_packages() {
        let root = temp("install-rollback");
        let (g, a, b) = (root.join("game"), root.join("first"), root.join("second"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&a, "first", "1.0.0", "return 1");
        package(&b, "second", "1.0.0", "return 2");
        add(&g, "first", Source::Path("../first".into())).unwrap();
        add(&g, "second", Source::Path("../second".into())).unwrap();
        let lock = std::fs::read(g.join(LOCK)).unwrap();
        std::fs::write(a.join("init.luau"), "return 3").unwrap();
        std::fs::remove_file(b.join("init.luau")).unwrap();
        assert!(install(&g).is_err());
        assert_eq!(std::fs::read_to_string(g.join(DIR).join("first/init.luau")).unwrap(), "return 1");
        assert_eq!(std::fs::read(g.join(LOCK)).unwrap(), lock);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_lock_write_rolls_back_add_remove_and_install() {
        let root = temp("lock-write");
        let (g, p, replacement) = (root.join("game"), root.join("kit"), root.join("replacement"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&p, "ui-kit", "1.0.0", "return 1");
        package(&replacement, "ui-kit", "2.0.0", "return 2");
        add(&g, "ui-kit", Source::Path("../kit".into())).unwrap();
        let manifest = std::fs::read(g.join(crate::manifest::FILE)).unwrap();
        let lock = std::fs::read(g.join(LOCK)).unwrap();
        std::fs::create_dir(g.join("packages/unused")).unwrap();
        std::fs::write(g.join("packages/unused/data"), "preserve").unwrap();
        let unrelated = g.join("spark.0.0.spark-tmp");
        std::fs::write(&unrelated, "keep").unwrap();
        FAIL_LOCK_WRITE.set(true);
        std::fs::write(p.join("init.luau"), "return 99").unwrap();

        let assert_previous = || {
            assert_eq!(std::fs::read(&unrelated).unwrap(), b"keep");
            assert!(!std::fs::read_dir(&g).unwrap().any(|entry| {
                let path = entry.unwrap().path();
                path != unrelated && path.extension().is_some_and(|ext| ext == "spark-tmp")
            }));
            assert_eq!(std::fs::read(g.join(crate::manifest::FILE)).unwrap(), manifest);
            assert_eq!(std::fs::read(g.join(LOCK)).unwrap(), lock);
            assert_eq!(std::fs::read_to_string(g.join("packages/ui-kit/init.luau")).unwrap(), "return 1");
        };
        assert!(install(&g).is_err());
        assert_previous();
        assert_eq!(std::fs::read_to_string(g.join("packages/unused/data")).unwrap(), "preserve");
        assert!(add(&g, "ui-kit", Source::Path("../replacement".into())).is_err());
        assert_previous();
        assert!(remove(&g, "ui-kit").is_err());
        assert_previous();
        FAIL_LOCK_WRITE.set(false);
        install(&g).unwrap();
        assert!(!g.join("packages/unused").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incompatible_package_is_not_vendored() {
        let root = temp("incompatible");
        let (g, p) = (root.join("game"), root.join("kit"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&p, "ui-kit", "1.2.0", "return {}");
        std::fs::write(p.join(PACKAGE_FILE), "name = \"ui-kit\"\nversion = \"1.2.0\"\nspark = \"999.0\"\n").unwrap();
        let err = add(&g, "ui-kit", Source::Path("../kit".into())).unwrap_err();
        assert!(err.contains("999.0") && err.contains("ui-kit"), "{err}");
        assert!(!g.join("packages/ui-kit").exists());
        assert!(declared(&g).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn add_install_and_remove_a_path_package() {
        let root = temp("path");
        let (g, p) = (root.join("game"), root.join("kit"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&p, "ui-kit", "1.2.0", "return { version = 1 }\n");
        let locked = add(&g, "ui-kit", Source::Path("..\\kit".into())).unwrap();
        assert_eq!(locked.version, "1.2.0");
        assert!(g.join("packages/ui-kit/src/util.luau").is_file());
        let toml = std::fs::read_to_string(g.join("game.toml")).unwrap();
        assert!(toml.starts_with("# my game\ntitle = \"Test\""), "other keys and comments stay: {toml}");
        assert_eq!(declared(&g).unwrap(), vec![Dependency { name: "ui-kit".into(), source: Source::Path("../kit".into()), version: None }]);
        // The manifest of the game still loads with the table in it.
        assert_eq!(crate::manifest::Manifest::load(&g).unwrap().title.as_deref(), Some("Test"));
        assert_eq!(health(&g).unwrap()["ui-kit"], Health::Ok);

        // A hand edit is found; install puts the package back.
        std::fs::write(g.join("packages/ui-kit/init.luau"), "return {}\n").unwrap();
        assert_eq!(health(&g).unwrap()["ui-kit"], Health::Changed);
        install(&g).unwrap();
        assert_eq!(health(&g).unwrap()["ui-kit"], Health::Ok);

        remove(&g, "ui-kit").unwrap();
        assert!(!g.join("packages/ui-kit").exists());
        assert!(declared(&g).unwrap().is_empty() && read_lock(&g).unwrap().is_empty());
        assert!(!std::fs::read_to_string(g.join("game.toml")).unwrap().contains("dependencies"));
        assert!(remove(&g, "ui-kit").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wrong_packages_are_refused_and_leave_nothing() {
        let root = temp("bad");
        let g = root.join("game");
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        // No package.toml.
        std::fs::create_dir_all(root.join("empty")).unwrap();
        assert!(add(&g, "empty", Source::Path("../empty".into())).unwrap_err().contains("package.toml"));
        // Name in package.toml differs from the dependency name.
        package(&root.join("kit"), "ui-kit", "1.0.0", "return {}\n");
        assert!(add(&g, "kit", Source::Path("../kit".into())).unwrap_err().contains("'ui-kit'"));
        // No init.luau.
        package(&root.join("noinit"), "noinit", "1.0.0", "");
        std::fs::remove_file(root.join("noinit/init.luau")).unwrap();
        assert!(add(&g, "noinit", Source::Path("../noinit".into())).unwrap_err().contains("init.luau"));
        assert!(add(&g, "Bad_Name", Source::Path("../kit".into())).is_err());
        assert!(!g.join("packages").join("kit").exists() && read_lock(&g).unwrap().is_empty() && declared(&g).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dependencies_table_is_checked() {
        let parse = |s: &str| dependencies_of(&s.parse::<toml::Table>().unwrap());
        assert!(parse("[dependencies]\na = { path = \"x\", git = \"y\" }").unwrap_err().contains("not both"));
        assert!(parse("[dependencies]\na = { pth = \"x\" }").unwrap_err().contains("unknown key 'pth'"));
        assert!(parse("[dependencies]\na = { path = \"x\", rev = \"v1\" }").unwrap_err().contains("git source"));
        assert!(parse("[dependencies]\na = { path = \"x\", version = \"^1\" }").unwrap_err().contains("version belongs"));
        assert!(parse("[dependencies]\na = { git = \"https://x/y.git\", version = \"^\" }").is_err());
        assert!(parse("[dependencies]\na = \"1.0\"").is_err());
        assert_eq!(
            parse("[dependencies]\na = { git = \"https://x/y.git\", rev = \"v1\" }").unwrap()[0].source,
            Source::Git { url: "https://x/y.git".into(), rev: Some("v1".into()) }
        );
        let registry = &parse("[dependencies]\na = { git = \"https://x/y.git\", rev = \"v1\", version = \"^1.2\" }").unwrap()[0];
        assert_eq!(registry.version.as_deref(), Some("^1.2"));
    }

    /// The hash does not depend on the order files are listed in or on dot-folders such as `.git`.
    #[test]
    fn tree_hash_is_stable() {
        let a = temp("hash-a");
        package(&a, "x", "1.0.0", "return 1\n");
        let h = tree_hash(&a).unwrap();
        std::fs::create_dir_all(a.join(".git")).unwrap();
        std::fs::write(a.join(".git/HEAD"), "ref").unwrap();
        assert_eq!(tree_hash(&a).unwrap(), h);
        std::fs::write(a.join("src/util.luau"), "return 2\n").unwrap();
        assert_ne!(tree_hash(&a).unwrap(), h);
        let _ = std::fs::remove_dir_all(&a);
    }

    /// A `game.toml` from an untrusted folder must not be able to run a command through `git clone` (PLAT-01).
    #[test]
    fn git_transport_helpers_are_refused_before_git_runs() {
        let marker = std::env::temp_dir().join(format!("spark-pwned-{}-{}", std::process::id(), unique()));
        let _ = std::fs::remove_file(&marker);
        let cmd = format!("ext::sh -c touch {}", marker.display());
        let err = check_git_url(&cmd).unwrap_err();
        assert!(err.contains("'ext'") && err.contains("https://") && err.contains("local folders"), "{err}");
        for bad in ["fd::3", "file:///etc/passwd", "ftp://host/x", "git://host/x", "-uhttps://x", "ssh://"] {
            let err = check_git_url(bad).unwrap_err();
            assert!(err.contains("allowed:"), "{bad}: {err}");
        }
        for good in [
            "https://github.com/a/b.git",
            "http://host/b.git",
            "ssh://git@host/b.git",
            "git@github.com:a/b.git",
            "./kit",
            "../kit",
            "/tmp/kit",
            "C:\\kit",
            "kit",
        ] {
            assert!(check_git_url(good).is_ok(), "{good}: {:?}", check_git_url(good));
        }
        // The same through `spark add`: git is never started and the manifest keeps its old text.
        let root = temp("git-scheme");
        let g = root.join("game");
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        let before = std::fs::read_to_string(g.join("game.toml")).unwrap();
        let err = add(&g, "kit", Source::Git { url: cmd.clone(), rev: None }).unwrap_err();
        assert!(err.contains("'ext'"), "{err}");
        assert!(!marker.exists(), "ext:: ran a command");
        assert_eq!(std::fs::read_to_string(g.join("game.toml")).unwrap(), before);
        assert!(read_lock(&g).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(&marker);
    }

    /// A git package from a local repository (no network): `install` gives back the locked commit even after the branch
    /// moved on. Skipped when `git` is not installed.
    #[test]
    fn git_packages_are_pinned_by_the_lock() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("skipping: no git");
            return;
        }
        let root = temp("git");
        let (g, repo) = (root.join("game"), root.join("repo"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        package(&repo, "dialogue", "1.0.0", "return { v = 1 }\n");
        let run = |args: &[&str]| git(args, Some(&repo)).unwrap();
        run(&["init", "--quiet"]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "add", "."]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "one"]);
        let url = repo.to_string_lossy().into_owned();
        let first = add(&g, "dialogue", Source::Git { url: url.clone(), rev: None }).unwrap();
        assert!(first.commit.as_deref().is_some_and(|c| c.len() == 40));
        std::fs::write(repo.join("init.luau"), "return { v = 2 }\n").unwrap();
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-am", "two"]);
        let again = install(&g).unwrap();
        assert_eq!(again[0].commit, first.commit, "install keeps the locked commit");
        assert_eq!(std::fs::read_to_string(g.join("packages/dialogue/init.luau")).unwrap(), "return { v = 1 }\n");
        assert!(!g.join("packages/dialogue/.git").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn have_git() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    /// A package in its own local git repository: the `git`, `rev` and `sha256` of an index version entry.
    fn published_repo(dir: &Path, name: &str, version: &str, body: &str) -> (String, String, String) {
        package(dir, name, version, body);
        let run = |args: &[&str]| git(args, Some(dir)).unwrap();
        run(&["init", "--quiet"]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "add", "."]);
        run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", version]);
        let rev = run(&["rev-parse", "HEAD"]);
        let sha = tree_hash(dir).unwrap();
        (dir.to_string_lossy().replace('\\', "/"), rev, sha)
    }

    fn version_toml(version: &str, git_url: &str, rev: &str, sha: &str, spark: &str) -> String {
        let q = |s: &str| toml_edit::Value::from(s).to_string();
        format!(
            "[[package.versions]]\nversion = {}\ngit = {}\nrev = {}\nsha256 = {}\nspark = {}\n",
            q(version),
            q(git_url),
            q(rev),
            q(sha),
            q(spark)
        )
    }

    fn write_registry(game: &Path, index: &Path) {
        let value = toml_edit::Value::from(index.to_string_lossy().replace('\\', "/")).to_string();
        let mut text = std::fs::read_to_string(game.join(crate::manifest::FILE)).unwrap();
        text.push_str(&format!("registry = {value}\n"));
        std::fs::write(game.join(crate::manifest::FILE), text).unwrap();
        std::fs::create_dir_all(index).unwrap();
    }

    #[test]
    fn registry_add_update_and_remove() {
        if !have_git() {
            eprintln!("skipping: no git");
            return;
        }
        let root = temp("registry");
        let (g, index) = (root.join("game"), root.join("index"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        write_registry(&g, &index);
        let v1 = published_repo(&root.join("kit-1.0"), "kit", "1.0.0", "return { v = 1 }\n");
        let v11 = published_repo(&root.join("kit-1.1"), "kit", "1.1.0", "return { v = 11 }\n");
        let entry = |version: &str, repo: &(String, String, String)| version_toml(version, &repo.0, &repo.1, &repo.2, ">=1.0, <2.0");
        let index_text = |extra: &str| {
            format!(
                "format = 1\n[[package]]\nname = \"kit\"\ndescription = \"Shared widgets\"\n{}{}{extra}",
                entry("1.0.0", &v1),
                entry("1.1.0", &v11)
            )
        };
        std::fs::write(index.join(crate::registry::INDEX_FILE), index_text("")).unwrap();

        let added = add_named(&g, "kit@^1.0").unwrap();
        assert_eq!(added.version, "1.1.0");
        assert_eq!(std::fs::read_to_string(g.join("packages/kit/init.luau")).unwrap(), "return { v = 11 }\n");
        let dependencies = declared(&g).unwrap();
        assert_eq!(dependencies[0].version.as_deref(), Some("^1.0"));
        assert_eq!(dependencies[0].source, Source::Git { url: v11.0.clone(), rev: Some(v11.1.clone()) });
        assert_eq!(health(&g).unwrap()["kit"], Health::Ok);

        let v12 = published_repo(&root.join("kit-1.2"), "kit", "1.2.0", "return { v = 12 }\n");
        std::fs::write(index.join(crate::registry::INDEX_FILE), index_text(&entry("1.2.0", &v12))).unwrap();
        let updated = update(&g, Some("kit"), None).unwrap();
        assert_eq!(updated[0].version, "1.2.0");
        assert_eq!(std::fs::read_to_string(g.join("packages/kit/init.luau")).unwrap(), "return { v = 12 }\n");
        assert_eq!(health(&g).unwrap()["kit"], Health::Ok);

        remove(&g, "kit").unwrap();
        assert!(!g.join("packages/kit").exists() && declared(&g).unwrap().is_empty() && read_lock(&g).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn registry_refuses_a_version_conflict_and_an_incompatible_engine() {
        if !have_git() {
            eprintln!("skipping: no git");
            return;
        }
        let root = temp("registry-refuse");
        let (g, index) = (root.join("game"), root.join("index"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        write_registry(&g, &index);
        let old = published_repo(&root.join("kit-1.0"), "kit", "1.0.0", "return 1\n");
        let future = published_repo(&root.join("future-2.0"), "future", "2.0.0", "return 2\n");
        let text = format!(
            "[[package]]\nname = \"kit\"\ndescription = \"K\"\n{}\n[[package]]\nname = \"future\"\n{}\n",
            version_toml("1.0.0", &old.0, &old.1, &old.2, ">=1.0, <2.0"),
            version_toml("2.0.0", &future.0, &future.1, &future.2, ">=2.0")
        );
        std::fs::write(index.join(crate::registry::INDEX_FILE), text).unwrap();

        let conflict = add_named(&g, "kit@^3.0").unwrap_err();
        assert!(conflict.contains("no version matches"), "{conflict}");
        let engine = add_named(&g, "future").unwrap_err();
        assert!(engine.contains("supports this Spark") && engine.contains("2.0.0"), "{engine}");
        assert!(declared(&g).unwrap().is_empty() && read_lock(&g).unwrap().is_empty());
        assert!(!g.join("packages/kit").exists() && !g.join("packages/future").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cached_index_keeps_search_and_add_working_offline() {
        if !have_git() {
            eprintln!("skipping: no git");
            return;
        }
        let root = temp("registry-offline");
        let (g, index) = (root.join("game"), root.join("index"));
        std::fs::create_dir_all(&g).unwrap();
        game(&g);
        write_registry(&g, &index);
        let kit = published_repo(&root.join("kit-1.0"), "kit", "1.0.0", "return 1\n");
        let ui = published_repo(&root.join("ui-1.0"), "ui", "1.0.0", "return 2\n");
        let text = format!(
            "[[package]]\nname = \"kit\"\ndescription = \"K\"\n{}\n[[package]]\nname = \"ui\"\ndescription = \"U\"\n{}\n",
            version_toml("1.0.0", &kit.0, &kit.1, &kit.2, ">=1.0"),
            version_toml("1.0.0", &ui.0, &ui.1, &ui.2, ">=1.0")
        );
        std::fs::write(index.join(crate::registry::INDEX_FILE), text).unwrap();
        add_named(&g, "kit").unwrap();

        // The index source is gone; the cached copy still answers search and resolves the second package.
        std::fs::rename(&index, root.join("index-offline")).unwrap();
        let hits = search(&g, "ui", None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "ui");
        let added = add_named(&g, "ui").unwrap();
        assert_eq!(added.version, "1.0.0");
        assert!(health(&g).unwrap()["ui"] == Health::Ok);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn publish_index_entry_reports_the_tree_hash() {
        let root = temp("publish-entry");
        package(&root, "kit", "1.0.0", "return 1\n");
        let (version, package) =
            crate::registry::index_entry(&root, Some("https://host/kit.git"), Some("v1.0.0"), Some(">=1.0, <2.0")).unwrap();
        assert_eq!(version.version, "1.0.0");
        assert_eq!(version.sha256, tree_hash(&root).unwrap());
        assert_eq!(package.name, "kit");
        let text = crate::registry::index_entry_toml(&package);
        assert!(text.contains("[[package.versions]]") && text.contains(&version.sha256), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

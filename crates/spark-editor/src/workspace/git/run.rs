//! Git as a child process. Everything here runs on a worker thread and returns plain data.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use engine::SceneFile;
use spark_scene::merge::{Change, Merged, Side, diff, merge};

/// Longest text a panel shows, and its longest list.
const TEXT: usize = 400_000;
const COMMITS: &str = "200";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New,
    Changed,
    Deleted,
    Renamed,
    /// Both sides of a merge changed it.
    Conflict,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// From the root of the repository, with `/`.
    pub path: String,
    /// Where a renamed file was.
    pub from: Option<String>,
    pub kind: Kind,
    /// Git already holds it for the next commit.
    pub staged: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub root: PathBuf,
    /// The folder of the project in it, with a `/` at the end; empty when it is the root itself.
    pub prefix: String,
    /// Empty when no branch is checked out.
    pub branch: String,
    pub upstream: String,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<Entry>,
    /// A merge waits for its commit; the message Git prepared.
    pub merging: Option<String>,
    pub branches: Vec<String>,
    /// Branches that are only on the server, as `origin/name`.
    pub remote_branches: Vec<String>,
    pub has_remote: bool,
    /// Nobody has told Git who is working here.
    pub anonymous: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub date: String,
    pub text: String,
}

/// The three versions of a file with a conflict; `None` = it is not there.
#[derive(Clone, Debug, Default)]
pub struct Stages {
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

impl Stages {
    /// The scenes behind the texts: a conflict that is decided node by node.
    pub fn scenes(&self) -> Option<[SceneFile; 3]> {
        let read = |text: &Option<String>| spark_scene::parse(text.as_deref()?).ok().map(|l| l.file);
        let (ours, theirs) = (read(&self.ours)?, read(&self.theirs)?);
        let base = if self.base.is_some() { read(&self.base)? } else { SceneFile::new(ours.kind) };
        (ours.kind == theirs.kind).then_some([base, ours, theirs])
    }
}

/// What the right side of the panel shows.
#[derive(Clone, Debug)]
pub enum Detail {
    /// Lines of `git diff`.
    Text(String),
    Scene(Vec<Change>),
    /// Sizes before and after.
    Binary(Option<u64>, Option<u64>),
    Conflict(Stages),
    /// Files of a commit.
    Files(Vec<Entry>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Refresh,
    Init,
    /// A file now, or in a commit.
    Show {
        path: String,
        commit: Option<String>,
    },
    History,
    Commit {
        files: Vec<Entry>,
        message: String,
        merging: bool,
    },
    Fetch,
    Pull,
    Push,
    Switch(String),
    Create(String),
    Merge(String),
    Abort,
    Discard(Entry),
    /// A whole file of one side.
    Take {
        path: String,
        side: Side,
    },
    /// The decided scene.
    Resolve {
        path: String,
        choices: HashMap<String, Side>,
    },
    /// The file is settled as it is on the disk.
    Settled(String),
    Identity {
        name: String,
        email: String,
    },
    Remote(String),
}

impl Task {
    /// Writes files of the project, or reads them for a commit: open documents have to be saved.
    pub fn needs_saved(&self) -> bool {
        !matches!(
            self,
            Task::Refresh
                | Task::Init
                | Task::Show { .. }
                | Task::History
                | Task::Fetch
                | Task::Push
                | Task::Identity { .. }
                | Task::Remote(_)
        )
    }

    /// The person waits for it: worth a word when it is done.
    pub fn spoken(&self) -> bool {
        !matches!(self, Task::Refresh | Task::Show { .. } | Task::History)
    }
}

/// What a task brought.
pub struct Answer {
    pub task: Task,
    /// The words of Git when it went wrong.
    pub result: Result<(), String>,
    /// `None` = the task cannot change it, `Some(None)` = the folder is in no repository.
    pub status: Option<Option<Status>>,
    pub detail: Option<Detail>,
    pub commits: Option<Vec<Commit>>,
}

pub struct Git {
    pub folder: PathBuf,
}

impl Git {
    fn command(&self, dir: &Path) -> Command {
        let mut cmd = Command::new("git");
        cmd.args(["--literal-pathspecs", "-c", "core.quotepath=off", "-c", "color.ui=false"]);
        // The editor merges scenes itself: a `spark` found on the PATH may be too old for it.
        if let Ok(editor) = std::env::current_exe() {
            let driver = spark_scene::merge::git_driver(&editor, &format!("{} %O %A %B", crate::MERGE_FLAG));
            cmd.arg("-c").arg(format!("merge.spark.driver={driver}"));
        }
        // No question may wait for an answer nobody can give, and messages are matched in English.
        cmd.current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C").env("GIT_EDITOR", "true");
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd
    }

    fn bytes(&self, dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        let out = self.command(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        let (error, text) = (String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
        if error.contains("would be overwritten by") {
            // The most common refusal, in words that say what to do.
            let files: Vec<&str> = error.lines().filter(|l| l.starts_with('\t')).map(str::trim).collect();
            return Err(crate::i18n::tf("git.overwritten", &[("files", &files.join(", "))]));
        }
        let words = format!("{}\n{}", error.trim(), text.trim());
        Err(words.trim().to_string())
    }

    fn text(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        self.bytes(dir, args).map(|b| String::from_utf8_lossy(&b).trim_end().to_string())
    }

    pub fn work(&self, task: Task) -> Answer {
        let mut answer = Answer { task, result: Ok(()), status: None, detail: None, commits: None };
        let root = self.text(&self.folder, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from);
        let Some(root) = root else {
            answer.status = Some(None);
            if answer.task == Task::Init {
                answer.result = self.text(&self.folder, &["init", "--quiet"]).map(|_| ());
                answer.status =
                    Some(self.text(&self.folder, &["rev-parse", "--show-toplevel"]).ok().and_then(|r| self.status(Path::new(&r)).ok()));
            }
            return answer;
        };
        match answer.task.clone() {
            Task::Show { path, commit } => match self.show(&root, &path, commit.as_deref()) {
                Ok(detail) => answer.detail = Some(detail),
                Err(e) => answer.result = Err(e),
            },
            Task::History => match self.history(&root) {
                Ok(commits) => answer.commits = Some(commits),
                Err(e) => answer.result = Err(e),
            },
            task => answer.result = self.act(&root, task),
        }
        if !answer.task.spoken() && answer.task != Task::Refresh {
            return answer;
        }
        match self.status(&root) {
            Ok(status) => answer.status = Some(Some(status)),
            Err(e) => answer.result = answer.result.and(Err(e)),
        }
        answer
    }

    fn act(&self, root: &Path, task: Task) -> Result<(), String> {
        let run = |args: &[&str]| self.text(root, args).map(|_| ());
        match task {
            Task::Refresh | Task::Init | Task::Show { .. } | Task::History => Ok(()),
            Task::Commit { files, message, merging } => self.commit(root, &files, &message, merging),
            Task::Fetch => run(&["fetch", "--all", "--prune", "--quiet"]),
            Task::Pull => {
                self.attributes(root)?;
                run(&["pull", "--no-rebase", "--no-edit", "--quiet"])
            }
            Task::Push => {
                if self.text(root, &["rev-parse", "--abbrev-ref", "@{upstream}"]).is_ok() {
                    return run(&["push", "--quiet"]);
                }
                let remotes = self.text(root, &["remote"])?;
                let remote = remotes.lines().find(|r| *r == "origin").or(remotes.lines().next()).ok_or("no remote")?;
                run(&["push", "--quiet", "--set-upstream", remote, "HEAD"])
            }
            // `origin/name` makes a local branch that follows it.
            Task::Switch(name) => match name.split_once('/') {
                Some((_, local)) if self.text(root, &["show-ref", "--verify", &format!("refs/remotes/{name}")]).is_ok() => {
                    run(&["switch", "--quiet", "--create", local, "--track", &name])
                }
                _ => run(&["switch", "--quiet", &name]),
            },
            Task::Create(name) => run(&["switch", "--quiet", "--create", &name]),
            Task::Merge(name) => {
                self.attributes(root)?;
                run(&["merge", "--no-edit", "--quiet", &name])
            }
            Task::Abort => run(&["merge", "--abort"]),
            Task::Discard(entry) => self.discard(root, &entry),
            Task::Take { path, side } => {
                let (flag, stage) = if side == Side::Ours { ("--ours", ":2:") } else { ("--theirs", ":3:") };
                // The side may have deleted the file.
                if self.bytes(root, &["cat-file", "-e", &format!("{stage}{path}")]).is_err() {
                    return run(&["rm", "--quiet", "--force", "--", &path]);
                }
                run(&["checkout", "--quiet", flag, "--", &path])?;
                run(&["add", "--", &path])
            }
            Task::Resolve { path, choices } => {
                let merged = joined(&self.stages(root, &path), &choices).ok_or("the scene cannot be read")?;
                let text = spark_scene::to_string(&merged.file).map_err(|e| e.to_string())?;
                let file = root.join(&path);
                std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
                run(&["add", "--", &path])
            }
            Task::Settled(path) if root.join(&path).exists() => {
                let text = std::fs::read(root.join(&path)).map_err(|e| e.to_string())?;
                if text.split(|b| *b == b'\n').any(|l| l.starts_with(b"<<<<<<< ") || l.starts_with(b">>>>>>> ")) {
                    return Err(crate::i18n::tf("git.marks_left", &[("file", &path)]));
                }
                run(&["add", "--", &path])
            }
            Task::Settled(path) => run(&["rm", "--quiet", "--cached", "--", &path]),
            Task::Identity { name, email } => {
                run(&["config", "user.name", &name])?;
                run(&["config", "user.email", &email])
            }
            Task::Remote(url) => run(&["remote", "add", "origin", &url]),
        }
    }

    /// Makes Git ask Spark for scenes, in this copy only, unless the project says so itself.
    fn attributes(&self, root: &Path) -> Result<(), String> {
        let known = self.text(root, &["check-attr", "merge", "--", "x.scene", "x.prefab"])?;
        if !known.contains("unspecified") {
            return Ok(());
        }
        let path = root.join(self.text(root, &["rev-parse", "--git-path", "info/attributes"])?);
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("*.scene merge=spark\n*.prefab merge=spark\n");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn commit(&self, root: &Path, files: &[Entry], message: &str, merging: bool) -> Result<(), String> {
        let paths: Vec<&str> = files.iter().flat_map(|f| [Some(f.path.as_str()), f.from.as_deref()]).flatten().collect();
        // The command line has an end; a list of a thousand textures does not fit.
        // `add` refuses a deleted file whose deletion was already staged elsewhere.
        let (there, gone): (Vec<&str>, Vec<&str>) = paths.iter().partition(|p| root.join(p).exists());
        for (list, words) in [(there, &["add", "--"][..]), (gone, &["rm", "--quiet", "--cached", "--ignore-unmatch", "--"][..])] {
            for some in list.chunks(100) {
                self.text(root, &[words, some].concat())?;
            }
        }
        if merging {
            return self.text(root, &["commit", "--quiet", "-m", message]).map(|_| ());
        }
        let list = std::env::temp_dir().join(format!("spark-commit-{}", std::process::id()));
        std::fs::write(&list, paths.join("\0")).map_err(|e| format!("{}: {e}", list.display()))?;
        let from = format!("--pathspec-from-file={}", list.display());
        // Only what was chosen, even when more was staged outside of the editor.
        let done = self.text(root, &["commit", "--quiet", "--only", "-m", message, "--pathspec-file-nul", &from]);
        if let Err(e) = std::fs::remove_file(&list) {
            log::warn!("cannot remove {}: {e}", list.display());
        }
        done.map(|_| ())
    }

    fn discard(&self, root: &Path, entry: &Entry) -> Result<(), String> {
        let known = |path: &str| self.bytes(root, &["cat-file", "-e", &format!("HEAD:{path}")]).is_ok();
        for path in [Some(&entry.path), entry.from.as_ref()].into_iter().flatten() {
            if known(path) {
                self.text(root, &["restore", "--source=HEAD", "--staged", "--worktree", "--", path])?;
                continue;
            }
            self.text(root, &["rm", "--quiet", "--cached", "--ignore-unmatch", "--", path])?;
            // A new file has no older version to come back from: it goes to the recycle bin.
            let file = root.join(path);
            if file.exists() {
                trash::delete(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            }
        }
        Ok(())
    }

    fn stages(&self, root: &Path, path: &str) -> Stages {
        let stage = |n: u8| self.bytes(root, &["show", &format!(":{n}:{path}")]).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
        Stages { base: stage(1), ours: stage(2), theirs: stage(3) }
    }

    fn show(&self, root: &Path, path: &str, commit: Option<&str>) -> Result<Detail, String> {
        if path.is_empty() {
            let list = self.bytes(root, &["show", "--name-status", "--first-parent", "-z", "--format=", commit.unwrap_or("HEAD")])?;
            return Ok(Detail::Files(names(&String::from_utf8_lossy(&list))));
        }
        if commit.is_none() && !self.text(root, &["ls-files", "--unmerged", "--", path])?.is_empty() {
            return Ok(Detail::Conflict(self.stages(root, path)));
        }
        let at = |name: String| self.bytes(root, &["show", &name]).ok();
        let (before, after) = match commit {
            Some(hash) => (at(format!("{hash}^:{path}")), at(format!("{hash}:{path}"))),
            None => (at(format!("HEAD:{path}")), std::fs::read(root.join(path)).ok()),
        };
        let binary = |b: &Option<Vec<u8>>| b.as_ref().is_some_and(|b| b.iter().take(8000).any(|b| *b == 0));
        if binary(&before) || binary(&after) {
            let size = |b: &Option<Vec<u8>>| b.as_ref().map(|b| b.len() as u64);
            return Ok(Detail::Binary(size(&before), size(&after)));
        }
        let text = |b: &Option<Vec<u8>>| b.as_ref().map(|b| String::from_utf8_lossy(b).into_owned());
        let (before, after) = (text(&before), text(&after));
        if let (Some(b), Some(a)) = (&before, &after)
            && scene(path)
            && let (Ok(b), Ok(a)) = (spark_scene::parse(b), spark_scene::parse(a))
        {
            return Ok(Detail::Scene(diff(&b.file, &a.file)));
        }
        let mut lines = match (before, after) {
            (None, Some(text)) => text.lines().map(|l| format!("+{l}\n")).collect(),
            (Some(text), None) => text.lines().map(|l| format!("-{l}\n")).collect(),
            _ => {
                let versions = commit.map_or(vec!["HEAD".to_string()], |c| vec![format!("{c}^"), c.to_string()]);
                let mut args = vec!["diff", "--no-ext-diff", "--no-textconv"];
                args.extend(versions.iter().map(String::as_str));
                args.extend(["--", path]);
                let all = String::from_utf8_lossy(&self.bytes(root, &args)?).into_owned();
                // Without the head: names and hashes the panel shows itself.
                all.find("\n@@").map_or(all.clone(), |i| all[i + 1..].to_string())
            }
        };
        if lines.len() > TEXT {
            lines.truncate(lines.floor_char_boundary(TEXT));
        }
        Ok(Detail::Text(lines))
    }

    fn history(&self, root: &Path) -> Result<Vec<Commit>, String> {
        if self.text(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
            return Ok(Vec::new());
        }
        let format = "--pretty=format:%H%x1f%h%x1f%an%x1f%ad%x1f%s";
        let text = self.text(root, &["log", "-n", COMMITS, "--date=format-local:%Y-%m-%d %H:%M", format])?;
        let commit = |line: &str| {
            let mut p = line.split('\x1f').map(str::to_owned);
            Some(Commit { hash: p.next()?, short: p.next()?, author: p.next()?, date: p.next()?, text: p.next()? })
        };
        Ok(text.lines().filter_map(commit).collect())
    }

    fn status(&self, root: &Path) -> Result<Status, String> {
        let mut cmd = self.command(root);
        // Looking must not get in the way of a Git that works.
        cmd.env("GIT_OPTIONAL_LOCKS", "0").args(["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"]);
        let out = cmd.output().map_err(|e| format!("git: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        let mut status = read_status(&String::from_utf8_lossy(&out.stdout));
        status.root = root.to_owned();
        status.prefix = self.text(&self.folder, &["rev-parse", "--show-prefix"])?;
        if self.text(root, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"]).is_ok() {
            let file = self.text(root, &["rev-parse", "--git-path", "MERGE_MSG"])?;
            let text = std::fs::read_to_string(root.join(file)).unwrap_or_default();
            status.merging = Some(text.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n").trim().to_string());
        }
        let refs = self.text(root, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"])?;
        status.branches = refs.lines().filter_map(|r| r.strip_prefix("refs/heads/")).map(str::to_owned).collect();
        let remote = refs.lines().filter_map(|r| r.strip_prefix("refs/remotes/")).filter(|r| !r.ends_with("/HEAD"));
        let local = |r: &&str| r.split_once('/').is_some_and(|(_, name)| status.branches.iter().any(|b| b == name));
        status.remote_branches = remote.filter(|r| !local(r)).map(str::to_owned).collect();
        status.has_remote = !self.text(root, &["remote"])?.is_empty();
        status.anonymous = self.text(root, &["config", "user.email"]).map_or(true, |e| e.is_empty());
        Ok(status)
    }
}

pub fn scene(path: &str) -> bool {
    crate::scene::document::is_scene_file(Path::new(path))
}

/// The merged scene with the choices made so far.
pub fn joined(stages: &Stages, choices: &HashMap<String, Side>) -> Option<Merged> {
    let [base, ours, theirs] = stages.scenes()?;
    Some(merge(&base, &ours, &theirs, choices, Side::Ours))
}

fn read_status(text: &str) -> Status {
    let mut s = Status::default();
    let mut parts = text.split('\0');
    while let Some(line) = parts.next() {
        let rest = |n: usize| line.splitn(n + 1, ' ').nth(n).unwrap_or_default().to_string();
        match line.split(' ').next() {
            Some("#") => {
                let value = rest(2);
                match line.split(' ').nth(1) {
                    Some("branch.head") if value != "(detached)" => s.branch = value,
                    Some("branch.upstream") => s.upstream = value,
                    Some("branch.ab") => {
                        let mut n = value.split(' ').map(|n| n.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                        (s.ahead, s.behind) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
                    }
                    _ => {}
                }
            }
            Some("1") => {
                let state = line.split(' ').nth(1).unwrap_or("..");
                let kind = match (state.contains('D'), state.contains('A')) {
                    (true, _) => Kind::Deleted,
                    (_, true) => Kind::New,
                    _ => Kind::Changed,
                };
                s.files.push(Entry { path: rest(8), from: None, kind, staged: !state.starts_with('.') });
            }
            Some("2") => s.files.push(Entry { path: rest(9), from: parts.next().map(str::to_owned), kind: Kind::Renamed, staged: true }),
            Some("u") => s.files.push(Entry { path: rest(10), from: None, kind: Kind::Conflict, staged: true }),
            Some("?") => s.files.push(Entry { path: rest(1), from: None, kind: Kind::New, staged: false }),
            _ => {}
        }
    }
    s.files.sort_by(|a, b| (a.kind != Kind::Conflict, &a.path).cmp(&(b.kind != Kind::Conflict, &b.path)));
    s
}

/// The answer of `--name-status -z`.
fn names(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut parts = text.split('\0').filter(|p| !p.is_empty());
    while let (Some(state), Some(path)) = (parts.next(), parts.next()) {
        let kind = match state.trim_start().chars().next() {
            Some('A') => Kind::New,
            Some('D') => Kind::Deleted,
            Some('R' | 'C') => Kind::Renamed,
            _ => Kind::Changed,
        };
        // Only a renamed file has a second name.
        let (path, from) = match if kind == Kind::Renamed { parts.next() } else { None } {
            Some(to) => (to.to_owned(), Some(path.to_owned())),
            None => (path.to_owned(), None),
        };
        out.push(Entry { path, from, kind, staged: true });
    }
    out
}

//! `spark pack <folder> [--out FILE]`: a mod or an add-on as one `.sparkmod` file.

use std::path::{Path, PathBuf};

use engine::mods;
use engine::vfs::PackWriter;

use crate::util;

pub const USAGE: &str = "usage: spark pack path/to/mod [--out FILE.sparkmod] [--json]";

pub fn run(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let json = util::take_flag(&mut args, "--json");
    let usage = |why: &str| {
        if json {
            util::print_json(&util::json_error("pack", why));
        } else {
            eprintln!("spark pack: {why}\n{USAGE}");
        }
        util::EXIT_USAGE
    };
    let out = match util::take_value(&mut args, "--out") {
        Ok(out) => out.map(PathBuf::from),
        Err(e) => return usage(&e),
    };
    let dir = match args.as_slice() {
        [] => return usage("pass the folder of a mod"),
        [flag, ..] if flag.starts_with("--") => return usage(&format!("unknown option '{flag}'")),
        [dir] => dir,
        [_, more, ..] => return usage(&format!("unexpected argument '{more}'")),
    };
    match pack(Path::new(dir), out) {
        Ok((m, path, files, bytes)) => {
            if json {
                let report =
                    serde_json::json!({ "ok": true, "id": m.id, "version": m.version, "path": path, "files": files, "bytes": bytes });
                println!("{report}");
            } else {
                println!("packed {} ({files} files, {} KiB)", path.display(), bytes.div_ceil(1024));
            }
            util::EXIT_OK
        }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({ "ok": false, "error": e }));
            } else {
                eprintln!("spark pack: {e}");
            }
            util::EXIT_FAILED
        }
    }
}

fn pack(dir: &Path, out: Option<PathBuf>) -> Result<(mods::Mod, PathBuf, u32, u64), String> {
    let manifest = dir.join(mods::MANIFEST);
    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("cannot read '{}': {e}", manifest.display()))?;
    let m = mods::parse(&text).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let out = out.unwrap_or_else(|| PathBuf::from(format!("{}.{}", m.id, mods::EXTENSION)));
    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    let mut pack = PackWriter::new();
    for (name, path) in files {
        let same = path.canonicalize().ok().zip(out.canonicalize().ok()).is_some_and(|(a, b)| a == b);
        if !same {
            pack.add(&name, &std::fs::read(&path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?)?;
        }
    }
    let count = pack.count();
    let bytes = pack.finish(&[]);
    std::fs::write(&out, &bytes).map_err(|e| format!("cannot write '{}': {e}", out.display()))?;
    Ok((m, out, count, bytes.len() as u64))
}

/// Links and hidden files stay out, as in a build.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read '{}': {e}", dir.display()))?;
    let mut paths: Vec<_> = entries.flatten().collect();
    paths.sort_by_key(std::fs::DirEntry::path);
    for entry in paths {
        let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
        if entry.file_name().to_string_lossy().starts_with('.') || kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            collect(root, &path, out)?;
        } else if kind.is_file() {
            let name = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            out.push((name, path));
        }
    }
    Ok(())
}

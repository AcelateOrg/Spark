//! Offline diffuse lighting from the exact GPU-free scene validated by `spark check`.
use std::path::{Path, PathBuf};

use engine::{
    file_tx::{self, Revision},
    gi_bake::GiBake,
    vfs,
};
use serde_json::json;

use crate::util::{EXIT_FAILED, EXIT_OK, EXIT_USAGE, json_error, print_json, take_flag, take_value};

fn options(mut args: Vec<String>) -> Result<(PathBuf, String, u32), String> {
    let output = take_value(&mut args, "--out")?.ok_or("missing --out assets/name.sparkgi")?;
    let name = GiBake::asset_name(&output)?;
    let frames = take_value(&mut args, "--frames")?
        .map_or(Ok(0), |value| value.parse::<u32>())
        .map_err(|_| "--frames expects a whole number from 0 to 36000")?;
    if frames > 36_000 || args.len() != 1 || args[0].starts_with('-') {
        return Err("usage: spark bake-gi path/to/game --out assets/name.sparkgi [--frames 0..36000] [--json]".into());
    }
    let dir = Path::new(&args[0]).canonicalize().map_err(|e| format!("game directory: {e}"))?;
    if !dir.join("main.luau").is_file() {
        return Err("expected a game directory containing main.luau".into());
    }
    Ok((dir, name, frames))
}

fn export(dir: &Path, name: &str, frames: u32) -> Result<GiBake, String> {
    // Capture the destination revision before running any game code. Never replace a foreign
    // file, a changed cache, or data redirected through a link. The game has no write binding.
    let before = GiBake::load(dir, name)?.map(|old| Revision::of(old.bytes()));
    let (world, scripts) = crate::check::checked_world(dir, frames)?;
    let bake = engine::render::bake_gi(&world, name)?;
    scripts.verify_project(dir)?;
    let path = vfs::cache_path(dir, name)?;
    file_tx::save(&path, before, bake.bytes()).map_err(|e| e.to_string())?;
    Ok(bake)
}

pub fn run(mut args: Vec<String>) -> i32 {
    let structured = take_flag(&mut args, "--json");
    let (dir, name, frames) = match options(args) {
        Ok(options) => options,
        Err(e) => {
            if structured {
                print_json(&json_error("bake-gi", &e));
            } else {
                eprintln!("spark bake-gi: {e}");
            }
            return EXIT_USAGE;
        }
    };
    match export(&dir, &name, frames) {
        Ok(bake) => {
            if structured {
                print_json(&json!({
                    "command": "bake-gi", "ok": true, "exit_code": EXIT_OK, "out": bake.name(), "frames": frames,
                    "volumes": bake.volume_count(), "probes": bake.probe_count(), "bytes": bake.bytes().len(),
                }));
            } else {
                println!(
                    "spark bake-gi: {name} ({} volumes, {} probes, {} bytes)",
                    bake.volume_count(),
                    bake.probe_count(),
                    bake.bytes().len()
                );
            }
            EXIT_OK
        }
        Err(e) => {
            if structured {
                let mut error = json_error("bake-gi", &e);
                error["exit_code"] = json!(EXIT_FAILED);
                print_json(&error);
            } else {
                eprintln!("spark bake-gi: {e}");
            }
            EXIT_FAILED
        }
    }
}

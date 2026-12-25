//! `spark bake-light`: rays through the finished scene, saved as pictures for `graphics.lightmap`.
use std::path::{Path, PathBuf};
use std::time::Instant;

use engine::{
    file_tx::{self, Revision},
    lightmap::{self, BakeOptions, BakeReport, asset_name},
    vfs,
};
use serde_json::json;

use crate::util::{EXIT_FAILED, EXIT_OK, EXIT_USAGE, json_error, print_json, take_flag, take_value};

const USAGE: &str = "usage: spark bake-light path/to/game --out assets/name.sparklight [--texels 5] [--rays 256] [--bounces 4] \
                     [--frames 0..36000] [--json]";

struct Options {
    dir: PathBuf,
    name: String,
    frames: u32,
    bake: BakeOptions,
}

fn number<T: std::str::FromStr + PartialOrd + std::fmt::Display>(
    args: &mut Vec<String>,
    flag: &str,
    usual: T,
    from: T,
    to: T,
) -> Result<T, String> {
    let Some(text) = take_value(args, flag)? else { return Ok(usual) };
    let bad = || format!("{flag} expects a number from {from} to {to}, got '{text}'");
    text.parse::<T>().ok().filter(|v| *v >= from && *v <= to).ok_or_else(bad)
}

fn options(mut args: Vec<String>) -> Result<Options, String> {
    let output = take_value(&mut args, "--out")?.ok_or("missing --out assets/name.sparklight")?;
    let name = asset_name(&output)?;
    let usual = BakeOptions::default();
    let bake = BakeOptions {
        texels: number(&mut args, "--texels", usual.texels, 0.05, 200.0)?,
        rays: number(&mut args, "--rays", usual.rays, 1, 65_536)?,
        bounces: number(&mut args, "--bounces", usual.bounces, 1, 32)?,
    };
    let frames = number(&mut args, "--frames", 0, 0, 36_000)?;
    if args.len() != 1 || args[0].starts_with('-') {
        return Err(USAGE.into());
    }
    let dir = Path::new(&args[0]).canonicalize().map_err(|e| format!("game directory: {e}"))?;
    if !dir.join("main.luau").is_file() {
        return Err("expected a game directory containing main.luau".into());
    }
    Ok(Options { dir, name, frames, bake })
}

fn export(o: &Options, quiet: bool) -> Result<(BakeReport, usize), String> {
    let path = vfs::cache_path(&o.dir, &o.name)?;
    // Only a bake may be replaced, and only the one that was there when this began.
    let before = match std::fs::read(&path) {
        Ok(old) => {
            lightmap::load(&o.dir, &o.name)?;
            Some(Revision::of(&old))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", o.name)),
    };
    let (world, scripts) = crate::check::checked_world(&o.dir, o.frames)?;
    let started = Instant::now();
    let shown = std::cell::Cell::new(0);
    let (mut map, report) = lightmap::bake(&world, &o.name, o.bake, |share| {
        let tenth = (share * 10.0) as u32;
        if !quiet && tenth > shown.get() && started.elapsed().as_secs() >= 2 {
            shown.set(tenth);
            eprintln!("spark bake-light: {}%", tenth * 10);
        }
    })?;
    scripts.verify_project(&o.dir)?;
    let bytes = map.encode();
    file_tx::save(&path, before, &bytes).map_err(|e| e.to_string())?;
    Ok((report, bytes.len()))
}

pub fn run(mut args: Vec<String>) -> i32 {
    let structured = take_flag(&mut args, "--json");
    let fail = |error: &str, code: i32| {
        if structured {
            let mut report = json_error("bake-light", error);
            report["exit_code"] = json!(code);
            print_json(&report);
        } else {
            eprintln!("spark bake-light: {error}");
        }
        code
    };
    let options = match options(args) {
        Ok(options) => options,
        Err(e) => return fail(&e, EXIT_USAGE),
    };
    let started = Instant::now();
    match export(&options, structured) {
        Ok((r, bytes)) => {
            if structured {
                print_json(&json!({
                    "command": "bake-light", "ok": true, "exit_code": EXIT_OK, "out": options.name, "frames": options.frames,
                    "objects": r.objects, "surfaces": r.surfaces, "triangles": r.triangles, "lamps": r.lamps,
                    "texels": r.texels, "pages": r.pages, "page_size": r.size, "bytes": bytes,
                    "seconds": started.elapsed().as_secs_f64(),
                }));
            } else {
                println!(
                    "spark bake-light: {} ({} objects, {} lamps, {} texels, {} x {}x{}, {:.1} MB) in {:.1} s",
                    options.name,
                    r.objects,
                    r.lamps,
                    r.texels,
                    r.pages,
                    r.size,
                    r.size,
                    bytes as f64 / 1e6,
                    started.elapsed().as_secs_f64()
                );
            }
            EXIT_OK
        }
        Err(e) => fail(&e, EXIT_FAILED),
    }
}

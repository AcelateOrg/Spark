//! The browser runner of Spark.
//!
//! `spark build --web` compiles this crate to `wasm32-unknown-unknown`, generates the JS bindings with
//! `wasm-bindgen` and writes a folder that serves the game over plain HTTP. A page has no filesystem, so before
//! [`spark_web_start`] it fetches every game file into [`spark_core::vfs`] and hands back what the player saved
//! ([`spark_core::web_disk`]); from then on it is told about every file the game writes and keeps it in IndexedDB.
//!
//! `runner` drives the game, as `App` of the `spark` crate does on a computer; `page` is the page around it; `libc` is
//! the runtime of the C++ part.
#![cfg(target_arch = "wasm32")]

mod libc;
mod page;
mod runner;

use std::path::{Path, PathBuf};

use spark_project::manifest::Manifest;
use spark_script::ScriptGame;
use spark_window::winit;
use wasm_bindgen::prelude::*;
use winit::event_loop::{ControlFlow, EventLoop};

/// Virtual folder the fetched game files live in.
const GAME_ROOT: &str = "/game";

/// Runs the C/C++ global constructors once. The page calls this immediately after `init()`, before anything else.
#[wasm_bindgen]
pub fn spark_web_begin() {
    page::install_logger();
    libc::spark_web_init();
}

/// Registers one game file (`name` is relative to the game folder: `main.luau`, `assets/hero.png`).
#[wasm_bindgen]
pub fn spark_web_add_file(name: &str, bytes: Vec<u8>) {
    spark_core::vfs::web_add_file(Path::new(GAME_ROOT), name, bytes);
}

/// The name the player's files are kept under. Ask after the game's files are there: `game.toml` says it.
#[wasm_bindgen]
pub fn spark_web_save_name() -> Result<String, JsValue> {
    Ok(save_name(&manifest()?))
}

/// Hands back a file that an earlier visit saved.
#[wasm_bindgen]
pub fn spark_web_restore(name: &str, bytes: Vec<u8>) {
    spark_core::web_disk::restore(name, bytes);
}

/// Starts the game. Every file must be there, `entry` (usually `main.luau`) too. `keep(name, bytes)` is called for
/// every file the game saves; without `bytes` the file was removed.
#[wasm_bindgen]
pub fn spark_web_start(entry: &str, keep: js_sys::Function) -> Result<(), JsValue> {
    let path = Path::new(GAME_ROOT).join(entry);
    if !spark_core::vfs::is_file(&path) {
        return Err(JsValue::from_str(&format!("'{entry}' was not fetched by the page: files.json does not list it")));
    }
    let manifest = manifest()?;
    let name = save_name(&manifest);
    spark_core::paths::set_game_name(&name);
    let game = ScriptGame::new(path)
        .strict(false)
        .strict_objects(false)
        .hot_reload(false)
        .save_path(spark_script::default_save_path(&name))
        .asset_memory_limit(manifest.asset_memory_limit_bytes())
        .application_services(true, manifest.http_hosts.clone());
    let event_loop = EventLoop::new().map_err(|e| JsValue::from_str(&format!("cannot start the browser event loop: {e}")))?;
    event_loop.set_control_flow(ControlFlow::Poll);
    // `run_app` cannot return on the web: winit starts the requestAnimationFrame loop and throws a control-flow
    // exception to unwind the synchronous call. `spawn_app` starts the same loop and returns, so the page gets a
    // resolved promise and only a loop that really cannot start is an error.
    use winit::platform::web::EventLoopExtWebSys;
    event_loop.spawn_app(runner::Runner::new(game, &manifest, keep));
    Ok(())
}

fn manifest() -> Result<Manifest, JsValue> {
    Manifest::load(&PathBuf::from(GAME_ROOT)).map_err(|e| JsValue::from_str(&e))
}

fn save_name(manifest: &Manifest) -> String {
    manifest.save_name.clone().or_else(|| manifest.title.clone()).unwrap_or_else(|| "Spark".into())
}

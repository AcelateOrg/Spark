//! Spark Editor.
//!
//! ```text
//! spark-editor               welcome screen: recent projects, new game, open folder
//! spark-editor path/to/game  opens the game (usually started as `spark editor .`)
//! ```
//!
//! Architecture (see also `crates/spark-editor/README.md`):
//!
//! - [`app`]        screens (welcome / workspace), settings, global window state
//! - [`welcome`]    project manager: recent projects, new project, open, settings
//! - [`workspace`]  an open game: dockable panels (explorer, code editor, console, problems, debugger, scene,
//!   viewport)
//! - [`logcap`]     the logger; copies engine messages of the in-editor game to the console
//! - [`process`]    child processes: the game (`spark --devtools`), `spark check`, `spark build`
//! - devtools       the live link to the running game (crate `spark-devtools`)
//! - [`i18n`]       every UI string, `locales/*.toml`
//!
//! F5 runs the game in the viewport on the editor's GPU device. Run in separate window launches
//! the standalone player with devtools for live inspection and debugging.
#![cfg_attr(all(feature = "gui", windows), windows_subsystem = "windows")]
#![deny(unsafe_code, unsafe_op_in_unsafe_fn)]

mod ai;
mod app;
mod brand;
mod collab;
mod crash;
mod dnd;
mod drafts;
mod extensions;
mod i18n;
mod keys;
mod logcap;
#[allow(unsafe_code)] // Win32 cursor calls, see the SAFETY comments
mod os;
mod process;

mod preview;
mod project_index;
mod project_state;
mod scene;
mod settings;
mod syntax;
mod theme;
mod toasts;
mod welcome;
mod workspace;

use std::{cell::Cell, path::PathBuf, rc::Rc};

use eframe::egui;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MERGE_FLAG: &str = "--merge-scene";

fn main() -> eframe::Result {
    logcap::init("info,wgpu_core=warn,wgpu_hal=error,naga=warn,egui_wgpu=warn");

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Spark Editor {VERSION}\n\nusage: spark-editor [project-or-file]\n       spark editor [project-or-file]\n       spark-editor --version [--json]"
        );
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        if args.iter().any(|a| a == "--json") {
            println!("{}", serde_json::json!({"version": VERSION, "revision": engine::BUILD_REVISION}));
        } else if let Some(revision) = engine::BUILD_REVISION {
            println!("spark-editor {VERSION} ({revision})");
        } else {
            println!("spark-editor {VERSION}");
        }
        return Ok(());
    }
    // Git calls the editor to join two versions of a scene, see `workspace::git`.
    if let [flag, base, ours, theirs] = args.as_slice()
        && flag == MERGE_FLAG
    {
        let [base, ours, theirs] = [base, ours, theirs].map(std::path::Path::new);
        let merged = spark_scene::merge::merge_files(base, ours, theirs, ours, spark_scene::merge::Side::Ours);
        std::process::exit(match merged {
            Ok(merged) => i32::from(!merged.conflicts.is_empty()),
            Err(e) => {
                eprintln!("spark-editor: {e}");
                2
            }
        });
    }
    let smoke = args.first().is_some_and(|a| a == "--smoke").then(|| Rc::new(Cell::new(false)));
    let target = args.into_iter().find(|a| !a.starts_with("--")).map(PathBuf::from);
    if smoke.is_some() && target.is_none() {
        return Err(eframe::Error::AppCreation("usage: spark-editor --smoke path/to/scene-project".into()));
    }

    crash::install();
    let mut viewport = egui::ViewportBuilder::default();
    if smoke.is_some() || std::env::var_os("SPARK_EDITOR_SCREENSHOT").is_some() {
        // Automated checks need a real render target, not keyboard focus.
        viewport = viewport.with_active(false);
    }
    if let Some(icon) = brand::window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title("Spark Editor")
            .with_app_id("spark-editor")
            .with_inner_size(shot_size().unwrap_or(if target.is_some() { app::WORK_SIZE } else { app::HUB_SIZE }))
            .with_min_inner_size(app::MIN_SIZE),
        centered: true,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let result = smoke.clone();
    eframe::run_native("Spark Editor", options, Box::new(move |cc| Ok(Box::new(app::EditorApp::new(cc, target, smoke)))))?;
    if result.is_some_and(|rendered| !rendered.get()) {
        return Err(eframe::Error::AppCreation("the editor did not open a scene and render its window".into()));
    }
    Ok(())
}

fn shot_size() -> Option<[f32; 2]> {
    std::env::var_os("SPARK_EDITOR_SCREENSHOT")?;
    let size = std::env::var("SPARK_EDITOR_SHOT_SIZE").ok()?;
    let (width, height) = size.split_once('x')?;
    let width: u16 = width.parse().ok()?;
    let height: u16 = height.parse().ok()?;
    ((820..=4096).contains(&width) && (520..=4096).contains(&height)).then_some([f32::from(width), f32::from(height)])
}

/// The GPU device the editor shares with the in-editor game and the scene view: it asks for everything the adapter
/// offers, like the game does on its own. egui's default (wgpu's base limits, 16 textures per shader stage) is too
/// small for the engine's surface shader, whose pipeline then fails to build.
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, wgpu};
    let mut config = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(create) = &mut config.wgpu_setup {
        create.device_descriptor = std::sync::Arc::new(|adapter: &wgpu::Adapter| {
            let (required_features, experimental_features) = engine::render::shared_device_features(adapter);
            wgpu::DeviceDescriptor {
                label: Some("spark editor device"),
                required_limits: adapter.limits(),
                // The optional Profiler and ray tracing can only use what was enabled when creating the shared device.
                required_features,
                experimental_features,
                ..Default::default()
            }
        });
    }
    config
}

//! An interface file (`*.ui.toml`) drawn without its game: what the visual editor shows. It is drawn by the same
//! `ui.view` a game calls, so nothing can look different there.

use std::path::Path;

use mlua::{Function, Lua, Table};
use spark_core::ui_file::UiFile;
use spark_core::{MouseButton, Vec2, World, run_frame};

use crate::{ScriptGame, WorldSwapGuard, names};

const SOURCE: &str = "\
shown = false
function render()
    if shown then ui.view('preview', 0, 0, shown[1], shown[2]) end
end";

pub struct UiPreview {
    game: ScriptGame,
    pub world: World,
    paths: Vec<Vec<usize>>,
}

/// A rectangle of the screen: x, y, width, height in virtual pixels.
pub type NodeRect = [f32; 4];

/// The id a node without one gets, from the positions of its parents.
fn unnamed(path: &[usize]) -> String {
    let parts: Vec<String> = path.iter().map(usize::to_string).collect();
    format!("(node) {}", parts.join("."))
}

impl UiPreview {
    /// `root` is the folder of the project, where pictures and fonts are found.
    pub fn new(root: &Path, world: World) -> Result<Self, String> {
        let mut game = ScriptGame::new(root.join("interface preview")).hot_reload(false).network(false);
        game.source = Some(SOURCE.into());
        let mut out = Self { game, world, paths: Vec::new() };
        spark_core::Game::start(&mut out.game, &mut out.world);
        match out.game.error() {
            Some(e) => Err(e.to_string()),
            None => Ok(out),
        }
    }

    /// Reads the texts of a language, so that `text_key` shows words.
    pub fn set_language(&mut self, language: &str, files: &[String]) {
        self.world.locale.language = language.into();
        for file in files {
            let read = self.call(|lua| lua.load("locale.load(...)").call::<()>(file.as_str()));
            if let Err(e) = read {
                log::debug!("interface preview: {e}");
            }
        }
    }

    /// Shows a file; the last one stays when this one is refused.
    pub fn set(&mut self, file: &UiFile) -> Result<(), String> {
        self.game.error = None;
        self.game.error_view = None;
        let paths = self.call(|lua| {
            crate::convert::with(lua, |w| {
                w.ui = Default::default();
                Ok(())
            })?;
            let ui: Table = lua.globals().get("ui")?;
            let (root, styles) = crate::ui_api::file_tables(lua, file, Some(unnamed))?;
            ui.get::<Function>("define_styles")?.call::<()>(styles)?;
            ui.get::<Function>("mount")?.call::<()>(("preview", root))?;
            // Not the size of the canvas: that one is a whole number of real pixels.
            lua.globals().set("shown", lua.create_sequence_from(file.size)?)?;
            let mut paths = Vec::new();
            file.root.walk(&mut Vec::new(), &mut |path, _| paths.push(path.to_vec()));
            Ok(paths)
        })?;
        self.paths = paths;
        self.world.canvas.virtual_height = file.size[1];
        Ok(())
    }

    /// Draws a frame `size` real pixels large. `mouse` is where the pointer is (real pixels) and whether it is pressed;
    /// `None` keeps the controls still.
    pub fn frame(&mut self, size: (u32, u32), dt: f32, mouse: Option<(Vec2, bool)>) -> Result<(), String> {
        self.world.canvas.set_output_size(size.0, size.1);
        let (at, down) = mouse.unwrap_or((Vec2::splat(-1.0e6), false));
        self.world.input.mouse_position = at;
        if down != self.world.input.mouse_down(MouseButton::Left) {
            self.world.input.mouse_button_event(MouseButton::Left, down);
        }
        run_frame(&mut self.game, &mut self.world, dt);
        self.game.error().map_or(Ok(()), |e| Err(e.to_string()))
    }

    /// Where every node was drawn, by its path; nodes that were not are left out.
    pub fn rects(&mut self, file: &UiFile) -> Vec<(Vec<usize>, NodeRect)> {
        let paths = self.paths.clone();
        self.call(|lua| {
            let rect: Function = lua.globals().get::<Table>("ui")?.get("view_rect")?;
            let mut out = Vec::new();
            for path in paths {
                let Some(node) = file.root.at(&path) else { continue };
                let id = node.id().map_or_else(|| unnamed(&path), String::from);
                if let Some(r) = rect.call::<Option<Table>>(("preview", id))? {
                    out.push((path, [r.get("x")?, r.get("y")?, r.get("w")?, r.get("h")?]));
                }
            }
            Ok(out)
        })
        .unwrap_or_default()
    }

    fn call<R>(&mut self, f: impl FnOnce(&Lua) -> mlua::Result<R>) -> Result<R, String> {
        let lua = self.game.lua.clone().ok_or("the preview has no script")?;
        let (shared, deadline) = (self.game.shared.clone(), self.game.deadline.clone());
        let _guard = WorldSwapGuard::enter(&mut self.world, shared, deadline, self.game.timeout).ok_or("the preview is busy")?;
        f(&lua).map_err(|e| names::clean_error(&e.to_string()))
    }
}

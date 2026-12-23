//! More windows of the system than the main one: a map on the second monitor, a tool palette, a control panel for an
//! operator. Each has a texture of its own size: whatever a camera or an interface draws into it is what it shows.
//! Here is only what the game knows about them; the runner opens the real ones and there are none in a headless run.

use std::collections::BTreeMap;

use crate::{ImageData, Input, TextureId, Vec2, World};

/// What a window is asked to look like. Everything but the size can be changed while it is open.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowOptions {
    pub title: String,
    /// Content size in logical pixels.
    pub size: (u32, u32),
    /// Top left corner in pixels of the desktop; `None` = the system chooses.
    pub position: Option<(i32, i32)>,
    pub resizable: bool,
    pub borderless: bool,
    /// Stays above other windows.
    pub on_top: bool,
    /// Covers the monitor [`Self::monitor`], or the one the window is on.
    pub fullscreen: bool,
    /// Number in [`Monitor`]s, from 0.
    pub monitor: Option<usize>,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            title: String::new(),
            size: (640, 480),
            position: None,
            resizable: true,
            borderless: false,
            on_top: false,
            fullscreen: false,
            monitor: None,
        }
    }
}

/// A monitor of the computer, in pixels of the desktop.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Monitor {
    pub name: String,
    pub position: (i32, i32),
    pub size: (u32, u32),
    pub scale: f32,
    pub primary: bool,
}

/// One more window.
#[derive(Clone, Debug)]
pub struct GameWindow {
    pub options: WindowOptions,
    /// What it shows; always as large as its content.
    pub texture: TextureId,
    /// Content size in pixels.
    pub pixels: (u32, u32),
    /// Pixels in one logical pixel.
    pub scale: f32,
    /// The mouse over this window. Keys go to the game's own [`World::input`], whichever of its windows has the focus.
    pub input: Input,
    /// The mouse is over the content.
    pub hovered: bool,
    pub focused: bool,
    /// The close button only sets [`Self::close_asked`]; the game decides.
    pub ask_close: bool,
    pub close_asked: bool,
    /// One pending request each.
    pub requested_size: Option<(u32, u32)>,
    pub requested_focus: bool,
}

impl GameWindow {
    /// Where the mouse is, in pixels of the content; `None` outside, unless a button is held since it was inside.
    pub fn pointer(&self) -> Option<Vec2> {
        let held = crate::MouseButton::ALL.iter().any(|b| self.input.mouse_down(*b) || self.input.mouse_released(*b));
        (self.hovered || held).then_some(self.input.mouse_position)
    }

    /// Content size in logical pixels.
    pub fn logical_size(&self) -> Vec2 {
        Vec2::new(self.pixels.0 as f32, self.pixels.1 as f32) / self.scale
    }
}

/// The windows of a game besides the main one.
#[derive(Clone, Debug, Default)]
pub struct Windows {
    list: BTreeMap<u64, GameWindow>,
    next: u64,
    /// The monitors, kept current by the runner.
    pub monitors: Vec<Monitor>,
}

impl Windows {
    pub fn get(&self, id: u64) -> Option<&GameWindow> {
        self.list.get(&id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut GameWindow> {
        self.list.get_mut(&id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &GameWindow)> {
        self.list.iter().map(|(id, w)| (*id, w))
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Forgets all windows; their textures go with the level. Numbers are not used again.
    pub(crate) fn clear(&mut self) {
        self.list.clear();
    }
}

fn black(size: (u32, u32)) -> ImageData {
    ImageData::new(size.0, size.1, [0, 0, 0, 255].repeat(size.0 as usize * size.1 as usize))
}

/// Opens a window. The runner shows it at the end of the frame.
pub fn open(world: &mut World, options: WindowOptions) -> u64 {
    let pixels = options.size;
    let window = GameWindow {
        texture: world.assets.add_render_target(pixels.0, pixels.1),
        pixels,
        scale: 1.0,
        input: Input::default(),
        hovered: false,
        focused: false,
        ask_close: false,
        close_asked: false,
        requested_size: None,
        requested_focus: false,
        options,
    };
    let windows = &mut world.windows;
    windows.next += 1;
    windows.list.insert(windows.next, window);
    windows.next
}

/// Closes a window and drops its texture. False when it was already gone.
pub fn close(world: &mut World, id: u64) -> bool {
    let Some(window) = world.windows.list.remove(&id) else { return false };
    world.assets.free_texture(window.texture);
    true
}

/// The content of a window has a new size: its texture gets it too, black until something draws into it.
pub fn resized(world: &mut World, id: u64, pixels: (u32, u32), scale: f32) {
    let Some(window) = world.windows.list.get_mut(&id) else { return };
    window.scale = if scale > 0.0 { scale } else { 1.0 };
    let pixels = (pixels.0.min(8192), pixels.1.min(8192));
    // Zero while it is minimized.
    if pixels.0 == 0 || pixels.1 == 0 || pixels == window.pixels {
        return;
    }
    window.pixels = pixels;
    world.assets.update_texture(window.texture, black(pixels));
}

/// Start of a frame: windows whose close button was clicked go.
pub(crate) fn begin_frame(world: &mut World) {
    let gone: Vec<u64> = world.windows.iter().filter(|(_, w)| w.close_asked && !w.ask_close).map(|(id, _)| id).collect();
    for id in gone {
        close(world, id);
    }
}

/// End of a frame: clicks and the wheel were seen.
pub(crate) fn end_frame(world: &mut World) {
    for window in world.windows.list.values_mut() {
        window.input.end_frame();
        window.input.drop_carried();
        window.close_asked = false;
    }
}

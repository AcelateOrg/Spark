//! The mouse cursor of the game's window: its shape, and its capture while the game looks around with the mouse.

use spark_core::{Cursor, ImageData, Input, World};
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorGrabMode, CursorIcon, CustomCursor, CustomCursorSource, Window};

/// What the window was last told, to tell it changes only.
pub struct Pointer {
    locked: bool,
    cursor: Cursor,
    visible: bool,
}

impl Default for Pointer {
    fn default() -> Self {
        Self { locked: false, cursor: Cursor::Arrow, visible: true }
    }
}

impl Pointer {
    /// The mouse is captured: its motion turns the camera.
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Somebody else let the mouse go and showed it: a debugger, or the browser at Escape.
    pub fn released(&mut self) {
        self.locked = false;
        self.visible = true;
    }

    /// Captures the mouse while the game asks for it (`input.lock_mouse`) and its window has the focus.
    pub fn sync_lock(&mut self, window: &Window, world: &World, focused: bool) {
        let want = world.input.lock_mouse && focused && !world.input.suspended() && !world.console.open;
        if want == self.locked {
            return;
        }
        if want {
            let grabbed = window.set_cursor_grab(CursorGrabMode::Locked).or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
            if let Err(e) = grabbed {
                log::warn!("cannot capture the mouse: {e}");
            }
        } else {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
        }
        self.locked = want;
    }

    /// The cursor the game asked for, or a hand over the Spark badge.
    pub fn show(&mut self, window: &Window, event_loop: &ActiveEventLoop, world: &World) {
        let want = if world.branding.badge_hovered && !self.locked { Cursor::Shape("pointer".into()) } else { world.window.cursor.clone() };
        let visible = !self.locked && want != Cursor::Hidden;
        if visible != self.visible {
            window.set_cursor_visible(visible);
            self.visible = visible;
        }
        if want == self.cursor {
            return;
        }
        match &want {
            Cursor::Arrow => window.set_cursor(CursorIcon::Default),
            Cursor::Shape(name) => window.set_cursor(name.parse::<CursorIcon>().unwrap_or_default()),
            Cursor::Image { texture, size, hot } => {
                let height = (f64::from(*size) * window.scale_factor()).round().clamp(1.0, 256.0) as u32;
                match world.assets.texture(*texture).and_then(|image| cursor_picture(image, height, *hot)) {
                    Some(source) => window.set_cursor(event_loop.create_custom_cursor(source)),
                    None => log::warn!("window.cursor: the picture cannot be a cursor"),
                }
            }
            Cursor::Hidden => {}
        }
        self.cursor = want;
    }
}

/// A picture scaled to `height` pixels as a cursor; averaged when it gets smaller.
fn cursor_picture(image: &ImageData, height: u32, hot: [f32; 2]) -> Option<CustomCursorSource> {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || image.pixels.len() < w * h * 4 {
        return None;
    }
    let width = ((height as f32 * w as f32 / h as f32).round() as u32).clamp(1, 256);
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    let span = |i: u32, of: u32, size: usize| {
        let from = (i as usize * size / of as usize).min(size - 1);
        from..((i as usize + 1) * size).div_ceil(of as usize).clamp(from + 1, size)
    };
    for y in 0..height {
        for x in 0..width {
            let (mut sum, mut count) = ([0.0f32; 4], 0.0);
            for sy in span(y, height, h) {
                for sx in span(x, width, w) {
                    let p = &image.pixels[(sy * w + sx) * 4..][..4];
                    let a = f32::from(p[3]);
                    for (s, v) in sum.iter_mut().zip(&p[..3]) {
                        *s += f32::from(*v) * a;
                    }
                    sum[3] += a;
                    count += 1.0;
                }
            }
            let alpha = sum[3].max(1.0);
            out.extend([sum[0] / alpha, sum[1] / alpha, sum[2] / alpha, sum[3] / count].map(|v| v.round() as u8));
        }
    }
    let at = |hot: f32, size: u32| ((hot * size as f32) as u32).min(size - 1) as u16;
    CustomCursor::from_rgba(out, width as u16, height as u16, at(hot[0], width), at(hot[1], height)).ok()
}

/// Suspend controls, not simulation: music, timers and networking keep ticking. On
/// resume drain the last queued device events while controls are still muted.
pub fn set_input_activity(input: &mut Input, focused: bool, minimized: bool, paused: bool, drain: impl FnOnce(&mut Input)) -> bool {
    let suspend = !focused || minimized || paused;
    if input.suspended() == suspend {
        return false;
    }
    if !suspend {
        drain(input);
    }
    input.set_suspended(suspend);
    true
}

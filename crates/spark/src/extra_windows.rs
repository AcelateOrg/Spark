//! The real windows behind `spark_core::windows`: opens, changes and closes them as the game asks, and tells it what the
//! player did to them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use spark_core::World;
use spark_core::windows::{Monitor, WindowOptions, resized};
use spark_render::Renderer;
use spark_window::winit;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Fullscreen, Icon, Window, WindowId, WindowLevel};

struct Opened {
    id: u64,
    window: Arc<Window>,
    /// What the window looks like now.
    applied: WindowOptions,
}

#[derive(Default)]
pub(crate) struct ExtraWindows {
    list: Vec<Opened>,
    /// Windows the system refused: not asked again every frame.
    refused: Vec<u64>,
    monitors_seen: Option<Instant>,
}

fn level(on_top: bool) -> WindowLevel {
    if on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }
}

fn cover(event_loop: &ActiveEventLoop, options: &WindowOptions) -> Option<Fullscreen> {
    options.fullscreen.then(|| Fullscreen::Borderless(options.monitor.and_then(|n| event_loop.available_monitors().nth(n))))
}

impl ExtraWindows {
    /// Whether one of them has the keyboard.
    pub(crate) fn focused(&self, world: &World) -> bool {
        self.list.iter().any(|o| world.windows.get(o.id).is_some_and(|w| w.focused))
    }

    /// Brings the real windows in line with what the game wants.
    pub(crate) fn sync(&mut self, event_loop: &ActiveEventLoop, world: &mut World, renderer: &mut Renderer, icon: Option<&Icon>) {
        if self.monitors_seen.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
            self.monitors_seen = Some(Instant::now());
            let primary = event_loop.primary_monitor();
            world.windows.monitors = event_loop
                .available_monitors()
                .map(|m| Monitor {
                    name: m.name().unwrap_or_default(),
                    position: m.position().into(),
                    size: m.size().into(),
                    scale: m.scale_factor() as f32,
                    primary: primary.as_ref() == Some(&m),
                })
                .collect();
        }
        if self.list.is_empty() && world.windows.is_empty() {
            return;
        }
        let new: Vec<(u64, WindowOptions)> = world
            .windows
            .iter()
            .filter(|(id, _)| !self.refused.contains(id) && !self.list.iter().any(|o| o.id == *id))
            .map(|(id, w)| (id, w.options.clone()))
            .collect();
        for (id, options) in new {
            // A game that starts again (a changed script, a restart) opens the same windows: they stay where they are.
            let same = |o: &Opened| world.windows.get(o.id).is_none() && o.applied.title == options.title;
            if let Some(o) = self.list.iter_mut().find(|o| same(o)) {
                renderer.rename_window(o.id, id);
                o.id = id;
                // Where the player put it wins over where it first opened.
                o.applied.position = options.position;
                let size = o.window.inner_size();
                resized(world, id, size.into(), o.window.scale_factor() as f32);
                if let Some(w) = world.windows.get_mut(id) {
                    w.focused = o.window.has_focus();
                }
                continue;
            }
            match create(event_loop, id, &options, renderer, icon) {
                Ok(window) => {
                    resized(world, id, window.inner_size().into(), window.scale_factor() as f32);
                    if let Some(w) = world.windows.get_mut(id) {
                        w.focused = window.has_focus();
                    }
                    self.list.push(Opened { id, window, applied: options });
                }
                Err(e) => {
                    log::error!("window '{}': {e}", options.title);
                    self.refused.push(id);
                }
            }
        }
        self.refused.retain(|id| world.windows.get(*id).is_some());
        self.list.retain(|o| {
            let open = world.windows.get(o.id).is_some();
            if !open {
                renderer.remove_window(o.id);
            }
            open
        });
        for o in &mut self.list {
            apply(event_loop, o, world);
        }
    }

    /// Whether the event was for one of these windows.
    pub(crate) fn event(&mut self, id: WindowId, event: &WindowEvent, world: &mut World, renderer: Option<&mut Renderer>) -> bool {
        let Some(o) = self.list.iter().find(|o| o.window.id() == id) else { return false };
        let Some(window) = world.windows.get_mut(o.id) else { return true };
        match event {
            // Keys are the game's, whichever of its windows has the focus.
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) => {
                spark_window::handle_input_event(&mut world.input, event);
            }
            WindowEvent::Focused(focused) => {
                window.focused = *focused;
                if !focused {
                    window.input.release_all();
                }
            }
            WindowEvent::CursorEntered { .. } => window.hovered = true,
            WindowEvent::CursorLeft { .. } => window.hovered = false,
            WindowEvent::CloseRequested => window.close_asked = true,
            WindowEvent::Resized(size) => {
                if let Some(renderer) = renderer {
                    renderer.resize_window(o.id, size.width, size.height);
                }
                resized(world, o.id, (*size).into(), o.window.scale_factor() as f32);
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => window.scale = *scale_factor as f32,
            WindowEvent::CursorMoved { .. } => {
                window.hovered = true;
                spark_window::handle_input_event(&mut window.input, event);
            }
            other => {
                spark_window::handle_input_event(&mut window.input, other);
            }
        }
        true
    }

    /// The program ends: the windows go before the renderer does.
    pub(crate) fn close(&mut self) {
        self.list.clear();
    }
}

fn create(
    event_loop: &ActiveEventLoop,
    id: u64,
    options: &WindowOptions,
    renderer: &mut Renderer,
    icon: Option<&Icon>,
) -> Result<Arc<Window>, String> {
    let mut attributes = Window::default_attributes()
        .with_title(options.title.clone())
        .with_inner_size(LogicalSize::new(options.size.0, options.size.1))
        .with_window_icon(icon.cloned())
        .with_resizable(options.resizable)
        .with_decorations(!options.borderless)
        .with_window_level(level(options.on_top))
        .with_fullscreen(cover(event_loop, options));
    let corner = || {
        options.monitor.and_then(|n| event_loop.available_monitors().nth(n)).map(|m| {
            // The middle of the monitor it was asked for.
            let scale = m.scale_factor();
            let middle = |at: i32, room: u32, size: u32| at + ((f64::from(room) - f64::from(size) * scale) / 2.0).max(0.0) as i32;
            let (at, room) = (m.position(), m.size());
            (middle(at.x, room.width, options.size.0), middle(at.y, room.height, options.size.1))
        })
    };
    if let Some((x, y)) = options.position.or_else(corner) {
        attributes = attributes.with_position(PhysicalPosition::new(x, y));
    }
    let window = Arc::new(event_loop.create_window(attributes).map_err(|e| format!("cannot create a window: {e}"))?);
    let size = window.inner_size();
    renderer.add_window(id, window.clone(), size.width, size.height)?;
    window.set_ime_allowed(true);
    Ok(window)
}

fn apply(event_loop: &ActiveEventLoop, o: &mut Opened, world: &mut World) {
    let Some(w) = world.windows.get_mut(o.id) else { return };
    let (size, focus) = (w.requested_size.take(), std::mem::take(&mut w.requested_focus));
    if o.applied != w.options {
        let (old, new) = (&o.applied, &w.options);
        if old.title != new.title {
            o.window.set_title(&new.title);
        }
        if old.borderless != new.borderless {
            o.window.set_decorations(!new.borderless);
        }
        if old.on_top != new.on_top {
            o.window.set_window_level(level(new.on_top));
        }
        if old.fullscreen != new.fullscreen || (new.fullscreen && old.monitor != new.monitor) {
            o.window.set_fullscreen(cover(event_loop, new));
        }
        if let Some((x, y)) = new.position.filter(|_| old.position != new.position) {
            o.window.set_outer_position(PhysicalPosition::new(x, y));
        }
        o.applied = new.clone();
    }
    if let Some((width, height)) = size {
        // The new size comes as an event, or at once on systems that answer directly.
        if let Some(size) = o.window.request_inner_size(LogicalSize::new(width, height)) {
            resized(world, o.id, size.into(), o.window.scale_factor() as f32);
        }
    }
    if focus {
        o.window.focus_window();
    }
}

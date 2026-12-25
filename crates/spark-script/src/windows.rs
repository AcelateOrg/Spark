//! `window:open({...})`: more windows of the system (see `spark_core::windows`).

use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::windows::{self, GameWindow, WindowOptions};
use spark_core::{MouseButton, Vec2, World};

use crate::convert::*;
use crate::testing::{TestInput, push};
use crate::types::LuaTexture;

const MOST: usize = 16;

pub(crate) struct LuaGameWindow(pub u64);

/// What a test does to a window in place of the player.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowInput {
    /// `None` = the mouse leaves the window.
    Mouse(Option<(f32, f32)>),
    Button(MouseButton, bool),
    Wheel(f32),
    Resize(u32, u32),
    Close,
}

impl WindowInput {
    pub(crate) fn apply(&self, world: &mut World, id: u64) {
        if let Self::Resize(w, h) = self {
            return windows::resized(world, id, (*w, *h), 1.0);
        }
        let Some(window) = world.windows.get_mut(id) else { return };
        match self {
            Self::Mouse(at) => {
                window.hovered = at.is_some();
                if let Some((x, y)) = at {
                    window.input.mouse_moved(Vec2::new(*x, *y));
                }
            }
            Self::Button(button, down) => window.input.mouse_button_event(*button, *down),
            Self::Wheel(amount) => window.input.wheel_event(*amount),
            Self::Close => window.close_asked = true,
            Self::Resize(..) => {}
        }
    }
}

fn pixel(v: &Value, what: &str) -> LuaResult<i32> {
    let v = to_num(v, what)?;
    if v.fract() == 0.0 && v.abs() <= 1e6 { Ok(v as i32) } else { Err(rt(format!("{what}: expected whole pixels of the desktop"))) }
}

/// A number in `window.monitors`, from 1.
fn monitor(v: &Value, what: &str) -> LuaResult<Option<usize>> {
    if v.is_nil() {
        return Ok(None);
    }
    let v = to_num(v, what)?;
    if v >= 1.0 && v.fract() == 0.0 {
        Ok(Some(v as usize - 1))
    } else {
        Err(rt(format!("{what}: expected a number in window.monitors, from 1")))
    }
}

fn open(lua: &Lua, options: Option<Table>) -> LuaResult<LuaGameWindow> {
    let what = "window:open";
    if cfg!(target_arch = "wasm32") {
        return Err(rt(format!("{what}: a game in the browser has only its page")));
    }
    let mut o = WindowOptions::default();
    let (mut width, mut height) = (o.size.0 as f32, o.size.1 as f32);
    let (mut x, mut y, mut ask) = (None, None, false);
    for pair in options.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, v) = pair?;
        let field = format!("{what}: {key}");
        match key.as_str() {
            "title" => o.title = v.to_string()?,
            "width" => width = to_num(&v, &field)?,
            "height" => height = to_num(&v, &field)?,
            "x" => x = Some(pixel(&v, &field)?),
            "y" => y = Some(pixel(&v, &field)?),
            "resizable" => o.resizable = to_bool(&v, &field)?,
            "borderless" => o.borderless = to_bool(&v, &field)?,
            "on_top" => o.on_top = to_bool(&v, &field)?,
            "fullscreen" => o.fullscreen = to_bool(&v, &field)?,
            "monitor" => o.monitor = monitor(&v, &field)?,
            "ask_close" => ask = to_bool(&v, &field)?,
            k => {
                let known = "title, width, height, x, y, resizable, borderless, on_top, fullscreen, monitor, ask_close";
                return Err(rt(format!("{what}: unknown option '{k}' (allowed: {known})")));
            }
        }
    }
    o.size = crate::api::window_size(width, height, what)?;
    if o.size.0.max(o.size.1) > 8192 {
        return Err(rt(format!("{what}: at most 8192 pixels")));
    }
    o.position = match (x, y) {
        (Some(x), Some(y)) => Some((x, y)),
        (None, None) => None,
        _ => return Err(rt(format!("{what}: give both x and y or none"))),
    };
    with(lua, |w| {
        if w.windows.len() >= MOST {
            return Err(rt(format!("{what}: {MOST} windows are open already")));
        }
        let id = windows::open(w, o);
        if let Some(window) = w.windows.get_mut(id) {
            window.ask_close = ask;
        }
        Ok(LuaGameWindow(id))
    })
}

/// The part of the `window` global that is about other windows.
pub(crate) fn add_functions<T, M: UserDataMethods<T>>(m: &mut M) {
    m.add_method("open", |lua, _, options: Option<Table>| open(lua, options));
    m.add_method("monitors", |lua, _, ()| {
        let list = with(lua, |w| Ok(w.windows.monitors.clone()))?;
        let out = lua.create_table()?;
        for m in list {
            let t = lua.create_table()?;
            t.set("name", m.name)?;
            t.set("x", m.position.0)?;
            t.set("y", m.position.1)?;
            t.set("width", m.size.0)?;
            t.set("height", m.size.1)?;
            t.set("scale", m.scale)?;
            t.set("primary", m.primary)?;
            out.push(t)?;
        }
        Ok(out)
    });
}

fn read<R>(lua: &Lua, this: &LuaGameWindow, f: impl FnOnce(&GameWindow) -> R) -> LuaResult<Option<R>> {
    with(lua, |w| Ok(w.windows.get(this.0).map(f)))
}

/// Changes of a window that is gone are ignored: the player can close it at any time.
fn change(lua: &Lua, this: &LuaGameWindow, f: impl FnOnce(&mut GameWindow)) -> LuaResult<()> {
    with(lua, |w| {
        if let Some(window) = w.windows.get_mut(this.0) {
            f(window);
        }
        Ok(())
    })
}

impl UserData for LuaGameWindow {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("open", |lua, this| Ok(read(lua, this, |_| ())?.is_some()));
        f.add_field_method_get("texture", |lua, this| Ok(read(lua, this, |w| w.texture)?.map(LuaTexture)));
        f.add_field_method_get("width", |lua, this| Ok(read(lua, this, |w| w.pixels.0)?.unwrap_or(0)));
        f.add_field_method_get("height", |lua, this| Ok(read(lua, this, |w| w.pixels.1)?.unwrap_or(0)));
        f.add_field_method_get("scale", |lua, this| Ok(read(lua, this, |w| w.scale)?.unwrap_or(1.0)));
        f.add_field_method_get("focused", |lua, this| Ok(read(lua, this, |w| w.focused)?.unwrap_or(false)));
        f.add_field_method_get("close_asked", |lua, this| Ok(read(lua, this, |w| w.close_asked)?.unwrap_or(false)));
        f.add_field_method_get("wheel", |lua, this| Ok(read(lua, this, |w| w.input.wheel)?.unwrap_or(0.0)));
        f.add_field_method_get("title", |lua, this| Ok(read(lua, this, |w| w.options.title.clone())?.unwrap_or_default()));
        f.add_field_method_set("title", |lua, this, title: String| change(lua, this, |w| w.options.title = title));
        f.add_field_method_get("ask_close", |lua, this| Ok(read(lua, this, |w| w.ask_close)?.unwrap_or(false)));
        f.add_field_method_set("ask_close", |lua, this, on: bool| change(lua, this, |w| w.ask_close = on));
        f.add_field_method_get("borderless", |lua, this| Ok(read(lua, this, |w| w.options.borderless)?.unwrap_or(false)));
        f.add_field_method_set("borderless", |lua, this, on: bool| change(lua, this, |w| w.options.borderless = on));
        f.add_field_method_get("on_top", |lua, this| Ok(read(lua, this, |w| w.options.on_top)?.unwrap_or(false)));
        f.add_field_method_set("on_top", |lua, this, on: bool| change(lua, this, |w| w.options.on_top = on));
        f.add_field_method_get("fullscreen", |lua, this| Ok(read(lua, this, |w| w.options.fullscreen)?.unwrap_or(false)));
        f.add_field_method_set("fullscreen", |lua, this, on: bool| change(lua, this, |w| w.options.fullscreen = on));
        f.add_field_method_get("monitor", |lua, this| Ok(read(lua, this, |w| w.options.monitor)?.flatten().map(|m| m + 1)));
        f.add_field_method_set("monitor", |lua, this, v: Value| {
            let number = monitor(&v, "window.monitor")?;
            change(lua, this, |w| w.options.monitor = number)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("close", |lua, this, ()| with(lua, |w| Ok(windows::close(w, this.0))));
        m.add_method("resize", |lua, this, (Num(width), Num(height)): (Num, Num)| {
            let size = crate::api::window_size(width, height, "window:resize")?;
            change(lua, this, |w| w.requested_size = Some(size))
        });
        m.add_method("move", |lua, this, (x, y): (Value, Value)| {
            let at = (pixel(&x, "window:move")?, pixel(&y, "window:move")?);
            change(lua, this, |w| w.options.position = Some(at))
        });
        m.add_method("focus", |lua, this, ()| change(lua, this, |w| w.requested_focus = true));
        m.add_method("mouse", |lua, this, ()| {
            let at = read(lua, this, GameWindow::pointer)?.flatten();
            Ok((at.map(|p| p.x), at.map(|p| p.y)))
        });
        m.add_method("mouse_down", |lua, this, name: Option<String>| {
            let button = crate::api::button(name)?;
            Ok(read(lua, this, |w| w.input.mouse_down(button))?.unwrap_or(false))
        });
        m.add_method("mouse_pressed", |lua, this, name: Option<String>| {
            let button = crate::api::button(name)?;
            Ok(read(lua, this, |w| w.input.mouse_pressed(button))?.unwrap_or(false))
        });
        m.add_method("mouse_released", |lua, this, name: Option<String>| {
            let button = crate::api::button(name)?;
            Ok(read(lua, this, |w| w.input.mouse_released(button))?.unwrap_or(false))
        });
        m.add_meta_method(mlua::MetaMethod::ToString, |lua, this, ()| {
            Ok(read(lua, this, |w| format!("GameWindow({:?}, {}x{})", w.options.title, w.pixels.0, w.pixels.1))?
                .unwrap_or_else(|| "GameWindow(closed)".into()))
        });
    }
}

type Handle = mlua::UserDataRef<LuaGameWindow>;

/// `test.window_*`: the player's hands on a window, applied before the next frame like the rest of the test input.
pub(crate) fn add_test_functions(lua: &Lua, t: &Table) -> LuaResult<()> {
    t.set(
        "window_mouse",
        lua.create_function(|lua, (window, ONum(x), ONum(y)): (Handle, ONum, ONum)| {
            push(lua, TestInput::Window(window.0, WindowInput::Mouse(x.zip(y))))
        })?,
    )?;
    t.set(
        "window_button",
        lua.create_function(|lua, (window, name, down): (Handle, String, bool)| {
            push(lua, TestInput::Window(window.0, WindowInput::Button(crate::api::button(Some(name))?, down)))
        })?,
    )?;
    t.set(
        "window_wheel",
        lua.create_function(|lua, (window, Num(amount)): (Handle, Num)| {
            push(lua, TestInput::Window(window.0, WindowInput::Wheel(amount)))
        })?,
    )?;
    t.set(
        "window_resize",
        lua.create_function(|lua, (window, Num(width), Num(height)): (Handle, Num, Num)| {
            let (width, height) = crate::api::window_size(width, height, "test.window_resize")?;
            push(lua, TestInput::Window(window.0, WindowInput::Resize(width, height)))
        })?,
    )?;
    t.set("window_close", lua.create_function(|lua, window: Handle| push(lua, TestInput::Window(window.0, WindowInput::Close)))?)
}

//! Luau `ui` global: immediate-mode widgets drawn on the UI layer.
//!
//! ```lua
//! function render()
//!     if ui.button("start", 10, 10, 200, 40, "Start") then start_game() end
//!     volume = ui.slider("volume", 10, 60, 200, 20, volume, 0, 1)
//!     music = ui.checkbox("music", 10, 90, 20, music)
//! end
//! ```

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use mlua::{Function, Lua, Table, Value};
use spark_core::drag::DragPhase;
use spark_core::ui::{Flex, FlexAlign, FlexItem, FlexJustify, ResolvedStyle, StyleError, StyleImage, StyleSpec};
use spark_core::ui_file::{self, UiFile, UiNode};
use spark_core::{Rect, Vec2};

use crate::convert::*;

/// Widget ids: any string or integer that stays the same between frames.
fn widget_id(v: &Value, what: &str) -> LuaResult<u64> {
    let mut h = DefaultHasher::new();
    match v {
        Value::String(s) => s.as_bytes().hash(&mut h),
        Value::Integer(i) => i.hash(&mut h),
        Value::Number(n) if n.fract() == 0.0 => (*n as i64).hash(&mut h),
        _ => {
            return Err(rt(format!(
                "{what}: the first argument is the widget id (a string or an integer that stays the same every frame), got {}",
                v.type_name()
            )));
        }
    }
    Ok(h.finish())
}

/// The name of a widget id as the game wrote it (what tests and tools look it up by).
fn widget_name(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string_lossy().to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => (*n as i64).to_string(),
        _ => String::new(),
    }
}

fn color_or(v: &Value, default: spark_core::Color, what: &str) -> LuaResult<spark_core::Color> {
    if v.is_nil() { Ok(default) } else { to_color(v, what) }
}

// ---------------------------------------------------------------------------------------------------
// Named styles, style scopes and focus (W5-UI).
//
// A named style is a *partial* style: it sets the fields the game cares about and leaves the rest to
// the style it extends. Resolution, lowest priority first:
//   1. the `ui.theme` palette (UiStyle), the baseline every style falls back to;
//   2. the named style chain, extends-root first and then the style itself, so a child wins;
//   3. the style inherited from the parent view node: text colour and text size only;
//   4. the node's own inline fields, or the scope pushed by `ui.with_style` / `ui.push_style`.
// `pad` and `gap` are per-node layout values: they are never inherited from a parent node.
// A bad name, an unknown name and an extends cycle are coded errors (`ui.style.bad_name`,
// `ui.style.unknown_style`, `ui.style.cycle`); their message starts with the code, so a game or a
// test can match it without parsing prose.
// ---------------------------------------------------------------------------------------------------

/// `#rrggbbaa`: the colour format styles are reported in, always eight lowercase digits.
fn hex_color(color: spark_core::Color) -> String {
    let [r, g, b, a] = color.to_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

/// A style-sheet error as a Lua error: its message already starts with the `ui.style.*` code.
fn style_error(e: StyleError) -> mlua::Error {
    rt(e.message)
}

const STYLE_KEYS: &str = "extends, background, border, text, text_size, pad, gap, hover, pressed, radius, border_width, gradient, shadow, \
                          blur, image, image_border, image_scale, image_tile, outline, outline_color, glow, glow_color, transition";

/// Reads the fields of a named-style table; an unknown key is an error that lists every field it may set.
fn style_spec(lua: &Lua, fields: &Table, what: &str) -> LuaResult<StyleSpec> {
    let mut spec = StyleSpec::default();
    let mut picture = StyleImage { texture: spark_core::TextureId(0), size: (1, 1), border: [0.0; 4], scale: 1.0, tile: false };
    let mut image = None;
    let (mut outline, mut outline_color, mut glow, mut glow_color) = (None, None, None, None);
    for pair in fields.pairs::<String, Value>() {
        let (key, value) = pair?;
        // A nil value is "not set" (Lua often builds a table field by field), not an error.
        if value.is_nil() {
            continue;
        }
        let field = format!("{what}: {key}");
        match key.as_str() {
            "extends" => spec.extends = Some(to_str(&value, &field)?),
            "background" => spec.background = Some(to_color(&value, &field)?),
            "border" => spec.border = Some(to_color(&value, &field)?),
            "text" => spec.text = Some(to_color(&value, &field)?),
            "text_size" => spec.text_size = Some(positive(to_num(&value, &field)?, &field)?),
            "pad" => spec.pad = Some(non_negative(to_num(&value, &field)?, &field)?),
            "gap" => spec.gap = Some(non_negative(to_num(&value, &field)?, &field)?),
            "hover" => spec.hover = Some(to_color(&value, &field)?),
            "pressed" => spec.pressed = Some(to_color(&value, &field)?),
            "radius" => spec.radius = Some(crate::draw::to_four(&value, &field)?),
            "border_width" => spec.border_width = Some(non_negative(to_num(&value, &field)?, &field)?),
            "gradient" => spec.gradient = Some(crate::draw::to_gradient(&value, &field)?),
            "shadow" => spec.shadow = crate::draw::to_shadow(&value, &field)?,
            "blur" => spec.blur = Some(non_negative(to_num(&value, &field)?, &field)?),
            "image" => image = Some(value),
            "image_border" => picture.border = crate::draw::to_four(&value, &field)?,
            "image_scale" => picture.scale = positive(to_num(&value, &field)?, &field)?,
            "image_tile" => picture.tile = to_bool(&value, &field)?,
            "outline" => outline = Some(non_negative(to_num(&value, &field)?, &field)?),
            "outline_color" => outline_color = Some(to_color(&value, &field)?),
            "glow" => glow = Some(non_negative(to_num(&value, &field)?, &field)?),
            "glow_color" => glow_color = Some(to_color(&value, &field)?),
            "transition" => spec.transition = Some(non_negative(to_num(&value, &field)?, &field)?),
            k => return Err(rt(format!("{what}: unknown field '{k}' (allowed: {STYLE_KEYS})"))),
        }
    }
    if outline.is_some() || outline_color.is_some() {
        spec.outline = Some((outline.unwrap_or(1.5), outline_color.unwrap_or(spark_core::Color::BLACK)));
    }
    if glow.is_some() || glow_color.is_some() {
        spec.glow = Some((glow.unwrap_or(4.0), glow_color.unwrap_or(spark_core::Color::WHITE)));
    }
    if let Some(image) = image {
        with(lua, |w| {
            picture.texture = crate::draw::texture_of(w, &image, &format!("{what}: image"))?;
            picture.size = w.assets.texture(picture.texture).map_or((1, 1), |t| (t.width, t.height));
            Ok(())
        })?;
        spec.image = Some(picture);
    }
    Ok(spec)
}

/// A fully resolved style as a Lua table: every field filled, colours as `#rrggbbaa`.
fn resolved_table(lua: &Lua, style: &ResolvedStyle) -> LuaResult<Table> {
    let t = lua.create_table()?;
    t.set("name", style.name.as_str())?;
    t.set("background", hex_color(style.background))?;
    t.set("border", hex_color(style.border))?;
    t.set("text", hex_color(style.text))?;
    t.set("text_size", style.text_size)?;
    t.set("pad", style.pad)?;
    t.set("gap", style.gap)?;
    Ok(t)
}

/// The fields a style chain sets, and only those: what a style adds on top of its parent.
fn spec_table(lua: &Lua, spec: &StyleSpec) -> LuaResult<Table> {
    let t = lua.create_table()?;
    if let Some(extends) = &spec.extends {
        t.set("extends", extends.as_str())?;
    }
    if let Some(color) = spec.background {
        t.set("background", hex_color(color))?;
    }
    if let Some(color) = spec.border {
        t.set("border", hex_color(color))?;
    }
    if let Some(color) = spec.text {
        t.set("text", hex_color(color))?;
    }
    if let Some(size) = spec.text_size {
        t.set("text_size", size)?;
    }
    if let Some(pad) = spec.pad {
        t.set("pad", pad)?;
    }
    if let Some(gap) = spec.gap {
        t.set("gap", gap)?;
    }
    for (key, color) in [("hover", spec.hover), ("pressed", spec.pressed)] {
        if let Some(color) = color {
            t.set(key, hex_color(color))?;
        }
    }
    if let Some(radius) = spec.radius {
        t.set("radius", lua.create_sequence_from(radius)?)?;
    }
    for (key, number) in [("border_width", spec.border_width), ("blur", spec.blur), ("transition", spec.transition)] {
        if let Some(number) = number {
            t.set(key, number)?;
        }
    }
    Ok(t)
}

/// A `*.ui.toml` as the tables of `ui.mount`: the root, and the styles by name.
fn read_file(lua: &Lua, path: String) -> LuaResult<(Table, Table)> {
    let full = with(lua, |w| w.assets.resolve(&path).map_err(|e| rt(format!("ui.load: {e}"))))?;
    let text = crate::untimed(|| spark_core::vfs::read_string(&full)).map_err(|e| rt(format!("ui.load: {e}")))?;
    let file = UiFile::parse(&text).map_err(|e| rt(format!("ui.load: {path}: {e}")))?;
    file_tables(lua, &file, None)
}

/// `names` gives a node without an id one, by its path (an editor has to find every node again).
pub(crate) fn file_tables(lua: &Lua, file: &UiFile, names: Option<fn(&[usize]) -> String>) -> LuaResult<(Table, Table)> {
    fn fields(lua: &Lua, fields: &ui_file::Fields) -> LuaResult<Table> {
        let t = lua.create_table()?;
        for (name, value) in fields {
            t.set(name.as_str(), crate::object_scripts::prop_to_lua(lua, value)?)?;
        }
        Ok(t)
    }
    fn node(lua: &Lua, n: &UiNode, path: &mut Vec<usize>, names: Option<fn(&[usize]) -> String>) -> LuaResult<Table> {
        let t = fields(lua, &n.fields)?;
        t.set("kind", n.kind.as_str())?;
        if let Some(names) = names.filter(|_| n.id().is_none()) {
            t.set("id", names(path))?;
        }
        if !n.style.is_empty() {
            t.set("style", fields(lua, &n.style)?)?;
        }
        let children = lua.create_table()?;
        for (i, child) in n.children.iter().enumerate() {
            path.push(i);
            children.push(node(lua, child, path, names)?)?;
            path.pop();
        }
        t.set("children", children)?;
        Ok(t)
    }
    let styles = lua.create_table()?;
    for (name, style) in &file.styles {
        styles.set(name.as_str(), fields(lua, style)?)?;
    }
    Ok((node(lua, &file.root, &mut Vec::new(), names)?, styles))
}

/// `ui.surface(texture, options, draw)`: an interface drawn into a texture. Returns true while the player points at it.
fn surface(lua: &Lua, (texture, opts, body): (Value, Option<Table>, Function)) -> LuaResult<bool> {
    let what = "ui.surface";
    let (mut width, mut height, mut object, mut reach) = (None, None, None, 3.0);
    let mut background = spark_core::Color::BLACK;
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, value) = pair?;
        let field = format!("{what}: {key}");
        match key.as_str() {
            "width" => width = Some(positive(to_num(&value, &field)?, &field)?),
            "height" => height = Some(positive(to_num(&value, &field)?, &field)?),
            "background" => background = to_color(&value, &field)?,
            "reach" => reach = positive(to_num(&value, &field)?, &field)?,
            "object" => match &value {
                Value::UserData(ud) if ud.is::<crate::types::Obj>() => object = Some(ud.borrow::<crate::types::Obj>()?.0),
                v => return Err(rt(format!("{field}: expected an Object, got {}", v.type_name()))),
            },
            k => return Err(rt(format!("{what}: unknown option '{k}' (allowed: width, height, background, object, reach)"))),
        }
    }
    let window = match &texture {
        Value::UserData(ud) => ud.borrow::<crate::windows::LuaGameWindow>().ok().map(|w| w.0),
        _ => None,
    };
    if window.is_some() && object.is_some() {
        return Err(rt(format!("{what}: a window has its own mouse, it needs no object")));
    }
    // A window that was closed draws nothing.
    let Some((saved, pointed)) = with(lua, |w| {
        let shown = match window.map(|id| w.windows.get(id).cloned()) {
            Some(None) => return Ok(None),
            Some(shown) => shown,
            None => None,
        };
        let texture = match &shown {
            Some(window) => window.texture,
            None => crate::draw::texture_of(w, &texture, what)?,
        };
        if !w.assets.is_render_target(texture) {
            return Err(rt(format!("{what}: the texture is not one to draw into: make it with Texture.target(width, height)")));
        }
        let pixels = w.assets.texture(texture).map_or((1, 1), |t| (t.width, t.height));
        let (pw, ph) = (pixels.0 as f32, pixels.1 as f32);
        // One side given: the other follows the texture.
        let size = match (width, height) {
            (None, None) => shown.as_ref().map_or(Vec2::new(pw, ph), |w| w.logical_size()),
            (Some(w), None) => Vec2::new(w, w * ph / pw),
            (None, Some(h)) => Vec2::new(h * pw / ph, h),
            (Some(w), Some(h)) => Vec2::new(w, h),
        };
        // A menu over the world takes the mouse first.
        let pointer = object.filter(|_| !w.ui.hovered()).and_then(|o| spark_core::ui_surface::pointer(w, o, reach));
        if !w.canvas.begin_surface(texture, pixels, size, background) {
            return Err(rt(format!("{what}: already drawing into a texture")));
        }
        if let Some(window) = shown {
            let left = spark_core::MouseButton::Left;
            let mouse = spark_core::ui::WindowMouse {
                pointer: window.pointer().map(|p| p / Vec2::new(pw, ph) * size),
                down: window.input.mouse_down(left),
                pressed: window.input.mouse_pressed(left),
                wheel: window.input.wheel,
            };
            return Ok(Some((w.ui.begin_window(size, mouse), mouse.pointer.is_some())));
        }
        Ok(Some((w.ui.begin_surface(size, pointer.map(|uv| uv * size)), pointer.is_some())))
    })?
    else {
        return Ok(false);
    };
    let drawn = crate::debugger::call::<()>(lua, &body, ());
    with(lua, |w| {
        w.ui.end_surface(saved);
        w.canvas.end_surface();
        Ok(())
    })?;
    drawn.map(|()| pointed)
}

pub(crate) fn install(lua: &Lua) -> LuaResult<()> {
    let ui = lua.create_table()?;

    ui.set(
        "theme",
        lua.create_function(|lua, options: Option<Table>| {
            let mut style = spark_core::ui::UiStyle::default();
            let colors = [
                ("panel", &mut style.panel),
                ("widget", &mut style.widget),
                ("widget_hover", &mut style.widget_hover),
                ("widget_pressed", &mut style.widget_pressed),
                ("border", &mut style.border),
                ("track", &mut style.track),
                ("fill", &mut style.fill),
                ("fill_hover", &mut style.fill_hover),
                ("check", &mut style.check),
                ("text", &mut style.text),
                ("focus", &mut style.focus),
            ];
            let mut colors: std::collections::BTreeMap<_, _> = colors.into_iter().collect();
            for entry in options.iter().flat_map(|options| options.pairs::<String, Value>()) {
                let (key, value) = entry?;
                let what = format!("ui.theme: {key}");
                if key == "button_text_size" {
                    style.button_text_size = positive(to_num(&value, &what)?, &what)?;
                } else if key == "radius" {
                    style.radius = non_negative(to_num(&value, &what)?, &what)?;
                } else if key == "transition" {
                    style.transition = non_negative(to_num(&value, &what)?, &what)?;
                } else if let Some(color) = colors.get_mut(key.as_str()) {
                    **color = to_color(&value, &what)?;
                } else {
                    return Err(rt(format!("ui.theme: unknown option '{key}'")));
                }
            }
            with(lua, |w| {
                w.ui.style = style;
                Ok(())
            })
        })?,
    )?;

    // Named styles: the game defines them once and every widget or view node reaches for one by name.
    ui.set(
        "define_style",
        lua.create_function(|lua, (name, fields): (String, Option<Table>)| {
            let spec = match &fields {
                Some(fields) => style_spec(lua, fields, "ui.define_style")?,
                None => StyleSpec::default(),
            };
            with(lua, |w| {
                w.ui.styles.define(&name, spec).map_err(style_error)?;
                Ok(())
            })
        })?,
    )?;

    ui.set(
        "style",
        lua.create_function(|lua, name: String| {
            with(lua, |w| {
                let style = w.ui.styles.resolve(&name, &w.ui.style).map_err(style_error)?;
                resolved_table(lua, &style)
            })
        })?,
    )?;

    ui.set(
        "style_fields",
        lua.create_function(|lua, name: String| {
            with(lua, |w| {
                let spec = w.ui.styles.merge(&name, &StyleSpec::default()).map_err(style_error)?;
                spec_table(lua, &spec)
            })
        })?,
    )?;

    ui.set(
        "styles",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                let out = lua.create_table()?;
                for name in w.ui.styles.names() {
                    out.push(name)?;
                }
                Ok(out)
            })
        })?,
    )?;

    ui.set(
        "push_style",
        lua.create_function(|lua, (name, fields): (Option<String>, Option<Table>)| {
            let spec = match &fields {
                Some(fields) => style_spec(lua, fields, "ui.push_style")?,
                None => StyleSpec::default(),
            };
            with(lua, |w| {
                w.ui.push_style(name.as_deref(), &spec).map_err(style_error)?;
                Ok(())
            })
        })?,
    )?;

    ui.set("pop_style", lua.create_function(|lua, ()| with(lua, |w| Ok(w.ui.pop_style())))?)?;

    ui.set(
        "with_style",
        lua.create_function(|lua, (name, draw): (String, Function)| {
            with(lua, |w| {
                w.ui.push_style(Some(name.as_str()), &StyleSpec::default()).map_err(style_error)?;
                Ok(())
            })?;
            // The pop runs whether or not the drawing failed: an error inside `draw` must not leave the scope pushed.
            let drawn = crate::debugger::call::<()>(lua, &draw, ());
            with(lua, |w| {
                w.ui.pop_style();
                Ok(())
            })?;
            drawn
        })?,
    )?;

    ui.set(
        "panel",
        lua.create_function(|lua, (Num(x), Num(y), Num(width), Num(height), bg, border): (Num, Num, Num, Num, Value, Value)| {
            with(lua, |w| {
                // A frame picture keeps its own colors.
                let plain = if w.ui.active_style().image.is_some() { spark_core::Color::WHITE } else { w.ui.style.panel };
                let bg = color_or(&bg, plain, "ui.panel color")?;
                let border = if border.is_nil() { None } else { Some((1.0, to_color(&border, "ui.panel border")?)) };
                Ok(w.ui.panel(&mut w.canvas, Rect::new(x, y, width, height), bg, border))
            })
        })?,
    )?;

    ui.set(
        "button",
        lua.create_function(|lua, (id, Num(x), Num(y), Num(width), Num(height), text): (Value, Num, Num, Num, Num, String)| {
            let name = widget_name(&id);
            let id = widget_id(&id, "ui.button")?;
            with(lua, |w| {
                w.ui.note_widget(id, name, "button", Rect::new(x, y, width, height), &text);
                Ok(w.ui.button(&mut w.canvas, id, Rect::new(x, y, width, height), &text))
            })
        })?,
    )?;

    ui.set(
        "label",
        lua.create_function(|lua, (Num(x), Num(y), text, ONum(size), color): (Num, Num, String, ONum, Value)| {
            with(lua, |w| {
                // The active named style (or the pushed scope) sets the text colour and size of a label;
                // the arguments and the theme are the fallbacks.
                let color = w.ui.text_color(color_or(&color, w.ui.style.text, "ui.label color")?);
                let size = w.ui.text_size(size.unwrap_or(16.0));
                w.ui.label(&mut w.canvas, Vec2::new(x, y), &text, size, color);
                Ok(())
            })
        })?,
    )?;

    ui.set(
        "image",
        lua.create_function(|lua, (Num(x), Num(y), Num(width), Num(height), texture, tint): (Num, Num, Num, Num, Value, Value)| {
            with(lua, |w| {
                let tex = crate::draw::texture_of(w, &texture, "ui.image")?;
                let tint = color_or(&tint, spark_core::Color::WHITE, "ui.image tint")?;
                w.ui.image(&mut w.canvas, Rect::new(x, y, width, height), tex, tint);
                Ok(())
            })
        })?,
    )?;

    ui.set(
        "slider",
        lua.create_function(
            |lua,
             (id, Num(x), Num(y), Num(width), Num(height), Num(value), ONum(min), ONum(max)): (
                Value,
                Num,
                Num,
                Num,
                Num,
                Num,
                ONum,
                ONum,
            )| {
                let name = widget_name(&id);
                let id = widget_id(&id, "ui.slider")?;
                let (min, max) = (min.unwrap_or(0.0), max.unwrap_or(1.0));
                with(lua, |w| {
                    let rect = Rect::new(x, y, width, height);
                    let value = w.ui.slider(&mut w.canvas, id, rect, value, min, max).unwrap_or(value);
                    w.ui.note_widget(id, name, "slider", rect, "");
                    w.ui.note_range(id, value, min.min(max), max.max(min));
                    Ok(value)
                })
            },
        )?,
    )?;

    ui.set(
        "checkbox",
        lua.create_function(|lua, (id, Num(x), Num(y), Num(size), checked): (Value, Num, Num, Num, bool)| {
            let name = widget_name(&id);
            let id = widget_id(&id, "ui.checkbox")?;
            with(lua, |w| {
                let rect = Rect::new(x, y, size, size);
                let checked = w.ui.checkbox(&mut w.canvas, id, rect, checked).unwrap_or(checked);
                w.ui.note_widget(id, name, "checkbox", rect, if checked { "checked" } else { "" });
                Ok(checked)
            })
        })?,
    )?;

    ui.set(
        "progress",
        lua.create_function(|lua, (Num(x), Num(y), Num(width), Num(height), Num(progress), color): (Num, Num, Num, Num, Num, Value)| {
            with(lua, |w| {
                let color = color_or(&color, w.ui.style.fill, "ui.progress color")?;
                w.ui.progress(&mut w.canvas, Rect::new(x, y, width, height), progress, color);
                Ok(())
            })
        })?,
    )?;

    for (kind, multi) in [("text_field", false), ("text_area", true)] {
        ui.set(
            kind,
            lua.create_function(
                move |lua, (id, Num(x), Num(y), Num(width), Num(height), text, opts): (Value, Num, Num, Num, Num, String, Option<Table>)| {
                let name = widget_name(&id);
                let what = format!("ui.{kind}");
                let id = widget_id(&id, &what)?;
                let (mut hint, mut max) = (String::new(), if multi { 16000.0 } else { 1000.0 });
                for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
                    let (k, v) = pair?;
                    match k.as_str() {
                        "hint" => hint = to_str(&v, &format!("{what}: hint"))?,
                        "max" => {
                            let field = format!("{what}: max");
                            max = positive(to_num(&v, &field)?, &field)?;
                        }
                        _ => return Err(rt(format!("{what}: unknown option '{k}' (allowed: hint, max)"))),
                    }
                }
                with(lua, |w| {
                    let rect = Rect::new(x, y, width, height);
                    let e = if multi { w.ui.text_area(&mut w.canvas, id, rect, &text, &hint, max as usize) }
                        else { w.ui.text_field(&mut w.canvas, id, rect, &text, &hint, max as usize) };
                    let value = e.changed.unwrap_or(text);
                    w.ui.note_widget(id, name, kind, rect, &value);
                    if !hint.is_empty() {
                        w.ui.describe_widget(id, hint);
                    }
                    Ok((value, e.submitted))
                })
                },
            )?,
        )?;
    }

    ui.set(
        "scroll",
        lua.create_function(
            |lua, (id, Num(x), Num(y), Num(width), Num(height), Num(content), body): (Value, Num, Num, Num, Num, Num, Function)| {
                let name = widget_name(&id);
                let id = widget_id(&id, "ui.scroll")?;
                let rect = Rect::new(x, y, width, height);
                with(lua, |w| {
                    w.ui.note_widget(id, name, "scroll", rect, "");
                    Ok(())
                })?;
                let offset = with(lua, |w| Ok(w.ui.begin_scroll(&mut w.canvas, id, rect, content)))?;
                let r = crate::debugger::call::<()>(lua, &body, y - offset);
                with(lua, |w| Ok(w.ui.end_scroll(&mut w.canvas)))?;
                r
            },
        )?,
    )?;

    ui.set(
        "split",
        lua.create_function(
            |lua,
             (Num(x), Num(y), Num(width), Num(height), direction, sizes, ONum(gap)): (
                Num,
                Num,
                Num,
                Num,
                String,
                Vec<Value>,
                ONum,
            )| {
                let vertical = match direction.as_str() {
                    "column" => true,
                    "row" => false,
                    d => return Err(rt(format!("ui.split: direction must be \"column\" or \"row\", got '{d}'"))),
                };
                let mut list = Vec::new();
                for s in &sizes {
                    list.push(match s {
                        Value::String(s) => {
                            let t = s.to_string_lossy();
                            let n = t.strip_suffix('*').map(|n| if n.is_empty() { Ok(1.0) } else { n.parse::<f32>() });
                            match n {
                                Some(Ok(n)) if n > 0.0 && n.is_finite() => -n,
                                _ => return Err(rt(format!("ui.split: a size is a number or \"*\" / \"2*\", got \"{t}\""))),
                            }
                        }
                        v => non_negative(to_num(v, "ui.split: size")?, "ui.split: size")?,
                    });
                }
                let cells = spark_core::ui::split(Rect::new(x, y, width, height), vertical, &list, gap.unwrap_or(0.0));
                let out = lua.create_table()?;
                for c in cells {
                    let t = lua.create_table()?;
                    t.set("x", c.x)?;
                    t.set("y", c.y)?;
                    t.set("w", c.w)?;
                    t.set("h", c.h)?;
                    out.push(t)?;
                }
                Ok(out)
            },
        )?,
    )?;

    ui.set(
        "flex",
        lua.create_function(|lua, (Num(x), Num(y), Num(width), Num(height), options): (Num, Num, Num, Num, Value)| {
            let options = match options {
                Value::Table(t) => t,
                v => return Err(rt(format!("ui.flex: options must be a table, got {}", v.type_name()))),
            };
            let mut layout = Flex::default();
            let mut items = Value::Nil;
            for pair in options.pairs::<String, Value>() {
                let (key, value) = pair?;
                let what = format!("ui.flex: {key}");
                match key.as_str() {
                    "direction" => {
                        layout.column = match to_str(&value, &what)?.as_str() {
                            "row" => false,
                            "column" => true,
                            d => return Err(rt(format!("ui.flex: direction must be \"row\" or \"column\", got '{d}'"))),
                        };
                    }
                    "gap" => layout.gap = non_negative(to_num(&value, &what)?, &what)?,
                    "padding" => {
                        let p = non_negative(to_num(&value, &what)?, &what)?;
                        layout.padding = [p, p, p, p];
                    }
                    "align" => {
                        layout.align = match to_str(&value, &what)?.as_str() {
                            "start" => FlexAlign::Start,
                            "center" => FlexAlign::Center,
                            "end" => FlexAlign::End,
                            "stretch" => FlexAlign::Stretch,
                            a => {
                                return Err(rt(format!("ui.flex: align must be \"start\", \"center\", \"end\" or \"stretch\", got '{a}'")));
                            }
                        };
                    }
                    "justify" => {
                        layout.justify = match to_str(&value, &what)?.as_str() {
                            "start" => FlexJustify::Start,
                            "center" => FlexJustify::Center,
                            "end" => FlexJustify::End,
                            j => return Err(rt(format!("ui.flex: justify must be \"start\", \"center\" or \"end\", got '{j}'"))),
                        };
                    }
                    "wrap" => layout.wrap = to_bool(&value, &what)?,
                    "items" => items = value,
                    k => {
                        return Err(rt(format!(
                            "ui.flex: unknown option '{k}' (allowed: direction, gap, padding, align, justify, wrap, items)"
                        )));
                    }
                }
            }
            let items = match items {
                Value::Table(t) => t,
                Value::Nil => return Err(rt("ui.flex: options.items is required (the array of items to lay out)")),
                v => return Err(rt(format!("ui.flex: options.items must be an array of tables, got {}", v.type_name()))),
            };
            let count = items.raw_len();
            if count == 0 {
                return Err(rt("ui.flex: options.items is required and may not be empty"));
            }
            let mut spec = Vec::with_capacity(count);
            for (index, item) in items.sequence_values::<Value>().enumerate() {
                let index = index + 1;
                let item = match item? {
                    Value::Table(t) => t,
                    v => return Err(rt(format!("ui.flex: options.items[{index}] must be a table, got {}", v.type_name()))),
                };
                let what = format!("ui.flex: options.items[{index}]");
                let mut spec_item = FlexItem::default();
                // A "*" / "2*" basis is a grow weight. Keep it aside until every key was read, so an explicit
                // "grow" wins whatever order Lua iterates the table in.
                let mut star_grow: Option<f32> = None;
                let mut grow_set = false;
                for pair in item.pairs::<String, Value>() {
                    let (key, value) = pair?;
                    let field = format!("{what}.{key}");
                    match key.as_str() {
                        "basis" => match &value {
                            // A share ("*", "2*") grows from a basis of 0 with that weight, as in ui.split.
                            Value::String(s) => {
                                let t = s.to_string_lossy();
                                let share = t.strip_suffix('*').map(|n| if n.is_empty() { Ok(1.0) } else { n.parse::<f32>() });
                                match share {
                                    Some(Ok(weight)) if weight > 0.0 && weight.is_finite() => {
                                        spec_item.basis = 0.0;
                                        star_grow = Some(weight);
                                    }
                                    _ => return Err(rt(format!("{field}: a basis is a number or \"*\" / \"2*\", got \"{t}\""))),
                                }
                            }
                            v => spec_item.basis = non_negative(to_num(v, &field)?, &field)?,
                        },
                        "grow" => {
                            spec_item.grow = non_negative(to_num(&value, &field)?, &field)?;
                            grow_set = true;
                        }
                        "shrink" => spec_item.shrink = non_negative(to_num(&value, &field)?, &field)?,
                        "min_size" => spec_item.min = non_negative(to_num(&value, &field)?, &field)?,
                        "max_size" => spec_item.max = non_negative(to_num(&value, &field)?, &field)?,
                        "cross" => {
                            spec_item.cross = if value.is_nil() { None } else { Some(non_negative(to_num(&value, &field)?, &field)?) };
                        }
                        k => {
                            return Err(rt(format!("{what}: unknown key '{k}' (allowed: basis, grow, shrink, min_size, max_size, cross)")));
                        }
                    }
                }
                if !grow_set {
                    spec_item.grow = star_grow.unwrap_or(spec_item.grow);
                }
                spec.push(spec_item);
            }
            let cells = spark_core::ui::flex(Rect::new(x, y, width, height), &layout, &spec);
            let out = lua.create_table()?;
            for c in cells {
                let t = lua.create_table()?;
                t.set("x", c.x)?;
                t.set("y", c.y)?;
                t.set("w", c.w)?;
                t.set("h", c.h)?;
                out.push(t)?;
            }
            Ok(out)
        })?,
    )?;

    ui.set(
        "navigation",
        lua.create_function(|lua, on: Option<bool>| {
            with(lua, |w| {
                if let Some(on) = on {
                    w.ui.navigation = on;
                }
                Ok(w.ui.navigation)
            })
        })?,
    )?;

    ui.set(
        "focus",
        lua.create_function(|lua, id: Value| {
            let id = if id.is_nil() { None } else { Some(widget_id(&id, "ui.focus")?) };
            with(lua, |w| {
                w.ui.focus = id;
                Ok(())
            })
        })?,
    )?;

    ui.set(
        "focused",
        lua.create_function(|lua, id: Value| {
            let id = if id.is_nil() { None } else { Some(widget_id(&id, "ui.focused")?) };
            with(lua, |w| {
                Ok(match id {
                    Some(id) => w.ui.focus == Some(id),
                    None => w.ui.focus.is_some(),
                })
            })
        })?,
    )?;

    ui.set(
        "initial_focus",
        lua.create_function(|lua, on: Option<bool>| {
            with(lua, |w| {
                if let Some(on) = on {
                    w.ui.initial_focus = on;
                }
                Ok(w.ui.initial_focus)
            })
        })?,
    )?;

    ui.set(
        "focus_skip",
        lua.create_function(|lua, (id, skip): (Value, Option<bool>)| {
            let id = widget_id(&id, "ui.focus_skip")?;
            with(lua, |w| {
                w.ui.focus_skip(id, skip.unwrap_or(true));
                Ok(())
            })
        })?,
    )?;

    // True when the focus went to a widget: with nothing focusable, or everything skipped, nothing gets it.
    ui.set("focus_first", lua.create_function(|lua, ()| with(lua, |w| Ok(w.ui.focus_first())))?)?;

    ui.set("hovered", lua.create_function(|lua, ()| with(lua, |w| Ok(w.ui.hovered())))?)?;

    ui.set(
        "describe",
        lua.create_function(|lua, (id, label): (Value, String)| {
            let id = widget_id(&id, "ui.describe")?;
            with(lua, |w| {
                w.ui.describe_widget(id, label);
                Ok(())
            })
        })?,
    )?;
    ui.set(
        "measure",
        lua.create_function(|lua, (text, ONum(size)): (String, ONum)| {
            with(lua, |w| {
                let size = w.ui.measure(&mut w.canvas, &text, size.unwrap_or(16.0));
                Ok((size.x, size.y))
            })
        })?,
    )?;
    let modal = lua.create_function(|lua, draw: Function| {
        with(lua, |w| {
            w.ui.begin_modal();
            Ok(())
        })?;
        let result = crate::debugger::call::<bool>(lua, &draw, ());
        with(lua, |w| {
            w.ui.end_modal(result.as_ref().is_ok_and(|closed| *closed));
            Ok(())
        })?;
        result
    })?;
    ui.set(
        "animate",
        lua.create_function(|lua, (id, target, ONum(seconds)): (Value, Value, ONum)| {
            let id = widget_id(&id, "ui.animate")? ^ (9 << 56);
            let seconds = non_negative(seconds.unwrap_or(0.15), "ui.animate seconds")?;
            if let Value::Number(_) | Value::Integer(_) = target {
                let target = to_num(&target, "ui.animate target")?;
                return with(lua, |w| Ok(Value::Number(f64::from(w.ui.approach(id, [target; 4], seconds)[0]))));
            }
            let c = to_color(&target, "ui.animate target")?;
            let [r, g, b, a] = with(lua, |w| Ok(w.ui.approach(id, [c.r, c.g, c.b, c.a], seconds)))?;
            Ok(Value::UserData(lua.create_userdata(crate::types::LuaColor(spark_core::Color::rgba(r, g, b, a)))?))
        })?,
    )?;
    ui.set("surface", lua.create_function(surface)?)?;
    let native = lua.create_table()?;
    native.set(
        "drag",
        lua.create_function(|lua, (id, Num(x), Num(y), Num(w), Num(h)): (Value, Num, Num, Num, Num)| {
            let name = widget_name(&id);
            let id = widget_id(&id, "ui.drag")?;
            with(lua, |world| {
                let rect = Rect::new(x, y, w, h);
                world.ui.note_widget(id, name, "drag", rect, "");
                Ok(match world.ui.drag_source(&mut world.canvas, id, rect) {
                    DragPhase::Idle => None,
                    DragPhase::Clicked => Some("click"),
                    DragPhase::Started => Some("start"),
                    DragPhase::Dragging => Some("drag"),
                    DragPhase::Released => Some("drop"),
                })
            })
        })?,
    )?;
    native.set(
        "drop",
        lua.create_function(|lua, (id, Num(x), Num(y), Num(w), Num(h)): (Value, Num, Num, Num, Num)| {
            let name = widget_name(&id);
            let id = widget_id(&id, "ui.drop")?;
            with(lua, |world| {
                let rect = Rect::new(x, y, w, h);
                world.ui.note_widget(id, name, "drop", rect, "");
                Ok(world.ui.drop_target(&mut world.canvas, id, rect))
            })
        })?,
    )?;
    native.set("dragged", lua.create_function(|lua, ()| with(lua, |w| Ok(w.ui.dragged().map(|(_, at)| (at.x, at.y)).unzip())))?)?;
    ui.set(
        "cancel_drag",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.ui.cancel_drag();
                Ok(())
            })
        })?,
    )?;
    // Tabs, dropdown, modal, virtual list, table and tree are written in Luau on top of the widgets above.
    lua.load(include_str!("ui_widgets.luau")).set_name("=ui_widgets").call::<()>((&ui, modal, native))?;
    let files = lua.create_table()?;
    files.set("read", lua.create_function(read_file)?)?;
    files.set(
        "modified",
        lua.create_function(|lua, path: String| {
            let full = with(lua, |w| Ok(w.assets.resolve(&path)))?;
            Ok(full
                .ok()
                .filter(|_| !spark_core::vfs::is_packed())
                .and_then(|p| crate::modified(&p))
                .map(|t| t.duration_since(spark_core::clock::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())))
        })?,
    )?;
    lua.load(include_str!("ui_view.luau")).set_name("=ui_view").call::<()>((&ui, files))?;
    // Text shared with widgets and forwarded to the system clipboard by the windowed runner.
    let clipboard = lua.create_table()?;
    clipboard.set("get", lua.create_function(|lua, ()| with(lua, |w| Ok(w.ui.clipboard.clone())))?)?;
    clipboard.set(
        "set",
        lua.create_function(|lua, text: String| {
            if text.len() > 1 << 20 {
                return Err(rt("clipboard.set: the text is larger than 1 MiB"));
            }
            with(lua, |w| {
                w.ui.set_clipboard(text);
                Ok(())
            })
        })?,
    )?;
    lua.globals().set("clipboard", clipboard)?;
    lua.globals().set("ui", ui)?;
    Ok(())
}
